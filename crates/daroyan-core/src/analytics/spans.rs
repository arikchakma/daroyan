use std::sync::Arc;

use chrono::Utc;
use duckdb::types::Value as SqlValue;
use duckdb::{Connection, OptionalExt, params, params_from_iter};
use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
use opentelemetry_proto::tonic::common::v1::any_value::Value as AnyValueKind;
use opentelemetry_proto::tonic::common::v1::{AnyValue, KeyValue};
use opentelemetry_proto::tonic::trace::v1::span::Event;
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use utoipa::ToSchema;

use crate::analytics::{Analytics, clamp_future_us};
use crate::error::Result;
use crate::servers::hosts::HostIndex;

pub(crate) const MAX_TEXT_CHARS: usize = 4096;
const MAX_STACKTRACE_CHARS: usize = 16_384;
pub(crate) const UNKNOWN_SERVICE: &str = "unknown_service";
const EXCEPTION_EVENT: &str = "exception";
const TRACE_SLACK_US: i64 = 3_600_000_000;

pub struct SpanRow {
    pub trace_id: String,
    pub span_id: String,
    pub parent_span_id: Option<String>,
    pub service: Arc<str>,
    pub name: String,
    pub kind: &'static str,
    pub started_at: i64,
    pub duration_us: i64,
    pub status: &'static str,
    pub status_message: Option<String>,
    pub http_method: Option<String>,
    pub http_route: Option<String>,
    pub http_status: Option<i32>,
    pub attributes: Option<String>,
    pub resource: Option<Arc<str>>,
    pub events: Option<String>,
    pub received_at: i64,
    pub server_id: Option<Arc<str>>,
}

pub struct ExceptionRow {
    pub trace_id: String,
    pub span_id: String,
    pub service: Arc<str>,
    pub fingerprint: String,
    pub kind: String,
    pub message: String,
    pub stacktrace: Option<String>,
    pub occurred_at: i64,
}

pub(crate) fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    text.chars().take(max).collect()
}

pub(crate) fn to_json_value(value: &AnyValue) -> Value {
    match &value.value {
        Some(AnyValueKind::StringValue(text)) => json!(truncate(text, MAX_TEXT_CHARS)),
        Some(AnyValueKind::BoolValue(flag)) => json!(flag),
        Some(AnyValueKind::IntValue(number)) => json!(number),
        Some(AnyValueKind::DoubleValue(number)) => json!(number),
        Some(AnyValueKind::ArrayValue(array)) => {
            Value::Array(array.values.iter().map(to_json_value).collect())
        }
        Some(AnyValueKind::KvlistValue(list)) => to_json_map(&list.values),
        Some(AnyValueKind::BytesValue(bytes)) => json!(hex::encode(bytes)),
        _ => Value::Null,
    }
}

pub(crate) fn to_json_map(attributes: &[KeyValue]) -> Value {
    Value::Object(
        attributes
            .iter()
            .map(|attribute| {
                let value =
                    attribute.value.as_ref().map(to_json_value).unwrap_or(Value::Null);
                (attribute.key.clone(), value)
            })
            .collect::<Map<String, Value>>(),
    )
}

fn find<'a>(attributes: &'a [KeyValue], keys: &[&str]) -> Option<&'a AnyValue> {
    keys.iter().find_map(|key| {
        attributes
            .iter()
            .find(|attribute| attribute.key == *key)
            .and_then(|attribute| attribute.value.as_ref())
    })
}

pub(crate) fn find_text(attributes: &[KeyValue], keys: &[&str]) -> Option<String> {
    match &find(attributes, keys)?.value {
        Some(AnyValueKind::StringValue(text)) if !text.is_empty() => {
            Some(truncate(text, MAX_TEXT_CHARS))
        }
        Some(AnyValueKind::IntValue(number)) => Some(number.to_string()),
        _ => None,
    }
}

