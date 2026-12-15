use std::collections::BTreeMap;

use duckdb::types::Value as SqlValue;
use duckdb::{Connection, params, params_from_iter};
use serde::Serialize;
use utoipa::ToSchema;

use crate::analytics::Analytics;
use crate::error::Result;

const CURSOR: &str = "span_rollups";
const LAG_MS: i64 = 60_000;
const MINUTE_MS: i64 = 60_000;
const BUCKETS: usize = 64;
const FIRST_BOUND_US: f64 = 100.0;
const MAX_OPERATIONS: usize = 100;

const ENTRY: &str = "kind IN ('server', 'consumer') OR parent_span_id IS NULL";
const ID_SEGMENT: &str = "'/([0-9]+|[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}|[0-9a-fA-F]{16,})(/|$)'";

fn attribute(key: &str) -> String {
    format!("json_extract_string(attributes, '$.\"{key}\"')")
}

fn is_failed(alias: &str) -> String {
    format!("({alias}status = 'error' OR coalesce({alias}http_status, 0) >= 500)")
}

fn to_endpoint() -> String {
    let route = "CASE WHEN http_route IS NULL THEN name \
                 ELSE concat_ws(' ', http_method, split_part(http_route, '?', 1)) END";
    let once = format!("regexp_replace({route}, {ID_SEGMENT}, '/{{id}}\\2', 'g')");
    let twice = format!("regexp_replace({once}, {ID_SEGMENT}, '/{{id}}\\2', 'g')");
    format!("left({twice}, 200)")
}

fn to_query() -> String {
    let text = format!(
        "coalesce({}, {}, {}, name)",
        attribute("db.query.text"),
        attribute("db.statement"),
        attribute("db.query.summary")
    );
    let strings = format!("regexp_replace({text}, '''(?:[^'']|'''')*''', '?', 'g')");
    let numbers = format!(
        "regexp_replace({strings}, '([^\\w$?])-?[0-9]+(?:\\.[0-9]+)?\\b', '\\1?', 'g')"
    );
    let lists = format!(
        "regexp_replace({numbers}, '\\(\\s*\\?(?:\\s*,\\s*\\?)*\\s*\\)', '(?)', 'g')"
    );
    format!("left(trim(regexp_replace({lists}, '\\s+', ' ', 'g')), 300)")
}

fn with_port(host: &str, port: &str) -> String {
    let (host, port) = (attribute(host), attribute(port));
    format!(
        "CASE WHEN {port} IS NULL OR {port} IN ('80', '443') THEN {host} \
         ELSE {host} || ':' || {port} END"
    )
}

fn to_host() -> String {
    format!(
        "coalesce({}, {}, {}, nullif(regexp_extract(coalesce({}, {}), \
         '^[A-Za-z][A-Za-z0-9+.-]*://(?:[^/?#@]*@)?([^/?#]+)', 1), ''))",
        attribute("peer.service"),
        with_port("server.address", "server.port"),
        with_port("net.peer.name", "net.peer.port"),
        attribute("url.full"),
        attribute("http.url"),
    )
}

