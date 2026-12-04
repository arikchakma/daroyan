use std::collections::HashSet;
use std::net::IpAddr;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderName, HeaderValue, StatusCode};
use chrono::Utc;
use daroyan_core::analytics::uptime_results::{
    CheckStats, DAY_MS, ResponsePoint, ResultItem, delete_check_results,
    list_recent_results, list_response_points, read_check_stats, summarize_checks,
    to_recent_start,
};
use daroyan_core::db::entities::uptime_checks::Model as UptimeCheck;
use daroyan_core::db::ids::UptimeCheckId;
use daroyan_core::db::queries::uptime_checks::UptimeCheckFields;
use daroyan_core::error::{Error, ErrorName, Result};
use daroyan_core::id::{Prefix, new_id};
use daroyan_core::uptime::Url;
use daroyan_core::uptime::dns::RECORD_TYPES;
use daroyan_core::uptime::domain::spawn_domain_refresh;
use daroyan_core::uptime::options::{
    Auth, CheckKind, CheckSecrets, Header, JsonOp, is_json_path,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::AppState;
use crate::extract::{AdminUser, CurrentUser};
use crate::views::uptime_check::{UptimeCheckView, UptimeOutageView};

const LIST_DAYS: i64 = 30;
const DETAIL_DAYS: i64 = 90;
const RECENT_LIMIT: u32 = 20;
const OUTAGE_LIMIT: u64 = 20;
const POINT_BUCKET_MS: i64 = 10 * 60 * 1000;
const METHODS: [&str; 7] = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"];
const BLOCKED_HEADERS: [&str; 8] = [
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "upgrade",
    "te",
    "trailer",
    "keep-alive",
];
const MAX_NAME_LENGTH: usize = 100;
const MAX_HEADERS: usize = 20;
const MAX_HEADER_LENGTH: usize = 2000;
const MAX_BODY_LENGTH: usize = 10_000;
const MAX_PAYLOAD_LENGTH: usize = 1000;
const MAX_MATCH_LENGTH: usize = 200;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_uptime_checks, create_uptime_check))
        .routes(routes!(get_uptime_check, update_uptime_check, delete_uptime_check))
        .routes(routes!(run_uptime_check))
        .routes(routes!(get_uptime_check_stats))
}

#[derive(Deserialize, ToSchema)]
struct UptimeCheckBody {
    name: String,
    #[schema(example = "http")]
    kind: String,
    target: String,
    #[serde(default = "default_method")]
    method: String,
    expected_status: Option<i32>,
    body_contains: Option<String>,
    #[serde(default = "default_timeout")]
    timeout_secs: i32,
    #[serde(default = "default_interval")]
    interval_secs: i32,
    #[serde(default)]
    paused: bool,
    #[serde(default = "default_failure_threshold")]
    failure_threshold: i32,
    #[serde(default = "default_success_threshold")]
    success_threshold: i32,
    #[serde(default = "default_retry_interval")]
    retry_interval_secs: i32,
    request_body: Option<String>,
    #[serde(default)]
    headers: Vec<HeaderInput>,
    auth: Option<AuthInput>,
    body_excludes: Option<String>,
    json_path: Option<String>,
    #[schema(example = "equals")]
    json_op: Option<String>,
    json_value: Option<String>,
    #[schema(example = "A")]
    dns_record: Option<String>,
    dns_resolver: Option<String>,
    #[serde(default = "default_follow_redirects")]
    follow_redirects: bool,
    #[serde(default)]
    accept_invalid_certs: bool,
}

#[derive(Deserialize, ToSchema)]
struct HeaderInput {
    name: String,
    #[schema(nullable)]
    value: Option<String>,
}

#[derive(Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum AuthInput {
    Basic { username: String, password: Option<String> },
    Bearer { token: Option<String> },
}

#[derive(Serialize, ToSchema)]
#[schema(as = UptimeCheckStats)]
struct StatsView {
    stats: CheckStats,
    points: Vec<ResponsePoint>,
    recent: Vec<ResultItem>,
    outages: Vec<UptimeOutageView>,
}

fn default_method() -> String {
    "GET".to_string()
}

fn default_timeout() -> i32 {
    10
}

fn default_interval() -> i32 {
    60
}

fn default_failure_threshold() -> i32 {
    3
}

fn default_success_threshold() -> i32 {
    2
}

fn default_retry_interval() -> i32 {
    30
}

fn default_follow_redirects() -> bool {
    true
}