fn find_number(attributes: &[KeyValue], keys: &[&str]) -> Option<i64> {
    match &find(attributes, keys)?.value {
        Some(AnyValueKind::IntValue(number)) => Some(*number),
        Some(AnyValueKind::StringValue(text)) => text.parse().ok(),
        Some(AnyValueKind::DoubleValue(number)) => double_to_i64(*number),
        _ => None,
    }
}

fn double_to_i64(number: f64) -> Option<i64> {
    let number = number.trunc();
    let in_range = (i64::MIN as f64..i64::MAX as f64).contains(&number);
    in_range.then_some(number as i64)
}

pub(crate) fn to_hex(bytes: &[u8]) -> Option<String> {
    (!bytes.is_empty() && bytes.iter().any(|byte| *byte != 0)).then(|| hex::encode(bytes))
}

fn read_kind(kind: i32) -> &'static str {
    match kind {
        1 => "internal",
        2 => "server",
        3 => "client",
        4 => "producer",
        5 => "consumer",
        _ => "unspecified",
    }
}

fn read_status(code: i32) -> &'static str {
    match code {
        1 => "ok",
        2 => "error",
        _ => "unset",
    }
}

fn to_micros(nanos: u64) -> i64 {
    i64::try_from(nanos / 1_000).unwrap_or(i64::MAX)
}

pub fn fingerprint(
    service: &str,
    kind: &str,
    message: &str,
    stacktrace: Option<&str>,
) -> String {
    let frame = stacktrace.and_then(|stacktrace| {
        stacktrace.lines().map(str::trim).find(|line| {
            line.starts_with("at ") || line.starts_with("File ") || line.contains(".rs:")
        })
    });
    let anchor = frame.unwrap_or(message);
    let anchor: String = anchor.chars().filter(|char| !char.is_ascii_digit()).collect();
    hex::encode(&Sha256::digest(format!("{service}\n{kind}\n{anchor}").as_bytes())[..8])
}

fn to_exception(
    service: &Arc<str>,
    trace_id: &str,
    span_id: &str,
    event: &Event,
) -> Option<ExceptionRow> {
    if event.name != EXCEPTION_EVENT {
        return None;
    }
    let kind = find_text(&event.attributes, &["exception.type"])
        .unwrap_or_else(|| "Error".to_string());
    let message =
        find_text(&event.attributes, &["exception.message"]).unwrap_or_default();
    let stacktrace = match &find(&event.attributes, &["exception.stacktrace"])?.value {
        Some(AnyValueKind::StringValue(text)) => {
            Some(truncate(text, MAX_STACKTRACE_CHARS))
        }
        _ => None,
    };
    Some(ExceptionRow {
        trace_id: trace_id.to_string(),
        span_id: span_id.to_string(),
        service: service.clone(),
        fingerprint: fingerprint(service, &kind, &message, stacktrace.as_deref()),
        kind,
        message,
        stacktrace,
        occurred_at: to_micros(event.time_unix_nano),
    })
}