fn to_rollup_sql() -> String {
    let received = "coalesce(ingested_at, received_at)";
    let minute = "started_at // 60000000 * 60000";
    let failed = is_failed("");
    let db_system =
        format!("coalesce({}, {})", attribute("db.system.name"), attribute("db.system"));
    let pair_received = "greatest(coalesce(p.ingested_at, p.received_at), \
                         coalesce(c.ingested_at, c.received_at))";

    format!(
        "INSERT INTO span_rollups \
         SELECT minute, service, kind, target, system, \
                CAST(least(greatest(ceil(2 * log2(greatest(duration_us, 1) / {FIRST_BOUND_US})), 0), {}) AS UTINYINT) AS bucket, \
                count(*), count(*) FILTER (WHERE failed), CAST(sum(duration_us) AS BIGINT), ?2 \
         FROM ( \
           WITH batch AS ( \
             SELECT *, {db_system} AS db_system FROM spans \
             WHERE {received} > ?1 AND {received} <= ?2 \
           ) \
           SELECT {minute} AS minute, service, 'endpoint' AS kind, {endpoint} AS target, \
                  '' AS system, duration_us, {failed} AS failed \
           FROM batch WHERE {ENTRY} \
           UNION ALL \
           SELECT {minute}, service, 'database', {query}, db_system, duration_us, {failed} \
           FROM batch WHERE kind <> 'server' AND db_system IS NOT NULL \
           UNION ALL \
           SELECT {minute}, service, 'external', host, '', duration_us, {failed} \
           FROM (SELECT *, {host} AS host FROM batch WHERE kind = 'client' AND db_system IS NULL) b \
           WHERE host IS NOT NULL AND NOT EXISTS ( \
             SELECT 1 FROM spans c \
             WHERE c.trace_id = b.trace_id AND c.parent_span_id = b.span_id \
               AND c.service <> b.service AND c.kind IN ('server', 'consumer') \
           ) \
           UNION ALL \
           SELECT p.started_at // 60000000 * 60000, p.service, 'call', c.service, '', \
                  CASE WHEN p.kind IN ('client', 'producer') THEN p.duration_us ELSE c.duration_us END, \
                  {parent_failed} OR {child_failed} \
           FROM spans p JOIN spans c ON c.trace_id = p.trace_id AND c.parent_span_id = p.span_id \
           WHERE c.service <> p.service AND c.kind IN ('server', 'consumer') \
             AND p.trace_id IN (SELECT trace_id FROM batch) \
             AND {pair_received} > ?1 AND {pair_received} <= ?2 \
         ) \
         GROUP BY minute, service, kind, target, system, bucket \
         ON CONFLICT DO UPDATE SET requests = requests + excluded.requests, \
           errors = errors + excluded.errors, duration_us = duration_us + excluded.duration_us, \
           ingested_at = excluded.ingested_at",
        BUCKETS - 1,
        endpoint = to_endpoint(),
        query = to_query(),
        host = to_host(),
        parent_failed = is_failed("p."),
        child_failed = is_failed("c."),
    )
}

fn read_cursor(conn: &Connection) -> duckdb::Result<i64> {
    conn.query_row(
        "SELECT greatest( \
           coalesce((SELECT value FROM archive_state WHERE name = ?), 0), \
           coalesce((SELECT max(ingested_at) FROM span_rollups), 0))",
        [CURSOR],
        |row| row.get(0),
    )
}

pub fn roll_up_spans(conn: &Connection, now_ms: i64) -> duckdb::Result<usize> {
    let start = read_cursor(conn)?;
    let end = now_ms - LAG_MS;
    if end <= start {
        return Ok(0);
    }

    conn.execute_batch("BEGIN TRANSACTION")?;
    let rolled = conn.execute(&to_rollup_sql(), params![start, end]).and_then(|rows| {
        conn.execute(
            "INSERT OR REPLACE INTO archive_state (name, value) VALUES (?, ?)",
            params![CURSOR, end],
        )?;
        Ok(rows)
    });
    match rolled {
        Ok(rows) => {
            conn.execute_batch("COMMIT")?;
            Ok(rows)
        }
        Err(error) => {
            conn.execute_batch("ROLLBACK").ok();
            Err(error)
        }
    }
}

fn to_bound_us(bucket: usize) -> f64 {
    FIRST_BOUND_US * 2_f64.powf(bucket as f64 / 2.0)
}

#[derive(Clone, Debug, PartialEq)]
struct Histogram {
    counts: [u64; BUCKETS],
    requests: u64,
    errors: u64,
    duration_us: i64,
    last_minute: i64,
}

impl Default for Histogram {
    fn default() -> Self {
        Self {
            counts: [0; BUCKETS],
            requests: 0,
            errors: 0,
            duration_us: 0,
            last_minute: 0,
        }
    }
}

impl Histogram {
    fn add(&mut self, row: &BucketRow) {
        self.counts[usize::from(row.bucket).min(BUCKETS - 1)] += row.requests;
        self.requests += row.requests;
        self.errors += row.errors;
        self.duration_us += row.duration_us;
        self.last_minute = self.last_minute.max(row.last_minute);
    }

    fn merge(&mut self, other: &Self) {
        for (count, other) in self.counts.iter_mut().zip(other.counts) {
            *count += other;
        }
        self.requests += other.requests;
        self.errors += other.errors;
        self.duration_us += other.duration_us;
        self.last_minute = self.last_minute.max(other.last_minute);
    }

    fn quantile(&self, quantile: f64) -> Option<f64> {
        if self.requests == 0 {
            return None;
        }

        let rank = quantile * self.requests as f64;
        let mut seen = 0;
        for (bucket, &count) in self.counts.iter().enumerate() {
            if count == 0 || ((seen + count) as f64) < rank {
                seen += count;
                continue;
            }

            let lower = if bucket == 0 { 0.0 } else { to_bound_us(bucket - 1) };
            let share = (rank - seen as f64) / count as f64;
            return Some(lower + (to_bound_us(bucket) - lower) * share.clamp(0.0, 1.0));
        }
        None
    }

