use std::collections::HashMap;

use chrono::Utc;
use daroyan_protocol::host::Host;
use duckdb::params;

use crate::alerts::evaluate::{Level, format_rate, make_trace_reading, rate};
use crate::alerts::logins::{LOGIN_WINDOW_MS, LoginHit, find_login_hits};
use crate::alerts::rules::{
    Condition, ContainerRule, MAX_METRIC_GROUPS, Scope, Target, TraceRule,
    read_log_severity,
};
use crate::analytics::Analytics;
use crate::analytics::access::Since;
use crate::analytics::container_states::ContainerMeasure;
use crate::analytics::log_lines::{
    LogMatch, OTLP_SERVER_ID, OTLP_SERVER_NAME, count_logs_by_source, list_busy_windows,
};
use crate::analytics::metrics::query::{
    MetricQuery, Ranking, format_metric_value, measure_metric_windows,
};
use crate::analytics::metrics::{METRICS_TARGET_ID, METRICS_TARGET_NAME};
use crate::analytics::spans::{
    TRACES_TARGET_ID, TRACES_TARGET_NAME, measure_span_windows,
};
use crate::db::Database;
use crate::db::entities::servers::Model as Server;
use crate::error::Result;
use crate::servers::status::get_percent;

const MAX_SAMPLE_GAP_MS: i64 = 60_000;
const MAX_HITS: usize = 200;
const MAX_TRACE_WINDOWS: u32 = 50_000;