pub fn to_span_rows(
    request: &ExportTraceServiceRequest,
    hosts: &HostIndex,
    received_at: i64,
) -> (Vec<SpanRow>, Vec<ExceptionRow>) {
    let mut spans = Vec::new();
    let mut exceptions = Vec::new();
    for resource_spans in &request.resource_spans {
        let resource_attributes = resource_spans
            .resource
            .as_ref()
            .map(|resource| resource.attributes.as_slice())
            .unwrap_or_default();
        let service: Arc<str> = find_text(resource_attributes, &["service.name"])
            .unwrap_or_else(|| UNKNOWN_SERVICE.to_string())
            .into();
        let resource: Option<Arc<str>> =
            serde_json::to_string(&to_json_map(resource_attributes))
                .ok()
                .map(Into::into);
        let server_id: Option<Arc<str>> = find_text(resource_attributes, &["host.name"])
            .and_then(|host_name| hosts.find(&host_name).map(Into::into));
        for scope_spans in &resource_spans.scope_spans {
            for span in &scope_spans.spans {
                let Some(trace_id) = to_hex(&span.trace_id) else { continue };
                let Some(span_id) = to_hex(&span.span_id) else { continue };
                let started_at = to_micros(span.start_time_unix_nano);
                let duration_us = to_micros(
                    span.end_time_unix_nano.saturating_sub(span.start_time_unix_nano),
                );
                let status = span.status.as_ref();
                let events: Vec<Value> = span
                    .events
                    .iter()
                    .map(|event| {
                        json!({
                            "name": event.name,
                            "at": to_micros(event.time_unix_nano),
                            "attributes": to_json_map(&event.attributes),
                        })
                    })
                    .collect();
                exceptions.extend(span.events.iter().filter_map(|event| {
                    to_exception(&service, &trace_id, &span_id, event)
                }));
                spans.push(SpanRow {
                    parent_span_id: to_hex(&span.parent_span_id),
                    service: service.clone(),
                    name: truncate(&span.name, MAX_TEXT_CHARS),
                    kind: read_kind(span.kind),
                    started_at,
                    duration_us,
                    status: read_status(
                        status.map(|status| status.code).unwrap_or_default(),
                    ),
                    status_message: status
                        .map(|status| status.message.clone())
                        .filter(|message| !message.is_empty()),
                    http_method: find_text(
                        &span.attributes,
                        &["http.request.method", "http.method"],
                    ),
                    http_route: find_text(
                        &span.attributes,
                        &["http.route", "url.path", "http.target"],
                    ),
                    http_status: find_number(
                        &span.attributes,
                        &["http.response.status_code", "http.status_code"],
                    )
                    .and_then(|status| i32::try_from(status).ok()),
                    attributes: serde_json::to_string(&to_json_map(&span.attributes))
                        .ok(),
                    resource: resource.clone(),
                    events: (!events.is_empty())
                        .then(|| serde_json::to_string(&events).ok())
                        .flatten(),
                    received_at,
                    server_id: server_id.clone(),
                    trace_id: trace_id.clone(),
                    span_id,
                });
            }
        }
    }
    let now_us = received_at.saturating_mul(1_000);
    for span in &mut spans {
        span.started_at = clamp_future_us(span.started_at, now_us);
    }
    for exception in &mut exceptions {
        exception.occurred_at = clamp_future_us(exception.occurred_at, now_us);
    }
    (spans, exceptions)
}

pub fn append_spans(
    conn: &Connection,
    spans: &[SpanRow],
    exceptions: &[ExceptionRow],
) -> duckdb::Result<()> {
    if spans.is_empty() && exceptions.is_empty() {
        return Ok(());
    }
    let ingested_at = Utc::now().timestamp_millis();
    let mut appender = conn.appender("spans")?;
    for row in spans {
        appender.append_row(params![
            row.trace_id,
            row.span_id,
            row.parent_span_id,
            &*row.service,
            row.name,
            row.kind,
            row.started_at,
            row.duration_us,
            row.status,
            row.status_message,
            row.http_method,
            row.http_route,
            row.http_status,
            row.attributes,
            row.resource.as_deref(),
            row.events,
            row.received_at,
            row.server_id.as_deref(),
            ingested_at,
        ])?;
    }
    appender.flush()?;

    let mut appender = conn.appender("span_exceptions")?;
    for row in exceptions {
        appender.append_row(params![
            row.trace_id,
            row.span_id,
            &*row.service,
            row.fingerprint,
            row.kind,
            row.message,
            row.stacktrace,
            row.occurred_at,
            ingested_at,
        ])?;
    }
    appender.flush()
}