    fn to_latency(&self) -> Latency {
        Latency {
            p50_us: self.quantile(0.5),
            p95_us: self.quantile(0.95),
            p99_us: self.quantile(0.99),
        }
    }
}

struct BucketRow {
    key: (String, String, i64),
    bucket: u8,
    requests: u64,
    errors: u64,
    duration_us: i64,
    last_minute: i64,
}

struct Filter<'a> {
    keys: [&'a str; 3],
    clause: String,
    values: Vec<SqlValue>,
}

fn fold(
    conn: &Connection,
    since: i64,
    until: i64,
    filter: Filter<'_>,
) -> duckdb::Result<BTreeMap<(String, String, i64), Histogram>> {
    let [first, second, third] = filter.keys;
    let sql = format!(
        "SELECT {first}, {second}, {third}, bucket, CAST(sum(requests) AS UBIGINT), \
                CAST(sum(errors) AS UBIGINT), CAST(sum(duration_us) AS BIGINT), max(minute) \
         FROM span_rollups WHERE minute >= ? AND minute < ? AND {} \
         GROUP BY ALL",
        filter.clause
    );
    let mut values = vec![SqlValue::BigInt(since), SqlValue::BigInt(until)];
    values.extend(filter.values);

    let mut statement = conn.prepare(&sql)?;
    let rows = statement.query_map(params_from_iter(values), |row| {
        Ok(BucketRow {
            key: (row.get(0)?, row.get(1)?, row.get(2)?),
            bucket: row.get(3)?,
            requests: row.get(4)?,
            errors: row.get(5)?,
            duration_us: row.get(6)?,
            last_minute: row.get(7)?,
        })
    })?;

    let mut histograms: BTreeMap<_, Histogram> = BTreeMap::new();
    for row in rows {
        let row = row?;
        histograms.entry(row.key.clone()).or_default().add(&row);
    }
    Ok(histograms)
}

fn to_slot(slot_ms: i64) -> String {
    format!("minute // {slot_ms} * {slot_ms}")
}

pub fn to_slot_ms(since: i64, until: i64, points: i64) -> i64 {
    let span = (until - since).max(MINUTE_MS);
    let slot = (span + points * MINUTE_MS - 1) / (points * MINUTE_MS);
    slot.max(1) * MINUTE_MS
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, ToSchema)]
#[schema(as = ServiceLatency)]
pub struct Latency {
    pub p50_us: Option<f64>,
    pub p95_us: Option<f64>,
    pub p99_us: Option<f64>,
}

#[derive(Debug, PartialEq, Serialize, ToSchema)]
#[schema(as = ServicePoint)]
pub struct ServicePoint {
    pub at: i64,
    pub requests: u64,
    pub errors: u64,
    #[serde(flatten)]
    pub latency: Latency,
}

#[derive(Debug, PartialEq, Serialize, ToSchema)]
#[schema(as = Service)]
pub struct ServiceStats {
    pub service: String,
    pub requests: u64,
    pub errors: u64,
    #[serde(flatten)]
    pub latency: Latency,
    pub last_seen_at: i64,
    pub points: Vec<ServicePoint>,
}

#[derive(Debug, PartialEq, Serialize, ToSchema)]
#[schema(as = ServiceOperation)]
pub struct OperationStats {
    pub name: String,
    pub system: Option<String>,
    pub requests: u64,
    pub errors: u64,
    #[serde(flatten)]
    pub latency: Latency,
    pub total_us: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Service,
    Database,
    External,
}

#[derive(Debug, PartialEq, Serialize, ToSchema)]
#[schema(as = ServiceEdge)]
pub struct ServiceEdge {
    pub caller: String,
    pub callee: String,
    pub callee_kind: NodeKind,
    pub requests: u64,
    pub errors: u64,
    #[serde(flatten)]
    pub latency: Latency,
}

#[derive(Debug, PartialEq, Serialize, ToSchema)]
#[schema(as = ServiceDetail)]
pub struct ServiceDetail {
    #[serde(flatten)]
    pub stats: ServiceStats,
    pub until: i64,
    pub slot_ms: i64,
    pub endpoints: Vec<OperationStats>,
    pub databases: Vec<OperationStats>,
    pub externals: Vec<OperationStats>,
    pub callers: Vec<ServiceEdge>,
    pub callees: Vec<ServiceEdge>,
}