fn invalid(message: &str) -> Error {
    Error::new(ErrorName::ValidationError, message)
}

fn read_text(value: Option<String>) -> Option<String> {
    value
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

fn is_host(host: &str) -> bool {
    host.bytes().any(|byte| byte.is_ascii_alphanumeric())
        && host.len() <= 253
        && host.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_')
        })
}

fn read_host_port(target: &str) -> Result<String> {
    let message = "Enter a host and port, like smtp.example.com:587";
    let (host, port) = target.rsplit_once(':').ok_or_else(|| invalid(message))?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let is_host = is_host(host) || host.parse::<IpAddr>().is_ok();
    if !is_host || port.parse::<u16>().map_or(true, |port| port == 0) {
        return Err(invalid(message));
    }
    Ok(target.to_string())
}

fn read_target(kind: CheckKind, target: &str) -> Result<String> {
    let target = target.trim();
    match kind {
        CheckKind::Http => {
            let url = Url::parse(target).map_err(|_| {
                invalid("Enter a full URL, like https://example.com/health")
            })?;
            if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
                return Err(invalid("The URL must start with http:// or https://"));
            }
            Ok(url.to_string())
        }
        CheckKind::Tcp | CheckKind::Udp => read_host_port(target),
        CheckKind::Ping if is_host(target) || target.parse::<IpAddr>().is_ok() => {
            Ok(target.to_lowercase())
        }
        CheckKind::Ping => {
            Err(invalid("Enter a host name or an IP address, like example.com"))
        }
        CheckKind::Dns if is_host(target) && target.parse::<IpAddr>().is_err() => {
            Ok(target.trim_end_matches('.').to_lowercase())
        }
        CheckKind::Dns => Err(invalid("Enter a host name, like example.com")),
    }
}

fn read_headers(
    inputs: Vec<HeaderInput>,
    existing: &CheckSecrets,
) -> Result<Vec<Header>> {
    if inputs.len() > MAX_HEADERS {
        return Err(invalid("A check can send at most 20 headers"));
    }
    inputs
        .into_iter()
        .map(|input| {
            let name = input.name.trim().to_string();
            let lower = name.to_lowercase();
            if HeaderName::from_bytes(name.as_bytes()).is_err()
                || BLOCKED_HEADERS.contains(&lower.as_str())
                || lower.starts_with("proxy-")
            {
                return Err(invalid(&format!("{name} can not be used as a header name")));
            }
            let value = match input.value {
                Some(value) => value.trim().to_string(),
                None => existing
                    .headers
                    .iter()
                    .find(|header| header.name.eq_ignore_ascii_case(&name))
                    .map(|header| header.value.clone())
                    .ok_or_else(|| {
                        invalid(&format!("Add a value for the {name} header"))
                    })?,
            };
            if value.len() > MAX_HEADER_LENGTH || HeaderValue::from_str(&value).is_err() {
                return Err(invalid(&format!("The {name} header value is not valid")));
            }
            Ok(Header { name, value })
        })
        .collect()
}

fn read_auth(input: Option<AuthInput>, existing: &CheckSecrets) -> Result<Option<Auth>> {
    let auth = match input {
        None => return Ok(None),
        Some(AuthInput::Basic { username, password }) => {
            let username = username.trim().to_string();
            if username.is_empty() || username.contains(':') {
                return Err(invalid("Add a user name without a colon"));
            }
            let password = match (password, &existing.auth) {
                (Some(password), _) => password,
                (None, Some(Auth::Basic { password, .. })) => password.clone(),
                (None, _) => return Err(invalid("Add the password")),
            };
            Auth::Basic { username, password }
        }
        Some(AuthInput::Bearer { token }) => {
            let token = match (token, &existing.auth) {
                (Some(token), _) => token.trim().to_string(),
                (None, Some(Auth::Bearer { token })) => token.clone(),
                (None, _) => return Err(invalid("Add the token")),
            };
            if token.is_empty() {
                return Err(invalid("Add the token"));
            }
            Auth::Bearer { token }
        }
    };
    if HeaderValue::from_str(&auth.to_header_value()).is_err() {
        return Err(invalid("The auth details can not be sent as a header"));
    }
    Ok(Some(auth))
}

fn read_limited(
    value: Option<String>,
    max: usize,
    label: &str,
) -> Result<Option<String>> {
    let value = read_text(value);
    if value.as_ref().is_some_and(|text| text.len() > max) {
        return Err(invalid(&format!("{label} can be at most {max} characters")));
    }
    Ok(value)
}