#[derive(Clone, Debug, Default)]
pub struct TraceQuery {
    pub since: i64,
    pub until: Option<i64>,
    pub service: Option<String>,
    pub server_id: Option<String>,
    pub is_error: bool,
    pub min_duration_us: Option<i64>,
    pub search: Option<String>,
    pub limit: u32,
    pub offset: u32,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = TraceSummary)]
pub struct TraceSummary {
    pub trace_id: String,
    pub service: String,
    pub name: String,
    pub started_at: i64,
    pub duration_us: i64,
    pub span_count: i64,
    pub error_count: i64,
    pub http_method: Option<String>,
    pub http_route: Option<String>,
    pub http_status: Option<i32>,
    pub services: Vec<String>,
    pub host: Option<String>,
    pub server_id: Option<String>,
}

pub async fn list_traces(
    analytics: &Analytics,
    query: TraceQuery,
) -> Result<Vec<TraceSummary>> {
    analytics
        .read(move |conn| {
            let mut statement = conn.prepare(
                "SELECT trace_id,
                        arg_min(service, (parent_span_id IS NOT NULL, started_at)),
                        arg_min(name, (parent_span_id IS NOT NULL, started_at)),
                        min(started_at),
                        max(started_at + duration_us) - min(started_at),
                        count(*),
                        count(*) FILTER (WHERE status = 'error'),
                        arg_min(http_method, (parent_span_id IS NOT NULL, started_at)),
                        arg_min(http_route, (parent_span_id IS NOT NULL, started_at)),
                        arg_min(http_status, (parent_span_id IS NOT NULL, started_at)),
                        string_agg(DISTINCT service, '\n' ORDER BY service),
                        arg_min(json_extract_string(resource, '$.\"host.name\"'), (parent_span_id IS NOT NULL, started_at)),
                        arg_min(server_id, (parent_span_id IS NOT NULL, started_at))
                 FROM spans
                 WHERE started_at >= ?1 - ?10
                   AND (?2 IS NULL OR started_at < ?2 + ?10)
                   AND trace_id IN (
                     SELECT DISTINCT trace_id FROM spans
                     WHERE started_at >= ?1
                       AND (?2 IS NULL OR started_at < ?2)
                       AND (?3 IS NULL OR service = ?3)
                       AND (?4 IS NULL OR name ILIKE '%' || ?4 || '%' OR http_route ILIKE '%' || ?4 || '%' OR trace_id = ?4)
                       AND (?9 IS NULL OR server_id = ?9)
                 )
                 GROUP BY trace_id
                 HAVING (NOT ?5 OR count(*) FILTER (WHERE status = 'error') > 0)
                    AND (?6 IS NULL OR max(started_at + duration_us) - min(started_at) >= ?6)
                 ORDER BY min(started_at) DESC, trace_id
                 LIMIT ?7 OFFSET ?8",
            )?;
            let rows = statement.query_map(
                params![
                    query.since,
                    query.until,
                    query.service,
                    query.search,
                    query.is_error,
                    query.min_duration_us,
                    query.limit,
                    query.offset,
                    query.server_id,
                    TRACE_SLACK_US,
                ],
                |row| {
                    Ok(TraceSummary {
                        trace_id: row.get(0)?,
                        service: row.get(1)?,
                        name: row.get(2)?,
                        started_at: row.get(3)?,
                        duration_us: row.get(4)?,
                        span_count: row.get(5)?,
                        error_count: row.get(6)?,
                        http_method: row.get(7)?,
                        http_route: row.get(8)?,
                        http_status: row.get(9)?,
                        services: row
                            .get::<_, Option<String>>(10)?
                            .map(|services| services.split('\n').map(str::to_string).collect())
                            .unwrap_or_default(),
                        host: row.get(11)?,
                        server_id: row.get(12)?,
                    })
                },
            )?;
            rows.collect()
        })
        .await
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = TraceSpan)]
pub struct SpanItem {
    pub span_id: String,
    pub parent_span_id: Option<String>,
    pub service: String,
    pub name: String,
    pub kind: String,
    pub started_at: i64,
    pub duration_us: i64,
    pub status: String,
    pub status_message: Option<String>,
    pub http_method: Option<String>,
    pub http_route: Option<String>,
    pub http_status: Option<i32>,
    #[schema(value_type = Object)]
    pub attributes: Value,
    #[schema(value_type = Object)]
    pub resource: Value,
    #[schema(value_type = Vec<Object>)]
    pub events: Value,
    pub server_id: Option<String>,
}

