use std::collections::HashSet;

use chrono::{DateTime, Utc};
use daroyan_core::analytics::uptime_results::{CheckSummary, DayBar};
use daroyan_core::db::entities::uptime_checks::Model as UptimeCheck;
use daroyan_core::db::entities::uptime_outages::Model as UptimeOutage;
use daroyan_core::uptime::options::{Auth, CheckSecrets};
use serde::Serialize;
use utoipa::ToSchema;

#[derive(Serialize, ToSchema)]
#[schema(as = UptimeCheckHeader)]
pub struct HeaderView {
    pub name: String,
}

#[derive(Serialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[schema(as = UptimeCheckAuth)]
pub enum AuthView {
    Basic { username: String },
    Bearer,
}

impl From<&Auth> for AuthView {
    fn from(auth: &Auth) -> Self {
        match auth {
            Auth::Basic { username, .. } => Self::Basic { username: username.clone() },
            Auth::Bearer { .. } => Self::Bearer,
        }
    }
}

#[derive(Serialize, ToSchema)]
#[schema(as = UptimeCheck)]
pub struct UptimeCheckView {
    pub id: String,
    pub name: String,
    #[schema(value_type = String, example = "http")]
    pub kind: String,
    pub target: String,
    pub method: String,
    pub expected_status: Option<i32>,
    pub body_contains: Option<String>,
    pub timeout_secs: i32,
    pub interval_secs: i32,
    pub paused: bool,
    pub failure_threshold: i32,
    pub success_threshold: i32,
    pub retry_interval_secs: i32,
    pub request_body: Option<String>,
    pub headers: Vec<HeaderView>,
    pub auth: Option<AuthView>,
    pub body_excludes: Option<String>,
    pub json_path: Option<String>,
    #[schema(value_type = Option<String>, example = "equals")]
    pub json_op: Option<String>,
    pub json_value: Option<String>,
    #[schema(value_type = Option<String>, example = "A")]
    pub dns_record: Option<String>,
    pub dns_resolver: Option<String>,
    pub follow_redirects: bool,
    pub accept_invalid_certs: bool,
    pub domain_expires_at: Option<i64>,
    #[schema(value_type = String, example = "up")]
    pub status: String,
    pub last_checked_at: Option<i64>,
    pub last_response_ms: Option<u32>,
    pub uptime: Option<f64>,
    pub days: Vec<DayBar>,
    #[serde(with = "daroyan_core::time")]
    pub created_at: DateTime<Utc>,
}

impl UptimeCheckView {
    pub fn new(
        check: UptimeCheck,
        summary: CheckSummary,
        alerting: &HashSet<String>,
    ) -> Self {
        let status = match summary.status {
            _ if check.paused => "paused".to_string(),
            Some(status) if status == "up" && alerting.contains(&check.id) => {
                "degraded".to_string()
            }
            Some(status) => status,
            None => "pending".to_string(),
        };
        let secrets = CheckSecrets::read(&check).unwrap_or_default();
        Self {
            id: check.id,
            name: check.name,
            kind: check.kind,
            target: check.target,
            method: check.method,
            expected_status: check.expected_status,
            body_contains: check.body_contains,
            timeout_secs: check.timeout_secs,
            interval_secs: check.interval_secs,
            paused: check.paused,
            failure_threshold: check.failure_threshold,
            success_threshold: check.success_threshold,
            retry_interval_secs: check.retry_interval_secs,
            request_body: check.request_body,
            headers: secrets
                .headers
                .into_iter()
                .map(|header| HeaderView { name: header.name })
                .collect(),
            auth: secrets.auth.as_ref().map(AuthView::from),
            body_excludes: check.body_excludes,
            json_path: check.json_path,
            json_op: check.json_op,
            json_value: check.json_value,
            dns_record: check.dns_record,
            dns_resolver: check.dns_resolver,
            follow_redirects: check.follow_redirects,
            accept_invalid_certs: check.accept_invalid_certs,
            domain_expires_at: check.domain_expires_at.map(|at| at.timestamp_millis()),
            status,
            last_checked_at: summary.checked_at,
            last_response_ms: summary.response_ms,
            uptime: summary.uptime,
            days: summary.days,
            created_at: check.created_at,
        }
    }
}

#[derive(Serialize, ToSchema)]
#[schema(as = UptimeOutage)]
pub struct UptimeOutageView {
    pub id: String,
    #[schema(value_type = String, example = "down")]
    pub kind: String,
    pub cause: String,
    #[serde(with = "daroyan_core::time")]
    pub started_at: DateTime<Utc>,
    #[serde(with = "daroyan_core::time::option")]
    pub resolved_at: Option<DateTime<Utc>>,
}

impl From<UptimeOutage> for UptimeOutageView {
    fn from(outage: UptimeOutage) -> Self {
        Self {
            id: outage.id,
            kind: outage.kind,
            cause: outage.cause,
            started_at: outage.started_at,
            resolved_at: outage.resolved_at,
        }
    }
}