fn to_point(at: i64, histogram: &Histogram) -> ServicePoint {
    ServicePoint {
        at,
        requests: histogram.requests,
        errors: histogram.errors,
        latency: histogram.to_latency(),
    }
}

fn to_stats(
    service: String,
    by_slot: BTreeMap<(String, String, i64), Histogram>,
) -> Option<ServiceStats> {
    let mut total = Histogram::default();
    let mut points = Vec::new();
    for ((_, _, at), histogram) in by_slot {
        total.merge(&histogram);
        points.push(to_point(at, &histogram));
    }

    (total.requests > 0).then(|| ServiceStats {
        service,
        requests: total.requests,
        errors: total.errors,
        latency: total.to_latency(),
        last_seen_at: total.last_minute,
        points,
    })
}

fn to_operations(
    histograms: BTreeMap<(String, String, i64), Histogram>,
) -> Vec<OperationStats> {
    let mut operations: Vec<OperationStats> = histograms
        .into_iter()
        .map(|((name, system, _), histogram)| OperationStats {
            name,
            system: (!system.is_empty()).then_some(system),
            requests: histogram.requests,
            errors: histogram.errors,
            latency: histogram.to_latency(),
            total_us: histogram.duration_us,
        })
        .collect();
    operations
        .sort_by(|a, b| b.total_us.cmp(&a.total_us).then_with(|| a.name.cmp(&b.name)));
    operations.truncate(MAX_OPERATIONS);
    operations
}

fn read_edges(
    conn: &Connection,
    since: i64,
    until: i64,
    clause: &str,
    values: Vec<SqlValue>,
) -> duckdb::Result<Vec<ServiceEdge>> {
    let histograms = fold(
        conn,
        since,
        until,
        Filter {
            keys: [
                "service",
                "CASE kind WHEN 'database' THEN system ELSE target END",
                "CASE kind WHEN 'database' THEN 1 WHEN 'external' THEN 2 ELSE 0 END",
            ],
            clause: format!("kind IN ('call', 'database', 'external') AND {clause}"),
            values,
        },
    )?;

    let mut edges: Vec<ServiceEdge> = histograms
        .into_iter()
        .map(|((caller, callee, kind), histogram)| ServiceEdge {
            caller,
            callee,
            callee_kind: match kind {
                1 => NodeKind::Database,
                2 => NodeKind::External,
                _ => NodeKind::Service,
            },
            requests: histogram.requests,
            errors: histogram.errors,
            latency: histogram.to_latency(),
        })
        .collect();
    edges.sort_by(|a, b| {
        b.requests.cmp(&a.requests).then_with(|| a.callee.cmp(&b.callee))
    });
    Ok(edges)
}

pub async fn list_service_stats(
    analytics: &Analytics,
    since: i64,
    until: i64,
    slot_ms: i64,
) -> Result<Vec<ServiceStats>> {
    analytics
        .read(move |conn| {
            let slot = to_slot(slot_ms);
            let histograms = fold(
                conn,
                since,
                until,
                Filter {
                    keys: ["service", "''", slot.as_str()],
                    clause: "kind = 'endpoint'".to_string(),
                    values: Vec::new(),
                },
            )?;

            let mut by_service: BTreeMap<String, BTreeMap<_, Histogram>> =
                BTreeMap::new();
            for (key, histogram) in histograms {
                by_service.entry(key.0.clone()).or_default().insert(key, histogram);
            }
            Ok(by_service
                .into_iter()
                .filter_map(|(service, by_slot)| to_stats(service, by_slot))
                .collect())
        })
        .await
}

pub async fn list_service_edges(
    analytics: &Analytics,
    since: i64,
    until: i64,
) -> Result<Vec<ServiceEdge>> {
    analytics
        .read(move |conn| read_edges(conn, since, until, "true", Vec::new()))
        .await
}