fn read_json(text: Option<String>) -> Value {
    text.and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null)
}

pub async fn get_trace(
    analytics: &Analytics,
    trace_id: String,
    at: Option<i64>,
) -> Result<Vec<SpanItem>> {
    if let Some(at) = at {
        let range = (at - TRACE_SLACK_US, at + TRACE_SLACK_US);
        let spans = read_trace(analytics, trace_id.clone(), Some(range)).await?;
        if !spans.is_empty() {
            return Ok(spans);
        }
    }

    read_trace(analytics, trace_id, None).await
}

async fn read_trace(
    analytics: &Analytics,
    trace_id: String,
    range: Option<(i64, i64)>,
) -> Result<Vec<SpanItem>> {
    let (since, until) = range.unzip();
    analytics
        .read(move |conn| {
            let mut statement = conn.prepare(
                "SELECT span_id, parent_span_id, service, name, kind, started_at, duration_us, status,
                        status_message, http_method, http_route, http_status,
                        attributes::VARCHAR, resource::VARCHAR, events::VARCHAR, server_id
                 FROM spans
                 WHERE trace_id = ?1
                   AND (?2 IS NULL OR started_at >= ?2)
                   AND (?3 IS NULL OR started_at <= ?3)
                 ORDER BY started_at, span_id",
            )?;
            let rows = statement.query_map(params![trace_id, since, until], |row| {
                Ok(SpanItem {
                    span_id: row.get(0)?,
                    parent_span_id: row.get(1)?,
                    service: row.get(2)?,
                    name: row.get(3)?,
                    kind: row.get(4)?,
                    started_at: row.get(5)?,
                    duration_us: row.get(6)?,
                    status: row.get(7)?,
                    status_message: row.get(8)?,
                    http_method: row.get(9)?,
                    http_route: row.get(10)?,
                    http_status: row.get(11)?,
                    attributes: read_json(row.get(12)?),
                    resource: read_json(row.get(13)?),
                    events: read_json(row.get(14)?),
                    server_id: row.get(15)?,
                })
            })?;
            rows.collect()
        })
        .await
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = TraceService)]
pub struct ServiceSummary {
    pub service: String,
    pub span_count: i64,
    pub error_count: i64,
    pub p95_us: Option<f64>,
    pub last_seen_at: i64,
}

pub async fn list_services(
    analytics: &Analytics,
    since: i64,
) -> Result<Vec<ServiceSummary>> {
    analytics
        .read(move |conn| {
            let mut statement = conn.prepare(
                "SELECT service, count(*), count(*) FILTER (WHERE status = 'error'),
                        quantile_cont(duration_us, 0.95) FILTER (WHERE kind = 'server' OR parent_span_id IS NULL),
                        max(started_at)
                 FROM spans WHERE started_at >= ? GROUP BY service ORDER BY service",
            )?;
            let rows = statement.query_map([since], |row| {
                Ok(ServiceSummary {
                    service: row.get(0)?,
                    span_count: row.get(1)?,
                    error_count: row.get(2)?,
                    p95_us: row.get(3)?,
                    last_seen_at: row.get(4)?,
                })
            })?;
            rows.collect()
        })
        .await
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = Issue)]
pub struct IssueSummary {
    pub fingerprint: String,
    pub service: String,
    pub kind: String,
    pub message: String,
    pub count: i64,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
    pub trace_id: String,
}