struct JsonCheck {
    path: Option<String>,
    op: Option<String>,
    value: Option<String>,
}

fn read_json_check(
    path: Option<String>,
    op: Option<String>,
    value: Option<String>,
) -> Result<JsonCheck> {
    let Some(path) = read_text(path) else {
        return Ok(JsonCheck { path: None, op: None, value: None });
    };
    if path.len() > MAX_MATCH_LENGTH || !is_json_path(&path) {
        return Err(invalid("Enter a JSONPath, like $.status"));
    }
    let op = match read_text(op) {
        Some(op) => op.parse::<JsonOp>().map_err(|message| invalid(&message))?,
        None => JsonOp::Equals,
    };
    let value = read_limited(value, MAX_MATCH_LENGTH, "The JSON value")?
        .ok_or_else(|| invalid("Add the JSON value to compare with"))?;
    if matches!(op, JsonOp::Below | JsonOp::Above) && value.parse::<f64>().is_err() {
        return Err(invalid("Below and above need a number"));
    }
    Ok(JsonCheck {
        path: Some(path),
        op: Some(op.to_string()),
        value: Some(value),
    })
}

async fn list_alerting_checks(state: &AppState) -> Result<HashSet<String>> {
    Ok(state
        .database
        .list_firing_alerts()
        .await?
        .into_iter()
        .filter_map(|alert| alert.check_id)
        .collect())
}

fn read_fields(
    body: UptimeCheckBody,
    existing: &CheckSecrets,
) -> Result<UptimeCheckFields> {
    let name = body.name.trim().to_string();
    if name.is_empty() || name.len() > MAX_NAME_LENGTH {
        return Err(invalid("Add a name of up to 100 characters"));
    }
    let kind: CheckKind =
        body.kind.parse().map_err(|message: String| invalid(&message))?;
    let target = read_target(kind, &body.target)?;
    let method = body.method.to_uppercase();
    if !METHODS.contains(&method.as_str()) {
        return Err(invalid(
            "The method must be GET, HEAD, POST, PUT, PATCH, DELETE or OPTIONS",
        ));
    }
    if body.expected_status.is_some_and(|code| !(100..=599).contains(&code)) {
        return Err(invalid("The status must be between 100 and 599"));
    }
    if !(30..=86_400).contains(&body.interval_secs) {
        return Err(invalid("The interval must be between 30 seconds and 24 hours"));
    }
    if !(1..=60).contains(&body.timeout_secs) || body.timeout_secs >= body.interval_secs {
        return Err(invalid(
            "The timeout must be 1 to 60 seconds and shorter than the interval",
        ));
    }
    if !(1..=10).contains(&body.failure_threshold)
        || !(1..=10).contains(&body.success_threshold)
    {
        return Err(invalid("The failures and successes in a row must be 1 to 10"));
    }
    if body.retry_interval_secs <= body.timeout_secs
        || body.retry_interval_secs > body.interval_secs
    {
        return Err(invalid(
            "The retry interval must be longer than the timeout and no longer than the interval",
        ));
    }

    let is_http = kind == CheckKind::Http;
    let is_dns = kind == CheckKind::Dns;
    let is_udp = kind == CheckKind::Udp;

    let body_contains =
        read_limited(body.body_contains, MAX_MATCH_LENGTH, "The expected text")?;
    let body_excludes =
        read_limited(body.body_excludes, MAX_MATCH_LENGTH, "The excluded text")?;
    let request_body = match kind {
        CheckKind::Http if matches!(method.as_str(), "GET" | "HEAD") => None,
        CheckKind::Http => {
            read_limited(body.request_body, MAX_BODY_LENGTH, "The request body")?
        }
        CheckKind::Udp => {
            read_limited(body.request_body, MAX_PAYLOAD_LENGTH, "The message to send")?
        }
        _ => None,
    };
    let json = if is_http {
        read_json_check(body.json_path, body.json_op, body.json_value)?
    } else {
        JsonCheck { path: None, op: None, value: None }
    };

    let secrets = if is_http {
        CheckSecrets {
            headers: read_headers(body.headers, existing)?,
            auth: read_auth(body.auth, existing)?,
        }
    } else {
        CheckSecrets::default()
    };
    if secrets.auth.is_some()
        && secrets
            .headers
            .iter()
            .any(|header| header.name.eq_ignore_ascii_case("authorization"))
    {
        return Err(invalid(
            "Remove the Authorization header or the auth. A check can send only one",
        ));
    }

    let dns_record = match body.dns_record.map(|record| record.to_uppercase()) {
        _ if !is_dns => None,
        None => Some("A".to_string()),
        Some(record) if RECORD_TYPES.contains(&record.as_str()) => Some(record),
        Some(_) => {
            return Err(invalid("The record must be A, AAAA, CNAME, MX, TXT or NS"));
        }
    };
    let dns_resolver = match read_text(body.dns_resolver) {
        Some(resolver) if is_dns => {
            resolver.parse::<IpAddr>().map_err(|_| {
                invalid("The resolver must be an IP address, like 1.1.1.1")
            })?;
            Some(resolver)
        }
        _ => None,
    };

    Ok(UptimeCheckFields {
        name,
        kind: kind.to_string(),
        target,
        method: if is_http { method } else { "GET".to_string() },
        expected_status: body.expected_status.filter(|_| is_http),
        body_contains: body_contains.filter(|_| is_http || is_dns || is_udp),
        timeout_secs: body.timeout_secs,
        interval_secs: body.interval_secs,
        paused: body.paused,
        failure_threshold: body.failure_threshold,
        success_threshold: body.success_threshold,
        retry_interval_secs: body.retry_interval_secs,
        request_body,
        secrets: secrets.seal()?,
        body_excludes: body_excludes.filter(|_| is_http),
        json_path: json.path,
        json_op: json.op,
        json_value: json.value,
        dns_record,
        dns_resolver,
        follow_redirects: body.follow_redirects || !is_http,
        accept_invalid_certs: body.accept_invalid_certs && is_http,
    })
}