#[derive(Clone, Debug, PartialEq)]
pub struct BacktestHit {
    pub server_id: String,
    pub server_name: String,
    pub subject: String,
    pub value: String,
    pub at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Sample {
    at: i64,
    value: f64,
}

struct MetricRow {
    at: i64,
    cpu: f64,
    mem_used: u64,
    load1: f64,
    disk_used: u64,
    disk_total: u64,
}

pub async fn backtest_rule(
    database: &Database,
    analytics: &Analytics,
    condition: &Condition,
    scope: &Scope,
    for_secs: u32,
    days: i64,
) -> Result<Option<Vec<BacktestHit>>> {
    let since = Utc::now().timestamp_millis() - days * 86_400_000;

    if let Some(trace) = condition.trace_rule() {
        return Ok(Some(backtest_traces(analytics, condition, &trace, since).await?));
    }

    if let Condition::Metric { within_secs, .. } = condition
        && let Some(mut query) = condition.metric_query(Utc::now().timestamp_millis())
    {
        query.since = since;
        let window_ms = i64::from(*within_secs) * 1000;
        return Ok(Some(backtest_metric(analytics, condition, query, window_ms).await?));
    }

    if let Some(rule) = condition.login_rule() {
        let servers = database.list_servers().await?;
        let hits = find_login_hits(analytics, rule, Since::Logged(since)).await?;
        return Ok(Some(to_login_hits(hits, scope, &servers)));
    }

    if matches!(
        condition,
        Condition::PortClosed { .. } | Condition::ProcessDegraded { .. }
    ) || condition.target() != Target::Server
    {
        return Ok(None);
    }

    let for_ms = i64::from(for_secs) * 1000;
    let servers = database.list_servers().await?;
    if matches!(condition, Condition::Logs { .. }) {
        return Ok(Some(
            backtest_logs(analytics, condition, scope, &servers, since).await?,
        ));
    }

    if let (Some(rule), Some(above)) = (condition.container_rule(), condition.critical())
    {
        let hosts: HashMap<String, u64> = servers
            .iter()
            .filter(|server| server_in_scope(server, scope))
            .map(|server| (server.id.clone(), read_mem_total(server)))
            .collect();
        let runs =
            find_container_runs(analytics, rule, above, for_ms, hosts, since).await?;
        let names: HashMap<&str, &str> = servers
            .iter()
            .map(|server| (server.id.as_str(), server.name.as_str()))
            .collect();
        let mut hits: Vec<BacktestHit> = runs
            .into_iter()
            .map(|run| BacktestHit {
                server_name: names
                    .get(run.server_id.as_str())
                    .copied()
                    .unwrap_or_default()
                    .to_string(),
                server_id: run.server_id,
                subject: run.group,
                value: format_rate(run.peak),
                at: run.at,
            })
            .collect();
        hits.sort_by_key(|hit| std::cmp::Reverse(hit.at));
        hits.truncate(MAX_HITS);
        return Ok(Some(hits));
    }

    let mut hits = Vec::new();
    for server in &servers {
        if !server_in_scope(server, scope) {
            continue;
        }
        let mem_total = read_mem_total(server);
        let make_hit = |subject: &str, value: String, at: i64| BacktestHit {
            server_id: server.id.clone(),
            server_name: server.name.clone(),
            subject: subject.to_string(),
            value,
            at,
        };
        if let Condition::ProcessStopped { name } = condition {
            for (at, process) in read_process_exits(analytics, &server.id, since).await? {
                if name.as_ref().is_none_or(|name| name == &process) {
                    hits.push(make_hit(&process, "Stopped".to_string(), at));
                }
            }
            continue;
        }
        let rows = read_metric_rows(analytics, &server.id, since).await?;
        match condition {
            Condition::Offline => {
                for at in
                    find_gaps(&rows.iter().map(|row| row.at).collect::<Vec<_>>(), for_ms)
                {
                    hits.push(make_hit("Server", "Offline".to_string(), at));
                }
            }
            Condition::Cpu { above } => {
                let samples = to_samples(&rows, |row| row.cpu);
                for (at, peak) in find_runs(&samples, *above, for_ms) {
                    hits.push(make_hit("CPU", format!("{peak:.0}%"), at));
                }
            }
            Condition::Memory { above } => {
                let samples =
                    to_samples(&rows, |row| get_percent(row.mem_used, mem_total));
                for (at, peak) in find_runs(&samples, *above, for_ms) {
                    hits.push(make_hit("Memory", format!("{peak:.0}%"), at));
                }
            }
            Condition::Disk { above } => {
                let samples =
                    to_samples(&rows, |row| get_percent(row.disk_used, row.disk_total));
                for (at, peak) in find_runs(&samples, *above, for_ms) {
                    hits.push(make_hit("Disk", format!("{peak:.0}%"), at));
                }
            }
            Condition::Load { above } => {
                let samples = to_samples(&rows, |row| row.load1);
                for (at, peak) in find_runs(&samples, *above, for_ms) {
                    hits.push(make_hit("Load", format!("{peak:.2}"), at));
                }
            }
            _ => {}
        }
    }
    hits.sort_by_key(|hit| std::cmp::Reverse(hit.at));
    hits.truncate(MAX_HITS);
    Ok(Some(hits))
}

fn keep_opening_hits(hits: Vec<LoginHit>) -> Vec<LoginHit> {
    let mut latest: HashMap<(&str, &str), i64> = HashMap::new();
    let opens: Vec<bool> = hits
        .iter()
        .map(|hit| {
            let previous = latest.insert((&hit.server_id, &hit.ip), hit.at);
            previous.is_none_or(|at| hit.at - at >= LOGIN_WINDOW_MS)
        })
        .collect();

    hits.into_iter()
        .zip(opens)
        .filter_map(|(hit, opens)| opens.then_some(hit))
        .collect()
}

fn to_login_hits(
    hits: Vec<LoginHit>,
    scope: &Scope,
    servers: &[Server],
) -> Vec<BacktestHit> {
    let names: HashMap<&str, &str> = servers
        .iter()
        .filter(|server| {
            let labels: Vec<String> =
                serde_json::from_value(server.labels.clone()).unwrap_or_default();
            scope.includes(&server.id, &labels)
        })
        .map(|server| (server.id.as_str(), server.name.as_str()))
        .collect();

    let in_scope = hits
        .into_iter()
        .filter(|hit| names.contains_key(hit.server_id.as_str()))
        .collect();
    let mut found: Vec<BacktestHit> = keep_opening_hits(in_scope)
        .into_iter()
        .filter_map(|hit| {
            let name = names.get(hit.server_id.as_str())?;
            Some(BacktestHit {
                server_id: hit.server_id,
                server_name: name.to_string(),
                subject: hit.ip,
                value: hit.label,
                at: hit.at,
            })
        })
        .collect();

    found.sort_by_key(|hit| std::cmp::Reverse(hit.at));
    found.truncate(MAX_HITS);
    found
}

async fn backtest_logs(
    analytics: &Analytics,
    condition: &Condition,
    scope: &Scope,
    servers: &[Server],
    since: i64,
) -> Result<Vec<BacktestHit>> {
    let Condition::Logs { level, count, within_secs, service, text, .. } = condition
    else {
        return Ok(Vec::new());
    };

    let matcher = LogMatch {
        min_severity: read_log_severity(level).unwrap_or(17),
        service: service.clone(),
        text: text.clone(),
    };
    let window_ms = i64::from(*within_secs) * 1000;
    let counts = count_logs_by_source(analytics, matcher.clone(), since).await?;

    let mut targets: Vec<(String, String, Target)> = servers
        .iter()
        .filter(|server| {
            let labels: Vec<String> =
                serde_json::from_value(server.labels.clone()).unwrap_or_default();
            scope.includes(&server.id, &labels)
        })
        .map(|server| (server.id.clone(), server.name.clone(), Target::Server))
        .collect();
    if *scope == Scope::All {
        targets.push((
            OTLP_SERVER_ID.to_string(),
            OTLP_SERVER_NAME.to_string(),
            Target::Telemetry,
        ));
    }

    let mut hits = Vec::new();
    for (server_id, server_name, target) in targets {
        let sources = counts.get(&server_id).map(Vec::as_slice).unwrap_or_default();
        let groups: Vec<(String, LogMatch)> = if condition.groups_by_source(target) {
            sources
                .iter()
                .map(|(source, _)| {
                    let matcher =
                        LogMatch { service: Some(source.clone()), ..matcher.clone() };
                    (source.clone(), matcher)
                })
                .collect()
        } else if sources.is_empty() {
            Vec::new()
        } else {
            let subject = service.clone().unwrap_or_else(|| "Logs".to_string());
            vec![(subject, matcher.clone())]
        };

        for (subject, matcher) in groups {
            for (at, found) in list_busy_windows(
                analytics,
                server_id.clone(),
                matcher,
                since,
                window_ms,
                u64::from(*count),
            )
            .await?
            {
                hits.push(BacktestHit {
                    server_id: server_id.clone(),
                    server_name: server_name.clone(),
                    subject: subject.clone(),
                    value: format!("{found} {level} lines"),
                    at,
                });
            }
        }
    }

    hits.sort_by_key(|hit| std::cmp::Reverse(hit.at));
    hits.truncate(MAX_HITS);
    Ok(hits)
}

async fn backtest_traces(
    analytics: &Analytics,
    condition: &Condition,
    trace: &TraceRule<'_>,
    since: i64,
) -> Result<Vec<BacktestHit>> {
    let window_us = trace.window_us();
    let windows = measure_span_windows(
        analytics,
        trace.to_span_match(),
        since * 1000,
        window_us,
        trace.min_requests,
        MAX_TRACE_WINDOWS,
    )
    .await?;

    let mut last_breach: HashMap<String, i64> = HashMap::new();
    let mut hits = Vec::new();

    for (bucket, stat) in windows {
        let Some(reading) = make_trace_reading(trace.measure, &stat) else {
            continue;
        };
        if rate(condition, None, reading.value) == Level::Ok {
            continue;
        }

        let previous = last_breach.insert(reading.subject.clone(), bucket);
        if previous == Some(bucket - 1) {
            continue;
        }

        hits.push(BacktestHit {
            server_id: TRACES_TARGET_ID.to_string(),
            server_name: TRACES_TARGET_NAME.to_string(),
            subject: reading.subject,
            value: reading.label,
            at: bucket * window_us / 1000,
        });
    }

    hits.sort_by_key(|hit| std::cmp::Reverse(hit.at));
    hits.truncate(MAX_HITS);
    Ok(hits)
}

async fn backtest_metric(
    analytics: &Analytics,
    condition: &Condition,
    query: MetricQuery,
    window_ms: i64,
) -> Result<Vec<BacktestHit>> {
    let name = query.name.clone();
    let ranking = Ranking {
        max_groups: MAX_METRIC_GROUPS,
        is_lowest_first: condition.is_below(),
    };
    let Some(measured) =
        measure_metric_windows(analytics, query, window_ms, ranking).await?
    else {
        return Ok(Vec::new());
    };

    let mut last_breach: HashMap<Option<String>, i64> = HashMap::new();
    let mut hits = Vec::new();

    for window in measured.windows {
        if rate(condition, None, window.value) == Level::Ok {
            continue;
        }

        let previous = last_breach.insert(window.group.clone(), window.at);
        if previous == Some(window.at - window_ms) {
            continue;
        }

        hits.push(BacktestHit {
            server_id: METRICS_TARGET_ID.to_string(),
            server_name: METRICS_TARGET_NAME.to_string(),
            subject: window.group.unwrap_or_else(|| name.clone()),
            value: format_metric_value(
                window.value,
                &measured.unit,
                measured.aggregation,
            ),
            at: window.at,
        });
    }

    hits.sort_by_key(|hit| std::cmp::Reverse(hit.at));
    hits.truncate(MAX_HITS);
    Ok(hits)
}

fn server_in_scope(server: &Server, scope: &Scope) -> bool {
    let labels: Vec<String> =
        serde_json::from_value(server.labels.clone()).unwrap_or_default();

    scope.includes(&server.id, &labels)
}

fn read_mem_total(server: &Server) -> u64 {
    serde_json::from_value::<Host>(server.host.clone())
        .map(|host| host.mem_total)
        .unwrap_or_default()
}

async fn read_metric_rows(
    analytics: &Analytics,
    server_id: &str,
    since: i64,
) -> Result<Vec<MetricRow>> {
    let server_id = server_id.to_string();
    analytics
        .read(move |conn| {
            let mut statement = conn.prepare(
                "SELECT taken_at, cpu, mem_used, load1, disk_used, disk_total FROM server_states \
                 WHERE server_id = ? AND taken_at >= ? ORDER BY taken_at",
            )?;
            statement
                .query_map(params![server_id, since], |row| {
                    Ok(MetricRow {
                        at: row.get(0)?,
                        cpu: f64::from(row.get::<_, f32>(1)?),
                        mem_used: row.get(2)?,
                        load1: row.get(3)?,
                        disk_used: row.get(4)?,
                        disk_total: row.get(5)?,
                    })
                })?
                .collect()
        })
        .await
}

async fn read_process_exits(
    analytics: &Analytics,
    server_id: &str,
    since: i64,
) -> Result<Vec<(i64, String)>> {
    let server_id = server_id.to_string();
    analytics
        .read(move |conn| {
            let mut statement = conn.prepare(
                "SELECT occurred_at, data->>'name' FROM server_events \
                 WHERE server_id = ? AND kind = 'process_exited' AND occurred_at >= ? ORDER BY occurred_at",
            )?;
            statement
                .query_map(params![server_id, since], |row| {
                    Ok((row.get(0)?, row.get::<_, Option<String>>(1)?.unwrap_or_default()))
                })?
                .collect()
        })
        .await
}

fn to_samples(rows: &[MetricRow], read: impl Fn(&MetricRow) -> f64) -> Vec<Sample> {
    rows.iter()
        .map(|row| Sample { at: row.at, value: read(row) })
        .collect()
}

struct RunFinder {
    above: f64,
    for_ms: i64,
    current: Option<(Sample, Sample, f64)>,
    runs: Vec<(i64, f64)>,
}

impl RunFinder {
    fn new(above: f64, for_ms: i64) -> Self {
        Self { above, for_ms, current: None, runs: Vec::new() }
    }