pub async fn list_issues(analytics: &Analytics, since: i64) -> Result<Vec<IssueSummary>> {
    analytics
        .read(move |conn| {
            let mut statement = conn.prepare(
                "SELECT fingerprint, arg_max(service, occurred_at), arg_max(type, occurred_at),
                        arg_max(message, occurred_at), count(*), min(occurred_at), max(occurred_at),
                        arg_max(trace_id, occurred_at)
                 FROM span_exceptions WHERE occurred_at >= ?
                 GROUP BY fingerprint ORDER BY max(occurred_at) DESC LIMIT 500",
            )?;
            let rows = statement.query_map([since], |row| {
                Ok(IssueSummary {
                    fingerprint: row.get(0)?,
                    service: row.get(1)?,
                    kind: row.get(2)?,
                    message: row.get(3)?,
                    count: row.get(4)?,
                    first_seen_at: row.get(5)?,
                    last_seen_at: row.get(6)?,
                    trace_id: row.get(7)?,
                })
            })?;
            rows.collect()
        })
        .await
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = IssueEvent)]
pub struct IssueEvent {
    pub trace_id: String,
    pub span_id: String,
    pub message: String,
    pub stacktrace: Option<String>,
    pub occurred_at: i64,
}

pub async fn list_issue_events(
    analytics: &Analytics,
    fingerprint: String,
    limit: u32,
) -> Result<Vec<IssueEvent>> {
    analytics
        .read(move |conn| {
            let mut statement = conn.prepare(
                "SELECT trace_id, span_id, message, stacktrace, occurred_at
                 FROM span_exceptions WHERE fingerprint = ? ORDER BY occurred_at DESC LIMIT ?",
            )?;
            let rows = statement.query_map(params![fingerprint, limit], |row| {
                Ok(IssueEvent {
                    trace_id: row.get(0)?,
                    span_id: row.get(1)?,
                    message: row.get(2)?,
                    stacktrace: row.get(3)?,
                    occurred_at: row.get(4)?,
                })
            })?;
            rows.collect()
        })
        .await
}

pub const TRACES_TARGET_ID: &str = "traces";
pub const TRACES_TARGET_NAME: &str = "Traces";