pub async fn find_service(
    analytics: &Analytics,
    service: String,
    since: i64,
    until: i64,
    slot_ms: i64,
) -> Result<Option<ServiceDetail>> {
    analytics
        .read(move |conn| {
            let by_kind = |kind: &str, keys: [&str; 3]| {
                fold(
                    conn,
                    since,
                    until,
                    Filter {
                        keys,
                        clause: "kind = ? AND service = ?".to_string(),
                        values: vec![
                            SqlValue::Text(kind.to_string()),
                            SqlValue::Text(service.clone()),
                        ],
                    },
                )
            };

            let slot = to_slot(slot_ms);
            let by_slot = fold(
                conn,
                since,
                until,
                Filter {
                    keys: ["''", "''", slot.as_str()],
                    clause: "kind = 'endpoint' AND service = ?".to_string(),
                    values: vec![SqlValue::Text(service.clone())],
                },
            )?;
            let endpoints = by_kind("endpoint", ["target", "''", "0"])?;
            let databases = by_kind("database", ["target", "system", "0"])?;
            let externals = by_kind("external", ["target", "''", "0"])?;
            let callees = read_edges(
                conn,
                since,
                until,
                "service = ?",
                vec![SqlValue::Text(service.clone())],
            )?;
            let callers = read_edges(
                conn,
                since,
                until,
                "kind = 'call' AND target = ?",
                vec![SqlValue::Text(service.clone())],
            )?;

            let stats = to_stats(service.clone(), by_slot);
            let has_calls = !callers.is_empty() || !callees.is_empty();
            let Some(stats) = stats.or_else(|| {
                has_calls.then(|| ServiceStats {
                    service,
                    requests: 0,
                    errors: 0,
                    latency: Latency::default(),
                    last_seen_at: 0,
                    points: Vec::new(),
                })
            }) else {
                return Ok(None);
            };

            Ok(Some(ServiceDetail {
                stats,
                until,
                slot_ms,
                endpoints: to_operations(endpoints),
                databases: to_operations(databases),
                externals: to_operations(externals),
                callers,
                callees,
            }))
        })
        .await
}

#[cfg(test)]
mod tests {
    use daroyan_migration::duckdb::run_migrations;

    use super::*;

    const MINUTE_US: i64 = 60_000_000;
    const NOW_MS: i64 = 1_800_000_000_000;