fn has_saved_secrets(body: &UptimeCheckBody) -> bool {
    body.headers.iter().any(|header| header.value.is_none())
        || matches!(
            body.auth,
            Some(
                AuthInput::Basic { password: None, .. }
                    | AuthInput::Bearer { token: None }
            )
        )
}

fn is_same_origin(existing: &UptimeCheck, body: &UptimeCheckBody) -> bool {
    match (Url::parse(&existing.target), Url::parse(body.target.trim())) {
        (Ok(before), Ok(after)) => {
            existing.kind == body.kind && before.origin() == after.origin()
        }
        _ => false,
    }
}

fn read_saved_secrets(
    existing: &UptimeCheck,
    body: &UptimeCheckBody,
) -> Result<CheckSecrets> {
    if !has_saved_secrets(body) || !is_same_origin(existing, body) {
        return Ok(CheckSecrets::default());
    }
    CheckSecrets::read(existing)
}

async fn find_uptime_check(state: &AppState, id: &UptimeCheckId) -> Result<UptimeCheck> {
    state
        .database
        .find_uptime_check(id)
        .await?
        .ok_or_else(|| Error::new(ErrorName::NotFound, "Uptime check not found"))
}

async fn to_view(
    state: &AppState,
    check: UptimeCheck,
    days: i64,
) -> Result<UptimeCheckView> {
    let mut summaries =
        summarize_checks(&state.analytics, Utc::now().timestamp_millis(), days).await?;
    let summary = summaries.remove(&check.id).unwrap_or_default();
    let alerting = list_alerting_checks(state).await?;
    Ok(UptimeCheckView::new(check, summary, &alerting))
}

#[utoipa::path(get, path = "/v1/uptime-checks", responses((status = 200, body = Vec<UptimeCheckView>)))]
async fn list_uptime_checks(
    State(state): State<AppState>,
    _user: CurrentUser,
) -> Result<Json<Vec<UptimeCheckView>>> {
    let checks = state.database.list_uptime_checks().await?;
    let alerting = list_alerting_checks(&state).await?;
    let mut summaries =
        summarize_checks(&state.analytics, Utc::now().timestamp_millis(), LIST_DAYS)
            .await?;
    Ok(Json(
        checks
            .into_iter()
            .map(|check| {
                let summary = summaries.remove(&check.id).unwrap_or_default();
                UptimeCheckView::new(check, summary, &alerting)
            })
            .collect(),
    ))
}