const SPAN_ROUTE: &str = "coalesce(http_route, name)";
const ENTRY_SPAN: &str = "(kind IN ('server', 'consumer') OR parent_span_id IS NULL)";
const FAILED_SPAN: &str = "(status = 'error' OR coalesce(http_status, 0) >= 500)";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpanMatch {
    pub service: Option<String>,
    pub route: Option<String>,
    pub is_entry_only: bool,
    pub is_by_route: bool,
    pub quantile: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpanOrder {
    Requests,
    Errors,
    Duration,
}

impl SpanOrder {
    fn to_sql(self) -> &'static str {
        match self {
            Self::Requests => "requests DESC",
            Self::Errors => "errors DESC, requests DESC",
            Self::Duration => "duration_us DESC NULLS LAST, requests DESC",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SpanStat {
    pub service: String,
    pub route: Option<String>,
    pub requests: u64,
    pub errors: u64,
    pub duration_us: Option<f64>,
}

impl SpanStat {
    pub fn error_percent(&self) -> f64 {
        if self.requests == 0 {
            return 0.0;
        }
        self.errors as f64 * 100.0 / self.requests as f64
    }
}

impl SpanMatch {
    fn to_select(&self) -> String {
        let route = if self.is_by_route { SPAN_ROUTE } else { "NULL::VARCHAR" };
        let duration = match self.quantile {
            Some(quantile) => format!("quantile_cont(duration_us, {quantile})"),
            None => "NULL::DOUBLE".to_string(),
        };

        format!(
            "service, {route} AS route, count(*) AS requests, \
             count(*) FILTER (WHERE {FAILED_SPAN}) AS errors, {duration} AS duration_us"
        )
    }

    fn to_group(&self) -> &'static str {
        if self.is_by_route { "service, route" } else { "service" }
    }

    fn push_filters(&self, sql: &mut String, values: &mut Vec<SqlValue>) {
        if self.is_entry_only {
            sql.push_str(" AND ");
            sql.push_str(ENTRY_SPAN);
        }

        if let Some(service) = &self.service {
            sql.push_str(" AND service = ?");
            values.push(SqlValue::Text(service.clone()));
        }

        if let Some(route) = &self.route {
            sql.push_str(" AND (http_route = ? OR name = ?)");
            values.push(SqlValue::Text(route.clone()));
            values.push(SqlValue::Text(route.clone()));
        }
    }
}

fn read_span_stat(row: &duckdb::Row, offset: usize) -> duckdb::Result<SpanStat> {
    Ok(SpanStat {
        service: row.get(offset)?,
        route: row.get(offset + 1)?,
        requests: row.get(offset + 2)?,
        errors: row.get(offset + 3)?,
        duration_us: row.get(offset + 4)?,
    })
}

pub async fn measure_spans(
    analytics: &Analytics,
    matcher: SpanMatch,
    since_us: i64,
    order: SpanOrder,
    limit: u32,
) -> Result<Vec<SpanStat>> {
    analytics
        .read(move |conn| {
            let mut sql = format!(
                "SELECT {} FROM spans WHERE started_at >= ?",
                matcher.to_select()
            );
            let mut values = vec![SqlValue::BigInt(since_us)];

            matcher.push_filters(&mut sql, &mut values);
            sql.push_str(&format!(
                " GROUP BY {} ORDER BY {}, service, route LIMIT ?",
                matcher.to_group(),
                order.to_sql()
            ));
            values.push(SqlValue::UInt(limit));

            let mut statement = conn.prepare(&sql)?;
            statement
                .query_map(params_from_iter(values), |row| read_span_stat(row, 0))?
                .collect()
        })
        .await
}

pub async fn measure_span_windows(
    analytics: &Analytics,
    matcher: SpanMatch,
    since_us: i64,
    window_us: i64,
    min_requests: u32,
    limit: u32,
) -> Result<Vec<(i64, SpanStat)>> {
    analytics
        .read(move |conn| {
            let mut sql = format!(
                "SELECT started_at // ? AS bucket, {} FROM spans WHERE started_at >= ?",
                matcher.to_select()
            );
            let mut values =
                vec![SqlValue::BigInt(window_us), SqlValue::BigInt(since_us)];

            matcher.push_filters(&mut sql, &mut values);
            sql.push_str(&format!(
                " GROUP BY bucket, {} HAVING count(*) >= ? \
                 ORDER BY bucket DESC, service, route LIMIT ?",
                matcher.to_group()
            ));
            values.push(SqlValue::UInt(min_requests));
            values.push(SqlValue::UInt(limit));

            let mut statement = conn.prepare(&sql)?;
            let mut windows = statement
                .query_map(params_from_iter(values), |row| {
                    Ok((row.get(0)?, read_span_stat(row, 1)?))
                })?
                .collect::<duckdb::Result<Vec<_>>>()?;

            windows.reverse();
            Ok(windows)
        })
        .await
}

pub async fn read_last_span_at(analytics: &Analytics) -> Result<Option<i64>> {
    analytics
        .read(|conn| {
            conn.query_row("SELECT max(received_at) FROM spans", [], |row| {
                row.get::<_, Option<i64>>(0)
            })
            .optional()
            .map(Option::flatten)
        })
        .await
}

#[cfg(test)]
mod tests {
    use opentelemetry_proto::tonic::common::v1::{AnyValue, KeyValue};
    use opentelemetry_proto::tonic::resource::v1::Resource;
    use opentelemetry_proto::tonic::trace::v1::{
        ResourceSpans, ScopeSpans, Span, Status,
    };

    use super::*;

    fn text(key: &str, value: &str) -> KeyValue {
        KeyValue {
            key: key.to_string(),
            value: Some(AnyValue {
                value: Some(AnyValueKind::StringValue(value.to_string())),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn keeps_only_finite_in_range_doubles() {
        assert_eq!(double_to_i64(404.9), Some(404));
        assert_eq!(double_to_i64(-2.5), Some(-2));
        assert_eq!(double_to_i64(f64::NAN), None);
        assert_eq!(double_to_i64(f64::INFINITY), None);
        assert_eq!(double_to_i64(1e30), None);
    }

    #[test]
    fn reads_spans_and_their_exceptions() {
        let request = ExportTraceServiceRequest {
            resource_spans: vec![ResourceSpans {
                resource: Some(Resource {
                    attributes: vec![text("service.name", "api")],
                    ..Default::default()
                }),
                scope_spans: vec![ScopeSpans {
                    spans: vec![Span {
                        trace_id: vec![1; 16],
                        span_id: vec![2; 8],
                        name: "GET /users/:id".to_string(),
                        kind: 2,
                        start_time_unix_nano: 1_000_000_000,
                        end_time_unix_nano: 1_250_000_000,
                        attributes: vec![
                            text("http.request.method", "GET"),
                            text("http.route", "/users/:id"),
                            KeyValue {
                                key: "http.response.status_code".to_string(),
                                value: Some(AnyValue {
                                    value: Some(AnyValueKind::IntValue(500)),
                                }),
                                ..Default::default()
                            },
                        ],
                        events: vec![Event {
                            name: "exception".to_string(),
                            time_unix_nano: 1_200_000_000,
                            attributes: vec![
                                text("exception.type", "TypeError"),
                                text("exception.message", "user 42 is undefined"),
                                text(
                                    "exception.stacktrace",
                                    "TypeError: boom\n    at load (src/users.ts:12:5)",
                                ),
                            ],
                            ..Default::default()
                        }],
                        status: Some(Status { code: 2, message: "boom".to_string() }),
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            }],
        };
        let (spans, exceptions) = to_span_rows(&request, &HostIndex::default(), 5);
        let span = &spans[0];
        assert_eq!(span.trace_id, "01010101010101010101010101010101");
        assert_eq!(span.parent_span_id, None);
        assert_eq!(&*span.service, "api");
        assert_eq!(span.kind, "server");
        assert_eq!((span.started_at, span.duration_us), (1_000_000, 250_000));
        assert_eq!(span.status, "error");
        assert_eq!(span.http_method.as_deref(), Some("GET"));
        assert_eq!(span.http_status, Some(500));
        assert_eq!(exceptions[0].kind, "TypeError");
        assert_eq!(
            exceptions[0].fingerprint,
            fingerprint(
                "api",
                "TypeError",
                "user 7 is undefined",
                Some("x\n at load (src/users.ts:99:1)")
            )
        );
    }

    #[test]
    fn shares_one_resource_across_its_spans() {
        let span = |id: u8| Span {
            trace_id: vec![1; 16],
            span_id: vec![id; 8],
            ..Default::default()
        };
        let request = ExportTraceServiceRequest {
            resource_spans: vec![ResourceSpans {
                resource: Some(Resource {
                    attributes: vec![
                        text("service.name", "api"),
                        text("process.command_line", &"x".repeat(100_000)),
                    ],
                    ..Default::default()
                }),
                scope_spans: vec![ScopeSpans {
                    spans: vec![span(2), span(3)],
                    ..Default::default()
                }],
                ..Default::default()
            }],
        };
        let (spans, _) = to_span_rows(&request, &HostIndex::default(), 5);
        assert!(Arc::ptr_eq(&spans[0].service, &spans[1].service));
        assert!(Arc::ptr_eq(
            spans[0].resource.as_ref().unwrap(),
            spans[1].resource.as_ref().unwrap()
        ));
    }
}