    struct Span<'a> {
        id: &'a str,
        parent: Option<&'a str>,
        service: &'a str,
        name: &'a str,
        kind: &'a str,
        duration_ms: i64,
        status: &'a str,
        route: Option<&'a str>,
        attributes: &'a str,
        ingested_at: i64,
    }

    fn span<'a>(id: &'a str, service: &'a str, kind: &'a str) -> Span<'a> {
        Span {
            id,
            parent: None,
            service,
            name: id,
            kind,
            duration_ms: 10,
            status: "ok",
            route: None,
            attributes: "{}",
            ingested_at: NOW_MS - 10 * MINUTE_MS,
        }
    }

    fn insert(conn: &Connection, spans: &[Span]) {
        for span in spans {
            conn.execute(
                "INSERT INTO spans (trace_id, span_id, parent_span_id, service, name, kind, \
                   started_at, duration_us, status, http_method, http_route, attributes, \
                   received_at, ingested_at) \
                 VALUES ('t1', ?, ?, ?, ?, ?, ?, ?, ?, CASE WHEN ? IS NULL THEN NULL ELSE 'GET' END, ?, ?, ?, ?)",
                params![
                    span.id,
                    span.parent,
                    span.service,
                    span.name,
                    span.kind,
                    (NOW_MS - 20 * MINUTE_MS) * 1_000 + 5 * MINUTE_US,
                    span.duration_ms * 1_000,
                    span.status,
                    span.route,
                    span.route,
                    span.attributes,
                    span.ingested_at,
                    span.ingested_at,
                ],
            )
            .unwrap();
        }
    }

    fn open() -> Analytics {
        let conn = Connection::open_in_memory().unwrap();
        run_migrations(&conn).unwrap();
        Analytics::try_from(conn).unwrap()
    }

    fn names(operations: &[OperationStats]) -> Vec<&str> {
        operations.iter().map(|operation| operation.name.as_str()).collect()
    }

    fn checkout_trace() -> Vec<Span<'static>> {
        vec![
            Span {
                route: Some("/users/123/orders/9f8e7d6c5b4a39281706f5e4d3c2b1a0"),
                duration_ms: 120,
                ..span("s1", "api", "server")
            },
            Span {
                parent: Some("s1"),
                attributes: r#"{"server.address":"billing","server.port":8080}"#,
                duration_ms: 90,
                ..span("c1", "api", "client")
            },
            Span {
                parent: Some("c1"),
                status: "error",
                duration_ms: 80,
                ..span("s2", "billing", "server")
            },
            Span {
                parent: Some("s1"),
                attributes: r#"{"db.system":"postgresql","db.statement":"SELECT * FROM users WHERE id = 42 AND name = 'ann' AND role IN (1, 2, 3)"}"#,
                ..span("d1", "api", "client")
            },
            Span {
                parent: Some("s1"),
                attributes: r#"{"url.full":"https://api.stripe.com/v1/charges"}"#,
                ..span("e1", "api", "client")
            },
        ]
    }

    #[tokio::test]
    async fn rolls_up_endpoints_queries_calls_and_hosts() {
        let analytics = open();
        analytics
            .run(|conn| {
                insert(conn, &checkout_trace());
                roll_up_spans(conn, NOW_MS)
            })
            .unwrap();

        let (since, until) = (NOW_MS - 60 * MINUTE_MS, NOW_MS);
        let services =
            list_service_stats(&analytics, since, until, MINUTE_MS).await.unwrap();
        let summary: Vec<_> = services
            .iter()
            .map(|service| (service.service.as_str(), service.requests, service.errors))
            .collect();
        assert_eq!(summary, [("api", 1, 0), ("billing", 1, 1)]);

        let api = find_service(&analytics, "api".to_string(), since, until, MINUTE_MS)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(names(&api.endpoints), ["GET /users/{id}/orders/{id}"]);
        assert_eq!(
            names(&api.databases),
            ["SELECT * FROM users WHERE id = ? AND name = ? AND role IN (?)"]
        );
        assert_eq!(api.databases[0].system.as_deref(), Some("postgresql"));
        assert_eq!(names(&api.externals), ["api.stripe.com"]);

        let callees: Vec<_> = api
            .callees
            .iter()
            .map(|edge| (edge.callee.as_str(), edge.callee_kind, edge.errors))
            .collect();
        assert_eq!(
            callees,
            [
                ("api.stripe.com", NodeKind::External, 0),
                ("billing", NodeKind::Service, 1),
                ("postgresql", NodeKind::Database, 0),
            ]
        );
        assert_eq!(api.callees[1].latency.p50_us.map(f64::round), Some(87_404.0));

        let billing =
            find_service(&analytics, "billing".to_string(), since, until, MINUTE_MS)
                .await
                .unwrap()
                .unwrap();
        assert_eq!(billing.callers[0].caller, "api");
        assert!(billing.externals.is_empty());
    }

    #[tokio::test]
    async fn counts_each_span_once_across_runs_and_late_halves() {
        let analytics = open();
        let mut spans = checkout_trace();
        let late = spans.remove(2);
        analytics
            .run(|conn| {
                insert(conn, &spans);
                roll_up_spans(conn, NOW_MS - 5 * MINUTE_MS)?;
                roll_up_spans(conn, NOW_MS - 5 * MINUTE_MS)?;
                insert(conn, &[Span { ingested_at: NOW_MS - 3 * MINUTE_MS, ..late }]);
                roll_up_spans(conn, NOW_MS)
            })
            .unwrap();

        let (since, until) = (NOW_MS - 60 * MINUTE_MS, NOW_MS);
        let api = find_service(&analytics, "api".to_string(), since, until, MINUTE_MS)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(api.stats.requests, 1);
        assert_eq!(api.callees.iter().map(|edge| edge.requests).sum::<u64>(), 4);
        assert_eq!(names(&api.externals), ["billing:8080", "api.stripe.com"]);
        assert!(api.callees.iter().any(|edge| edge.callee == "billing"));
    }

    #[test]
    fn reads_quantiles_from_buckets() {
        let mut histogram = Histogram::default();
        for (bucket, requests) in [(10, 90), (20, 10)] {
            histogram.add(&BucketRow {
                key: (String::new(), String::new(), 0),
                bucket,
                requests,
                errors: 0,
                duration_us: 0,
                last_minute: 0,
            });
        }

        assert_eq!(histogram.quantile(0.5).map(f64::round), Some(2_783.0));
        assert!(histogram.quantile(0.99).unwrap() > to_bound_us(19));
        assert_eq!(Histogram::default().quantile(0.5), None);
        assert_eq!(to_slot_ms(0, 60 * MINUTE_MS, 120), MINUTE_MS);
        assert_eq!(to_slot_ms(0, 7 * 24 * 60 * MINUTE_MS, 168), 60 * MINUTE_MS);
    }
}