#[utoipa::path(
    post,
    path = "/v1/uptime-checks",
    request_body = UptimeCheckBody,
    responses((status = 201, body = UptimeCheckView))
)]
async fn create_uptime_check(
    State(state): State<AppState>,
    AdminUser(_user): AdminUser,
    Json(body): Json<UptimeCheckBody>,
) -> Result<(StatusCode, Json<UptimeCheckView>)> {
    let fields = read_fields(body, &CheckSecrets::default())?;
    let check = state
        .database
        .create_uptime_check(new_id(Prefix::UptimeCheck), fields)
        .await?;
    spawn_domain_refresh(state.uptime.clone(), check.clone());
    Ok((StatusCode::CREATED, Json(to_view(&state, check, LIST_DAYS).await?)))
}

#[utoipa::path(
    get,
    path = "/v1/uptime-checks/{check_id}",
    params(("check_id" = String, Path)),
    responses((status = 200, body = UptimeCheckView))
)]
async fn get_uptime_check(
    State(state): State<AppState>,
    _user: CurrentUser,
    Path(check_id): Path<UptimeCheckId>,
) -> Result<Json<UptimeCheckView>> {
    let check = find_uptime_check(&state, &check_id).await?;
    Ok(Json(to_view(&state, check, DETAIL_DAYS).await?))
}

#[utoipa::path(
    put,
    path = "/v1/uptime-checks/{check_id}",
    params(("check_id" = String, Path)),
    request_body = UptimeCheckBody,
    responses((status = 200, body = UptimeCheckView))
)]
async fn update_uptime_check(
    State(state): State<AppState>,
    AdminUser(_user): AdminUser,
    Path(check_id): Path<UptimeCheckId>,
    Json(body): Json<UptimeCheckBody>,
) -> Result<Json<UptimeCheckView>> {
    let existing = find_uptime_check(&state, &check_id).await?;
    let saved = read_saved_secrets(&existing, &body)?;
    let fields = read_fields(body, &saved)?;
    let check = state.database.update_uptime_check(&check_id, fields).await?;
    if check.target != existing.target || check.kind != existing.kind {
        state.database.clear_domain_expiry(&check_id).await?;
        spawn_domain_refresh(state.uptime.clone(), check.clone());
    }
    Ok(Json(to_view(&state, check, DETAIL_DAYS).await?))
}

#[utoipa::path(
    delete,
    path = "/v1/uptime-checks/{check_id}",
    params(("check_id" = String, Path)),
    responses((status = 204))
)]
async fn delete_uptime_check(
    State(state): State<AppState>,
    AdminUser(_user): AdminUser,
    Path(check_id): Path<UptimeCheckId>,
) -> Result<StatusCode> {
    if !state.database.delete_uptime_check(&check_id).await? {
        return Err(Error::new(ErrorName::NotFound, "Uptime check not found"));
    }
    state.database.remove_target_from_rules(check_id.as_str()).await?;
    delete_check_results(&state.analytics, check_id.to_string()).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/v1/uptime-checks/{check_id}/run",
    params(("check_id" = String, Path)),
    responses((status = 200, body = ResultItem))
)]
async fn run_uptime_check(
    State(state): State<AppState>,
    _user: CurrentUser,
    Path(check_id): Path<UptimeCheckId>,
) -> Result<Json<ResultItem>> {
    let check = find_uptime_check(&state, &check_id).await?;
    Ok(Json(ResultItem::from(state.uptime.run_check_now(&check).await?)))
}

#[utoipa::path(
    get,
    path = "/v1/uptime-checks/{check_id}/stats",
    params(("check_id" = String, Path)),
    responses((status = 200, body = StatsView))
)]
async fn get_uptime_check_stats(
    State(state): State<AppState>,
    _user: CurrentUser,
    Path(check_id): Path<UptimeCheckId>,
) -> Result<Json<StatsView>> {
    let check = find_uptime_check(&state, &check_id).await?;
    let now = Utc::now().timestamp_millis();
    let id = check_id.to_string();
    let (stats, _) = read_check_stats(&state.analytics, id.clone(), now, 1).await?;
    let points =
        list_response_points(&state.analytics, id.clone(), now - DAY_MS, POINT_BUCKET_MS)
            .await?;
    let since = to_recent_start(now, check.interval_secs, RECENT_LIMIT);
    let recent = list_recent_results(&state.analytics, id, since, RECENT_LIMIT).await?;
    let outages = state.database.list_uptime_outages(&check_id, OUTAGE_LIMIT).await?;
    Ok(Json(StatsView {
        stats,
        points,
        recent,
        outages: outages.into_iter().map(UptimeOutageView::from).collect(),
    }))
}