    fn push(&mut self, sample: Sample) {
        let is_breach = sample.value > self.above;
        self.current = match self.current.take() {
            Some((first, last, peak))
                if is_breach && sample.at - last.at <= MAX_SAMPLE_GAP_MS =>
            {
                Some((first, sample, peak.max(sample.value)))
            }
            previous => {
                self.close(previous);
                is_breach.then_some((sample, sample, sample.value))
            }
        };
    }

    fn close(&mut self, run: Option<(Sample, Sample, f64)>) {
        if let Some((first, last, peak)) = run
            && last.at - first.at >= self.for_ms
        {
            self.runs.push((first.at, peak));
        }
    }

    fn finish(mut self) -> Vec<(i64, f64)> {
        let current = self.current.take();
        self.close(current);
        self.runs
    }
}

fn find_runs(samples: &[Sample], above: f64, for_ms: i64) -> Vec<(i64, f64)> {
    let mut finder = RunFinder::new(above, for_ms);
    for sample in samples {
        finder.push(*sample);
    }

    finder.finish()
}

struct ContainerRun {
    server_id: String,
    group: String,
    at: i64,
    peak: f64,
}

async fn find_container_runs(
    analytics: &Analytics,
    rule: ContainerRule<'_>,
    above: f64,
    for_ms: i64,
    hosts: HashMap<String, u64>,
    since: i64,
) -> Result<Vec<ContainerRun>> {
    let measure = rule.measure;
    let name = rule.name.map(str::to_string);

    analytics
        .read(move |conn| {
            let mut statement = conn.prepare(
                "SELECT server_id, container_group, taken_at, cpu, mem_used, \
                 mem_used * 100.0 / nullif(mem_limit, 0) FROM container_states \
                 WHERE taken_at >= ? AND (?::VARCHAR IS NULL OR container_group = ?) \
                 ORDER BY 1, 2, 3",
            )?;
            let mut rows = statement.query(params![since, name, name])?;

            let mut runs = Vec::new();
            let mut current: Option<(String, String, RunFinder)> = None;
            let mut finish = |current: Option<(String, String, RunFinder)>| {
                if let Some((server_id, group, finder)) = current {
                    runs.extend(finder.finish().into_iter().map(|(at, peak)| {
                        ContainerRun {
                            server_id: server_id.clone(),
                            group: group.clone(),
                            at,
                            peak,
                        }
                    }));
                }
            };

            while let Some(row) = rows.next()? {
                let server_id: String = row.get(0)?;
                let Some(&host_total) = hosts.get(&server_id) else {
                    continue;
                };
                let group: String = row.get(1)?;
                let value = match measure {
                    ContainerMeasure::Cpu => row.get(3)?,
                    ContainerMeasure::Memory => row.get::<_, u64>(4)? as f64,
                };
                let Some(value) = measure.percent(value, row.get(5)?, host_total) else {
                    continue;
                };

                let is_same = current
                    .as_ref()
                    .is_some_and(|(id, name, _)| *id == server_id && *name == group);
                if !is_same {
                    finish(current.take());
                    current = Some((server_id, group, RunFinder::new(above, for_ms)));
                }
                if let Some((_, _, finder)) = current.as_mut() {
                    finder.push(Sample { at: row.get(2)?, value });
                }
            }
            finish(current);

            Ok(runs)
        })
        .await
}

fn find_gaps(times: &[i64], for_ms: i64) -> Vec<i64> {
    times
        .windows(2)
        .filter(|pair| pair[1] - pair[0] > MAX_SAMPLE_GAP_MS + for_ms)
        .map(|pair| pair[0])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_one_hit_while_logins_keep_the_alert_open() {
        let hit = |minute: i64| LoginHit {
            server_id: "srv_1".to_string(),
            ip: "203.0.113.7".to_string(),
            at: minute * 60_000,
            label: String::new(),
        };
        let hits = vec![hit(0), hit(10), hit(20), hit(30), hit(50)];

        let opened: Vec<i64> =
            keep_opening_hits(hits).iter().map(|hit| hit.at / 60_000).collect();
        assert_eq!(opened, [0, 50]);
    }

    fn make_samples(values: &[(i64, f64)]) -> Vec<Sample> {
        values
            .iter()
            .map(|&(secs, value)| Sample { at: secs * 1000, value })
            .collect()
    }

    #[test]
    fn counts_breaches_that_last_the_window() {
        let samples = make_samples(&[
            (0, 50.0),
            (10, 95.0),
            (20, 97.0),
            (30, 96.0),
            (40, 40.0),
            (50, 99.0),
            (60, 30.0),
        ]);
        assert_eq!(find_runs(&samples, 90.0, 20_000), [(10_000, 97.0)]);
        assert_eq!(find_runs(&samples, 90.0, 0), [(10_000, 97.0), (50_000, 99.0)]);
        assert!(find_runs(&samples, 90.0, 60_000).is_empty());
    }

    #[test]
    fn a_gap_in_the_samples_splits_a_run() {
        let samples = make_samples(&[(0, 95.0), (10, 95.0), (200, 95.0), (210, 95.0)]);
        assert_eq!(find_runs(&samples, 90.0, 10_000), [(0, 95.0), (200_000, 95.0)]);
    }

    #[test]
    fn finds_offline_gaps() {
        assert_eq!(find_gaps(&[0, 10_000, 200_000, 210_000], 60_000), [10_000]);
        assert!(find_gaps(&[0, 10_000, 100_000], 60_000).is_empty());
    }
}
