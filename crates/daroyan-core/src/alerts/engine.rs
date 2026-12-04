use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use daroyan_protocol::host::Host;
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use crate::agents::Agents;
use crate::alerts::deploys::{DEPLOY_WINDOW_SECS, DeployNote, DeployWatch};
use crate::alerts::evaluate::{
    Level, NO_DATA, Reading, ServerSnapshot, find_container_readings,
    find_metric_readings, find_readings, find_trace_readings, format_percent, is_past,
    make_log_reading, make_reading, rate,
};
use crate::alerts::facts::{AlertFacts, CheckCount, FactSources};
use crate::alerts::integrations::IntegrationConfig;
use crate::alerts::logins::{LOGIN_WINDOW_MS, LoginHit, find_login_hits};
use crate::alerts::message::{AlertMessage, Moment};
use crate::alerts::notify::{
    ChatMessage, Details, Notice, Thread, Tone, add_resolved_reaction, send_notice,
    update_parent,
};
use crate::alerts::rules::{
    Condition, MAX_METRIC_GROUPS, NoData, RuleOptions, Scope, Target, TraceRule,
    describe_rule, format_clock, format_duration, format_ms, read_log_severity,
    read_time_zone,
};
use crate::analytics::Analytics;
use crate::analytics::access::Since;
use crate::analytics::container_states::{
    ContainerMeasure, ContainerValue, aggregate_container_values, group_containers,
};
use crate::analytics::log_lines::{
    LogMatch, OTLP_SERVER_ID, OTLP_SERVER_NAME, count_logs_by_source,
};
use crate::analytics::metrics::query::{MetricQuery, Ranking, measure_metric};
use crate::analytics::metrics::{METRICS_TARGET_ID, METRICS_TARGET_NAME};
use crate::analytics::server_states::aggregate_server_metric;
use crate::analytics::spans::{
    SpanOrder, TRACES_TARGET_ID, TRACES_TARGET_NAME, measure_spans,
};
use crate::analytics::uptime_results::{aggregate_check_metric, list_cert_expiries};
use crate::db::Database;
use crate::db::entities::alert_mutes::Model as AlertMute;
use crate::db::entities::alert_rules::Model as AlertRule;
use crate::db::entities::alerts::Model as Alert;
use crate::db::entities::crons::Model as CronModel;
use crate::db::entities::integrations::Model as Integration;
use crate::db::entities::servers::Model as Server;
use crate::db::entities::uptime_checks::Model as UptimeCheck;
use crate::db::ids::{AlertId, AlertMuteId, AlertRuleId, IntegrationId};
use crate::db::queries::alert_deliveries::NewAlertDelivery;
use crate::db::queries::alerts::NewAlert;
use crate::error::Result;
use crate::id::{Prefix, new_id};
use crate::incidents::{RuleFire, declare_from_rule, list_maintained_targets};
use crate::servers::report::LastReport;

const TICK: Duration = Duration::from_secs(15);
const DAY_MS: f64 = 86_400_000.0;
const LIMIT_WINDOW_SECS: i64 = 3600;
const MAX_TRACE_GROUPS: u32 = 200;

type AlertKey = (String, String, String);

pub struct ParsedRule {
    pub condition: Condition,
    pub scope: Scope,
    pub integration_ids: Vec<String>,
    pub options: RuleOptions,
}

pub fn parse_rule(rule: &AlertRule) -> Option<ParsedRule> {
    Some(ParsedRule {
        condition: serde_json::from_value(rule.condition.clone()).ok()?,
        scope: serde_json::from_value(rule.scope.clone()).ok()?,
        integration_ids: serde_json::from_value(rule.integration_ids.clone()).ok()?,
        options: serde_json::from_value(rule.options.clone()).unwrap_or_else(|error| {
            tracing::warn!(rule_id = %rule.id, %error, "unreadable alert rule options, using defaults");
            RuleOptions::default()
        }),
    })
}

impl ParsedRule {
    fn recipients(&self, level: Level) -> &[String] {
        if level == Level::Warning {
            &self.options.warning_integration_ids
        } else {
            &self.integration_ids
        }
    }
}

struct ServerFacts<'a> {
    server: &'a Server,
    labels: Vec<String>,
    mem_total: u64,
    report: Option<LastReport>,
}

struct TargetReadings {
    id: String,
    name: String,
    target: Target,
    readings: Option<Vec<Reading>>,
    cut: Vec<String>,
}

pub struct AlertEngine {
    database: Database,
    agents: Agents,
    analytics: Analytics,
    app_url: Option<String>,
    pending: HashMap<AlertKey, DateTime<Utc>>,
    clearing: HashMap<AlertKey, DateTime<Utc>>,
    mutes: Vec<AlertMute>,
    sent: HashMap<String, Vec<DateTime<Utc>>>,
    limited: HashMap<String, DateTime<Utc>>,
    maintained: HashSet<String>,
    labels: HashMap<String, Vec<String>>,
    servers: HashMap<String, Server>,
    checks: HashMap<String, UptimeCheck>,
    down: HashSet<String>,
    deploys: DeployWatch,
    read_errors: ReadErrors,
}

#[derive(Default)]
struct ReadErrors(HashMap<String, String>);

impl ReadErrors {
    fn is_new(&mut self, rule_id: &str, error: &str) -> bool {
        if self.0.get(rule_id).is_some_and(|known| known == error) {
            return false;
        }

        self.0.insert(rule_id.to_string(), error.to_string());
        true
    }

    fn clear(&mut self, rule_id: &str) {
        self.0.remove(rule_id);
    }

    fn keep(&mut self, rule_ids: &HashSet<String>) {
        self.0.retain(|rule_id, _| rule_ids.contains(rule_id));
    }
}

enum Slot {
    Send,
    Drop,
    Summary(DateTime<Utc>),
}

pub fn spawn_alert_engine(
    database: Database,
    agents: Agents,
    analytics: Analytics,
    app_url: Option<String>,
) -> JoinHandle<()> {
    let mut engine = AlertEngine::new(database, agents, analytics, app_url);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(TICK);
        loop {
            tick.tick().await;
            if let Err(error) = engine.check_alerts(Utc::now()).await {
                tracing::error!(error = ?error, "check alerts");
            }
        }
    })
}

fn to_alert_key(alert: &Alert) -> AlertKey {
    (alert.rule_id.clone(), get_target_id(alert), alert.subject.clone())
}

fn get_target_id(alert: &Alert) -> String {
    alert
        .server_id
        .clone()
        .or_else(|| alert.check_id.clone())
        .or_else(|| alert.cron_id.clone())
        .unwrap_or_default()
}

fn get_target(alert: &Alert) -> Target {
    match (&alert.check_id, &alert.cron_id, alert.server_id.as_deref()) {
        (Some(_), _, _) => Target::Check,
        (_, Some(_), _) => Target::Cron,
        (_, _, Some(OTLP_SERVER_ID)) => Target::Telemetry,
        (_, _, Some(TRACES_TARGET_ID)) => Target::Traces,
        (_, _, Some(METRICS_TARGET_ID)) => Target::Metrics,
        _ => Target::Server,
    }
}

fn to_log_match(condition: &Condition, now: DateTime<Utc>) -> Option<(LogMatch, i64)> {
    let Condition::Logs { level, within_secs, service, text, .. } = condition else {
        return None;
    };

    let matcher = LogMatch {
        min_severity: read_log_severity(level).unwrap_or(17),
        service: service.clone(),
        text: text.clone(),
    };
    let since = now.timestamp_millis() - i64::from(*within_secs) * 1000;

    Some((matcher, since))
}

impl AlertEngine {
    pub fn new(
        database: Database,
        agents: Agents,
        analytics: Analytics,
        app_url: Option<String>,
    ) -> Self {
        Self {
            database,
            agents,
            analytics,
            app_url,
            pending: HashMap::new(),
            clearing: HashMap::new(),
            mutes: Vec::new(),
            sent: HashMap::new(),
            limited: HashMap::new(),
            maintained: HashSet::new(),
            labels: HashMap::new(),
            servers: HashMap::new(),
            checks: HashMap::new(),
            down: HashSet::new(),
            deploys: DeployWatch::default(),
            read_errors: ReadErrors::default(),
        }
    }

    fn find_silent(
        &self,
        rule_id: &str,
        target: &TargetReadings,
        firing: &HashMap<AlertKey, &Alert>,
    ) -> Vec<String> {
        let reported: HashSet<&str> = target
            .readings
            .iter()
            .flatten()
            .map(|reading| reading.subject.as_str())
            .chain(target.cut.iter().map(String::as_str))
            .chain([NO_DATA])
            .collect();

        let open: BTreeSet<&str> = self
            .pending
            .keys()
            .chain(firing.keys())
            .filter(|(rule, target_id, _)| rule == rule_id && *target_id == target.id)
            .map(|(_, _, subject)| subject.as_str())
            .filter(|subject| !reported.contains(subject))
            .collect();

        open.into_iter().map(str::to_string).collect()
    }

    async fn count_logs(
        &self,
        condition: &Condition,
        now: DateTime<Utc>,
    ) -> Result<HashMap<String, Vec<(String, u64)>>> {
        let Some((matcher, since)) = to_log_match(condition, now) else {
            return Ok(HashMap::new());
        };
        count_logs_by_source(&self.analytics, matcher, since).await
    }

    // OpenTelemetry lines that match no server alert once per service, like a
    // log monitor grouped by service.
    fn read_telemetry_target(
        parsed: &ParsedRule,
        log_counts: &HashMap<String, Vec<(String, u64)>>,
    ) -> Option<TargetReadings> {
        let Condition::Logs { level, within_secs, .. } = &parsed.condition else {
            return None;
        };
        if parsed.scope != Scope::All {
            return None;
        }

        let readings = log_counts
            .get(OTLP_SERVER_ID)
            .into_iter()
            .flatten()
            .map(|(service, found)| {
                make_log_reading(service, *found, level, *within_secs)
            })
            .collect();

        Some(TargetReadings {
            id: OTLP_SERVER_ID.to_string(),
            name: OTLP_SERVER_NAME.to_string(),
            target: Target::Telemetry,
            readings: Some(readings),
            cut: Vec::new(),
        })
    }

    async fn read_trace_target(
        &self,
        trace: &TraceRule<'_>,
        now: DateTime<Utc>,
    ) -> Result<TargetReadings> {
        let since_us = now.timestamp_micros() - trace.window_us();
        let stats = measure_spans(
            &self.analytics,
            trace.to_span_match(),
            since_us,
            SpanOrder::Requests,
            MAX_TRACE_GROUPS,
        )
        .await?;

        Ok(TargetReadings {
            id: TRACES_TARGET_ID.to_string(),
            name: TRACES_TARGET_NAME.to_string(),
            target: Target::Traces,
            readings: find_trace_readings(trace, &stats),
            cut: Vec::new(),
        })
    }

    async fn read_metric_target(
        &self,
        query: MetricQuery,
        is_below: bool,
    ) -> Result<TargetReadings> {
        let name = query.name.clone();
        let ranking = Ranking {
            max_groups: MAX_METRIC_GROUPS,
            is_lowest_first: is_below,
        };
        let measure = measure_metric(&self.analytics, query, ranking).await?;
        let readings = measure
            .as_ref()
            .and_then(|measure| find_metric_readings(&name, measure));
        let cut = measure
            .map(|measure| {
                measure
                    .cut_groups
                    .into_iter()
                    .map(|group| group.unwrap_or_else(|| name.clone()))
                    .collect()
            })
            .unwrap_or_default();

        Ok(TargetReadings {
            id: METRICS_TARGET_ID.to_string(),
            name: METRICS_TARGET_NAME.to_string(),
            target: Target::Metrics,
            readings,
            cut,
        })
    }

    async fn aggregate_servers(
        &self,
        parsed: &ParsedRule,
        now: DateTime<Utc>,
    ) -> Result<Option<HashMap<String, f64>>> {
        let window = parsed.options.window_secs;
        let column = match parsed.condition {
            Condition::Cpu { .. } => "cpu",
            Condition::Memory { .. } => "mem_used",
            Condition::Load { .. } => "load1",
            Condition::Disk { .. } => "disk_used * 100.0 / nullif(disk_total, 0)",
            _ => return Ok(None),
        };
        if window == 0 {
            return Ok(None);
        }
        let since = now.timestamp_millis() - i64::from(window) * 1000;
        let expression = parsed.options.aggregation.to_sql(column);
        Ok(Some(aggregate_server_metric(&self.analytics, expression, since).await?))
    }

    async fn aggregate_containers(
        &self,
        parsed: &ParsedRule,
        now: DateTime<Utc>,
    ) -> Result<Option<HashMap<String, Vec<ContainerValue>>>> {
        let Some(rule) = parsed.condition.container_rule() else {
            return Ok(None);
        };
        let window = parsed.options.window_secs;
        if window == 0 {
            return Ok(None);
        }

        let since = now.timestamp_millis() - i64::from(window) * 1000;
        let aggregation = parsed.options.aggregation;
        let (value_sql, percent_sql) = match rule.measure {
            ContainerMeasure::Cpu => (aggregation.to_sql("cpu"), "NULL".to_string()),
            ContainerMeasure::Memory => (
                aggregation.to_sql("mem_used"),
                aggregation.to_sql("mem_used * 100.0 / nullif(mem_limit, 0)"),
            ),
        };

        Ok(Some(
            aggregate_container_values(&self.analytics, value_sql, percent_sql, since)
                .await?,
        ))
    }

    async fn read_check_values(
        &self,
        parsed: &ParsedRule,
        now: DateTime<Utc>,
    ) -> Result<HashMap<String, f64>> {
        let column = match parsed.condition {
            Condition::ResponseTime { .. } => "response_ms",
            Condition::FirstByte { .. } => "ttfb_ms",
            Condition::CertDays { .. } => {
                let now_ms = now.timestamp_millis() as f64;
                return Ok(list_cert_expiries(&self.analytics)
                    .await?
                    .into_iter()
                    .map(|(id, at)| (id, ((at as f64 - now_ms) / DAY_MS).floor()))
                    .collect());
            }
            _ => return Ok(HashMap::new()),
        };
        let window = parsed.options.window_secs;
        let since =
            (window > 0).then(|| now.timestamp_millis() - i64::from(window) * 1000);
        let expression = parsed.options.aggregation.to_sql(column);
        aggregate_check_metric(&self.analytics, expression, column, since).await
    }

    async fn read_targets(
        &self,
        parsed: &ParsedRule,
        facts: &[ServerFacts<'_>],
        checks: &[UptimeCheck],
        crons: &[CronModel],
        down: &HashMap<String, String>,
        cron_failures: &HashMap<(String, String), String>,
        now: DateTime<Utc>,
    ) -> Result<Vec<TargetReadings>> {
        if let Some(trace) = parsed.condition.trace_rule() {
            return Ok(vec![self.read_trace_target(&trace, now).await?]);
        }

        if let Some(query) = parsed.condition.metric_query(now.timestamp_millis()) {
            let is_below = parsed.condition.is_below();
            return Ok(vec![self.read_metric_target(query, is_below).await?]);
        }

        if let Some(rule) = parsed.condition.login_rule() {
            let since = Since::Ingested(now.timestamp_millis() - LOGIN_WINDOW_MS);
            let hits = find_login_hits(&self.analytics, rule, since).await?;
            return Ok(read_login_targets(parsed, facts, hits));
        }

        if parsed.condition.target() == Target::Cron {
            let (kind, label) = match parsed.condition {
                Condition::CronMissed => ("missed", "Missed"),
                _ => ("failed", "Failed"),
            };
            return Ok(crons
                .iter()
                .filter(|cron| !cron.paused && parsed.scope.includes_cron(&cron.id))
                .map(|cron| TargetReadings {
                    id: cron.id.clone(),
                    name: cron.name.clone(),
                    target: Target::Cron,
                    readings: Some(
                        cron_failures
                            .get(&(cron.id.clone(), kind.to_string()))
                            .map(|cause| {
                                make_reading("Status", 1.0, format!("{label}: {cause}"))
                            })
                            .into_iter()
                            .collect(),
                    ),
                    cut: Vec::new(),
                })
                .collect());
        }
        if parsed.condition.target() == Target::Check {
            let values = self.read_check_values(parsed, now).await?;
            return Ok(checks
                .iter()
                .filter(|check| !check.paused && parsed.scope.includes_check(&check.id))
                .map(|check| {
                    let readings = match &parsed.condition {
                        Condition::UptimeDown => Some(
                            down.get(&check.id)
                                .map(|cause| {
                                    make_reading("Status", 1.0, format!("Down: {cause}"))
                                })
                                .into_iter()
                                .collect(),
                        ),
                        Condition::CertDays { .. } => values.get(&check.id).map(|days| {
                            vec![make_reading(
                                "Certificate",
                                *days,
                                format!("{days:.0} days left"),
                            )]
                        }),
                        Condition::DomainDays { .. } => {
                            check.domain_expires_at.map(|at| {
                                let days =
                                    ((at - now).num_seconds() as f64 / 86_400.0).floor();
                                vec![make_reading(
                                    "Domain",
                                    days,
                                    format!("{days:.0} days left"),
                                )]
                            })
                        }
                        Condition::FirstByte { .. } => values.get(&check.id).map(|ms| {
                            vec![make_reading("First byte", *ms, format_ms(*ms))]
                        }),
                        _ => values.get(&check.id).map(|ms| {
                            vec![make_reading("Response time", *ms, format_ms(*ms))]
                        }),
                    };
                    TargetReadings {
                        id: check.id.clone(),
                        name: check.name.clone(),
                        target: Target::Check,
                        readings,
                        cut: Vec::new(),
                    }
                })
                .collect());
        }
        let log_counts = self.count_logs(&parsed.condition, now).await?;
        let aggregates = self.aggregate_servers(parsed, now).await?;
        let container_values = self.aggregate_containers(parsed, now).await?;
        let mut targets: Vec<TargetReadings> = facts
            .iter()
            .filter(|server| parsed.scope.includes(&server.server.id, &server.labels))
            .map(|server| {
                let is_connected = self.agents.is_connected(&server.server.id);
                let snapshot = ServerSnapshot {
                    is_connected,
                    mem_total: server.mem_total,
                    report: server.report.as_ref(),
                    log_counts: log_counts
                        .get(&server.server.id)
                        .map(Vec::as_slice)
                        .unwrap_or_default(),
                };
                let container_rule = parsed.condition.container_rule();
                let readings = match (&aggregates, &container_values) {
                    (_, Some(values)) if is_connected => container_rule.map(|rule| {
                        let groups = server
                            .report
                            .as_ref()
                            .map(|report| group_containers(&report.containers))
                            .unwrap_or_default();
                        let windowed = values
                            .get(&server.server.id)
                            .map(Vec::as_slice)
                            .unwrap_or_default();

                        find_container_readings(
                            &rule,
                            &groups,
                            server.mem_total,
                            Some(windowed),
                        )
                    }),
                    (_, Some(_)) => None,
                    (Some(values), None) if is_connected => {
                        values.get(&server.server.id).map(|value| {
                            let (subject, value) = match parsed.condition {
                                Condition::Memory { .. } => (
                                    "Memory",
                                    if server.mem_total > 0 {
                                        value * 100.0 / server.mem_total as f64
                                    } else {
                                        0.0
                                    },
                                ),
                                Condition::Disk { .. } => ("Disk", *value),
                                Condition::Load { .. } => ("Load", *value),
                                _ => ("CPU", *value),
                            };
                            let label = if subject == "Load" {
                                format!("{value:.2}")
                            } else {
                                format_percent(value)
                            };
                            vec![make_reading(subject, value, label)]
                        })
                    }
                    (Some(_), None) => None,
                    (None, None) => find_readings(&parsed.condition, &snapshot),
                };
                TargetReadings {
                    id: server.server.id.clone(),
                    name: server.server.name.clone(),
                    target: Target::Server,
                    readings,
                    cut: Vec::new(),
                }
            })
            .collect();

        targets.extend(Self::read_telemetry_target(parsed, &log_counts));

        Ok(targets)
    }

    pub async fn check_alerts(&mut self, now: DateTime<Utc>) -> Result<()> {
        let rules = self.database.list_alert_rules().await?;
        let servers = self.database.list_servers().await?;
        let checks = self.database.list_uptime_checks().await?;
        let crons = self.database.list_crons().await?;
        let cron_failures: HashMap<(String, String), String> = self
            .database
            .list_open_cron_failures()
            .await?
            .into_iter()
            .map(|failure| ((failure.cron_id, failure.kind), failure.cause))
            .collect();
        let firing = self.database.list_firing_alerts().await?;
        let integrations = self.database.list_integrations().await?;
        let down: HashMap<String, String> = self
            .database
            .list_open_uptime_outages()
            .await?
            .into_iter()
            .filter(|outage| outage.kind == "down")
            .map(|outage| (outage.check_id, outage.cause))
            .collect();
        self.maintained =
            list_maintained_targets(&self.database.list_open_incidents().await?)
                .into_iter()
                .collect();
        let facts: Vec<ServerFacts> = servers.iter().map(read_server_facts).collect();
        self.labels = facts
            .iter()
            .map(|server| (server.server.id.clone(), server.labels.clone()))
            .collect();
        self.servers = servers
            .iter()
            .map(|server| (server.id.clone(), server.clone()))
            .collect();
        self.checks =
            checks.iter().map(|check| (check.id.clone(), check.clone())).collect();
        self.down = down.keys().cloned().collect();

        for server in &facts {
            if let Some(report) = &server.report {
                self.deploys.observe(&server.server.id, &report.processes, now);
            }
        }

        let target_names: HashMap<String, String> = servers
            .iter()
            .map(|server| (server.id.clone(), server.name.clone()))
            .chain(checks.iter().map(|check| (check.id.clone(), check.name.clone())))
            .chain(crons.iter().map(|cron| (cron.id.clone(), cron.name.clone())))
            .chain([
                (OTLP_SERVER_ID.to_string(), OTLP_SERVER_NAME.to_string()),
                (TRACES_TARGET_ID.to_string(), TRACES_TARGET_NAME.to_string()),
                (METRICS_TARGET_ID.to_string(), METRICS_TARGET_NAME.to_string()),
            ])
            .collect();
        self.end_mutes(&rules, &firing, &target_names, &integrations, now)
            .await?;
        let mut firing_by_key: HashMap<AlertKey, &Alert> =
            firing.iter().map(|alert| (to_alert_key(alert), alert)).collect();

        let mut in_scope = HashSet::new();
        let mut evaluated = HashSet::new();
        let mut unread = HashSet::new();
        let mut kept = HashSet::new();
        let mut breaching = HashSet::new();
        let mut values: HashMap<AlertKey, f64> = HashMap::new();
        let mut names: HashMap<String, String> = HashMap::new();
        for rule in rules.iter().filter(|rule| rule.enabled) {
            let Some(parsed) = parse_rule(rule) else {
                tracing::warn!(rule_id = %rule.id, "skipped an unreadable alert rule");
                continue;
            };
            let for_secs = rule.for_secs;
            let targets = match self
                .read_targets(
                    &parsed,
                    &facts,
                    &checks,
                    &crons,
                    &down,
                    &cron_failures,
                    now,
                )
                .await
            {
                Ok(targets) => {
                    self.read_errors.clear(&rule.id);
                    targets
                }
                Err(error) => {
                    if self.read_errors.is_new(&rule.id, &error.to_string()) {
                        tracing::warn!(rule_id = %rule.id, error = ?error, "skipped an alert rule that could not be read");
                    }
                    unread.insert(rule.id.clone());
                    continue;
                }
            };

            for target in targets {
                names.insert(target.id.clone(), target.name.clone());
                let pair = (rule.id.clone(), target.id.clone());
                in_scope.insert(pair.clone());

                let silent = if target.target == Target::Metrics {
                    self.find_silent(&rule.id, &target, &firing_by_key)
                } else {
                    Vec::new()
                };
                let no_data = parsed.options.no_data;
                let mut readings: Vec<(Reading, bool)> = match (target.readings, no_data)
                {
                    (Some(readings), _) => {
                        readings.into_iter().map(|reading| (reading, false)).collect()
                    }
                    (None, _) if !silent.is_empty() => Vec::new(),
                    (None, NoData::Keep) => continue,
                    (None, NoData::Resolve) => Vec::new(),
                    (None, NoData::Alert) => {
                        vec![(make_reading(NO_DATA, 0.0, NO_DATA.to_string()), true)]
                    }
                };

                let to_key =
                    |subject: String| (rule.id.clone(), target.id.clone(), subject);
                kept.extend(target.cut.into_iter().map(to_key));
                match no_data {
                    NoData::Keep => kept.extend(silent.into_iter().map(to_key)),
                    NoData::Alert => readings.extend(silent.into_iter().map(|subject| {
                        (make_reading(&subject, 0.0, NO_DATA.to_string()), true)
                    })),
                    NoData::Resolve => {}
                }

                evaluated.insert(pair);
                for (reading, forced) in readings {
                    let key =
                        (rule.id.clone(), target.id.clone(), reading.subject.clone());
                    let level = if forced {
                        Level::Critical
                    } else {
                        rate(&parsed.condition, parsed.options.warning, reading.value)
                    };
                    if level == Level::Ok {
                        values.insert(key, reading.value);
                        continue;
                    }
                    breaching.insert(key.clone());
                    self.clearing.remove(&key);
                    let since = *self.pending.entry(key.clone()).or_insert(now);
                    let hold = if matches!(
                        parsed.condition,
                        Condition::ProcessStopped { .. }
                            | Condition::ProcessDegraded { .. }
                    ) && self.deploys.may_be_replaced(
                        &target.id,
                        &reading.subject,
                        now,
                    ) {
                        for_secs.max(DEPLOY_WINDOW_SECS)
                    } else {
                        for_secs
                    };

                    if (now - since).num_seconds() < hold {
                        continue;
                    }
                    match firing_by_key.get(&key) {
                        Some(alert) if level > Level::read(&alert.severity) => {
                            self.escalate_alert(
                                rule,
                                &parsed,
                                alert,
                                &target.name,
                                &reading,
                                level,
                                &integrations,
                            )
                            .await?;
                        }
                        Some(_) => {}
                        None => {
                            self.fire_alert(
                                rule,
                                &parsed,
                                &target.id,
                                &target.name,
                                target.target,
                                reading,
                                level,
                                since,
                                &integrations,
                            )
                            .await?;
                        }
                    }
                }
            }
        }

        for alert in &firing {
            let key = to_alert_key(alert);
            if unread.contains(&alert.rule_id) || kept.contains(&key) {
                continue;
            }

            let pair = (key.0.clone(), key.1.clone());
            let rule = rules.iter().find(|rule| rule.id == alert.rule_id && rule.enabled);
            let Some(rule) = rule.filter(|_| in_scope.contains(&pair)) else {
                self.database
                    .resolve_alert(&AlertId::from(alert.id.as_str()), now)
                    .await?;
                continue;
            };
            let Some(parsed) = parse_rule(rule) else { continue };
            if breaching.contains(&key) {
                self.remind(rule, &parsed, alert, &names, now, &integrations).await?;
                continue;
            }
            if !evaluated.contains(&pair) {
                continue;
            }
            if let (Some(resolve_at), Some(value)) =
                (parsed.options.resolve_at, values.get(&key))
                && !is_past(&parsed.condition, resolve_at, *value)
                && *value != resolve_at
            {
                self.clearing.remove(&key);
                continue;
            }
            let since = *self.clearing.entry(key.clone()).or_insert(now);
            if (now - since).num_seconds() < i64::from(parsed.options.resolve_for_secs) {
                continue;
            }
            self.clearing.remove(&key);
            firing_by_key.remove(&key);
            let name = names.get(&key.1).cloned().unwrap_or_else(|| key.1.clone());
            self.resolve_alert(rule, &parsed, alert, &name, now, &integrations)
                .await?;
        }

        self.send_deploy_notes(&rules, &facts, &integrations, now);
        self.pending.retain(|key, _| {
            breaching.contains(key) || kept.contains(key) || unread.contains(&key.0)
        });
        self.read_errors.keep(&unread);
        let open: HashSet<AlertKey> = firing.iter().map(to_alert_key).collect();
        self.clearing.retain(|key, _| open.contains(key));
        Ok(())
    }

    fn describe(&self, parsed: &ParsedRule, rule: &AlertRule) -> String {
        let mut summary = describe_rule(
            &parsed.condition,
            &parsed.options,
            u32::try_from(rule.for_secs).unwrap_or_default(),
        );
        if let Some(url) = &parsed.options.runbook_url {
            summary.push_str(&format!("\nRunbook: {url}"));
        }
        summary
    }

    fn make_title(parsed: &ParsedRule, prefix: &str, rule: &AlertRule) -> String {
        match &parsed.options.severity_label {
            Some(label) => format!("[{label}] {prefix}: {}", rule.name),
            None => format!("{prefix}: {}", rule.name),
        }
    }

    fn count_server_checks(&self, server: &Server) -> Option<CheckCount> {
        let host: Host = serde_json::from_value(server.host.clone()).ok()?;
        let names: Vec<&str> = std::iter::once(host.hostname.as_str())
            .chain(host.private_ip.as_deref())
            .collect();
        let checks: Vec<&UptimeCheck> = self
            .checks
            .values()
            .filter(|check| !check.paused)
            .filter(|check| {
                reqwest::Url::parse(&check.target)
                    .ok()
                    .and_then(|url| url.host_str().map(str::to_string))
                    .is_some_and(|host| names.contains(&host.as_str()))
            })
            .collect();

        Some(CheckCount {
            passing: checks.iter().filter(|check| !self.down.contains(&check.id)).count(),
            total: checks.len(),
        })
    }

    async fn gather_facts(
        &self,
        parsed: &ParsedRule,
        alert: &Alert,
        moment: Moment,
        now: DateTime<Utc>,
    ) -> AlertFacts {
        let is_unused = alert.subject == NO_DATA
            || (moment.is_resolved()
                && !matches!(parsed.condition, Condition::Logs { .. }))
            || self.is_silenced(&alert.rule_id, parsed, alert, now);
        if is_unused {
            return AlertFacts::None;
        }

        let server = alert.server_id.as_ref().and_then(|id| self.servers.get(id));
        let sources = FactSources {
            analytics: &self.analytics,
            server,
            check: alert.check_id.as_ref().and_then(|id| self.checks.get(id)),
            server_checks: server.and_then(|server| self.count_server_checks(server)),
        };

        sources
            .gather(&parsed.condition, alert, moment, now)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(alert_id = %alert.id, error = ?error, "gather alert facts");
                AlertFacts::None
            })
    }

    async fn make_alert_notice(
        &self,
        rule: &AlertRule,
        parsed: &ParsedRule,
        alert: &Alert,
        target_name: &str,
        moment: Moment,
        prefix: &str,
        body: String,
    ) -> Notice {
        let target_id = get_target_id(alert);
        let target = get_target(alert);
        let now = Utc::now();
        let facts = self.gather_facts(parsed, alert, moment, now).await;

        let message = AlertMessage {
            rule,
            condition: &parsed.condition,
            options: &parsed.options,
            alert,
            facts: &facts,
            target,
            target_id: &target_id,
            target_name,
            labels: self.labels.get(&target_id).map_or(&[], Vec::as_slice),
            app_url: self.app_url.as_deref(),
            now,
        };

        Notice {
            event: if moment.is_resolved() { "alert.resolved" } else { "alert.firing" },
            tone: moment.tone(&alert.severity),
            title: Self::make_title(parsed, prefix, rule),
            body,
            url: message.url(),
            data: describe_alert(rule, target, &target_id, target_name, alert),
            details: message.details(moment),
        }
    }

    async fn fire_alert(
        &mut self,
        rule: &AlertRule,
        parsed: &ParsedRule,
        target_id: &str,
        target_name: &str,
        target: Target,
        reading: Reading,
        level: Level,
        since: DateTime<Utc>,
        integrations: &[Integration],
    ) -> Result<()> {
        tracing::info!(rule_id = %rule.id, target_id, subject = %reading.subject, level = level.as_str(), "alert firing");
        let target_of = |kind: Target| (target == kind).then(|| target_id.to_string());

        let alert = self
            .database
            .create_alert(NewAlert {
                id: new_id(Prefix::Alert),
                rule_id: rule.id.clone(),
                server_id: target_of(Target::Server)
                    .or_else(|| target_of(Target::Telemetry))
                    .or_else(|| target_of(Target::Traces))
                    .or_else(|| target_of(Target::Metrics)),
                check_id: target_of(Target::Check),
                cron_id: target_of(Target::Cron),
                subject: reading.subject,
                value: reading.label,
                severity: level.as_str().to_string(),
                started_at: since,
            })
            .await?;
        self.database
            .mark_alert_rule_fired(&AlertRuleId::from(rule.id.as_str()), Utc::now())
            .await?;

        let prefix = if level == Level::Warning { "Warning" } else { "Critical" };
        let body = format!(
            "{target_name} · {}: {}\n{}",
            alert.subject,
            alert.value,
            self.describe(parsed, rule)
        );
        let notice = self
            .make_alert_notice(
                rule,
                parsed,
                &alert,
                target_name,
                Moment::Firing,
                prefix,
                body,
            )
            .await;

        self.notify(
            parsed.recipients(level),
            integrations,
            &notice,
            rule,
            parsed,
            &alert,
            None,
        )
        .await?;

        if self.maintained.contains(target_id) {
            return Ok(());
        }

        let fire = RuleFire {
            rule,
            target_kind: target.kind(),
            target_id,
            target_name: if matches!(
                target,
                Target::Telemetry | Target::Traces | Target::Metrics
            ) {
                &alert.subject
            } else {
                target_name
            },
            integration_ids: &parsed.integration_ids,
        };
        if let Err(error) =
            declare_from_rule(&self.database, self.app_url.as_deref(), fire).await
        {
            tracing::error!(rule_id = %rule.id, error = ?error, "declare an incident");
        }

        Ok(())
    }

    async fn escalate_alert(
        &mut self,
        rule: &AlertRule,
        parsed: &ParsedRule,
        alert: &Alert,
        target_name: &str,
        reading: &Reading,
        level: Level,
        integrations: &[Integration],
    ) -> Result<()> {
        let now = Utc::now();
        self.database
            .escalate_alert(
                &AlertId::from(alert.id.as_str()),
                level.as_str(),
                reading.label.clone(),
                now,
            )
            .await?;

        let escalated = Alert {
            severity: level.as_str().to_string(),
            value: reading.label.clone(),
            ..alert.clone()
        };

        let body = format!(
            "{target_name} · {}: {} (was a warning)\n{}",
            alert.subject,
            reading.label,
            self.describe(parsed, rule)
        );
        let notice = self
            .make_alert_notice(
                rule,
                parsed,
                &escalated,
                target_name,
                Moment::Escalated,
                "Critical",
                body,
            )
            .await;

        self.notify(
            parsed.recipients(level),
            integrations,
            &notice,
            rule,
            parsed,
            alert,
            Some(Reply::Escalate),
        )
        .await
    }

    async fn remind(
        &mut self,
        rule: &AlertRule,
        parsed: &ParsedRule,
        alert: &Alert,
        names: &HashMap<String, String>,
        now: DateTime<Utc>,
        integrations: &[Integration],
    ) -> Result<()> {
        let Some(every) = parsed.options.remind_every_secs else {
            return Ok(());
        };

        let sent = u32::try_from(alert.reminders_sent).unwrap_or_default();
        let last = alert.last_notified_at.unwrap_or(alert.started_at);
        if sent >= parsed.options.remind_times
            || (now - last).num_seconds() < i64::from(every)
        {
            return Ok(());
        }

        self.database
            .mark_alert_reminded(
                &AlertId::from(alert.id.as_str()),
                alert.reminders_sent + 1,
                now,
            )
            .await?;

        let level = Level::read(&alert.severity);
        let target_id = get_target_id(alert);
        let target_name =
            names.get(&target_id).cloned().unwrap_or_else(|| target_id.clone());
        let lasted =
            u32::try_from((now - alert.started_at).num_seconds()).unwrap_or_default();

        let body = format!(
            "{target_name} · {}: {} for {}\n{}",
            alert.subject,
            alert.value,
            format_duration(lasted),
            self.describe(parsed, rule)
        );
        let notice = self
            .make_alert_notice(
                rule,
                parsed,
                alert,
                &target_name,
                Moment::Reminder { lasted_secs: lasted },
                "Still firing",
                body,
            )
            .await;

        self.notify(
            parsed.recipients(level),
            integrations,
            &notice,
            rule,
            parsed,
            alert,
            Some(Reply::Quiet),
        )
        .await
    }

    async fn resolve_alert(
        &mut self,
        rule: &AlertRule,
        parsed: &ParsedRule,
        alert: &Alert,
        target_name: &str,
        now: DateTime<Utc>,
        integrations: &[Integration],
    ) -> Result<()> {
        tracing::info!(alert_id = %alert.id, "alert resolved");
        self.database
            .resolve_alert(&AlertId::from(alert.id.as_str()), now)
            .await?;

        let lasted =
            u32::try_from((now - alert.started_at).num_seconds()).unwrap_or_default();
        let resolved = Alert {
            resolved_at: Some(now),
            status: "resolved".to_string(),
            ..alert.clone()
        };

        let body = format!(
            "{target_name} · {} is back to normal after {}",
            alert.subject,
            format_duration(lasted)
        );
        let notice = self
            .make_alert_notice(
                rule,
                parsed,
                &resolved,
                target_name,
                Moment::Resolved { lasted_secs: lasted },
                "Resolved",
                body,
            )
            .await;

        self.notify(
            parsed.recipients(Level::read(&alert.severity)),
            integrations,
            &notice,
            rule,
            parsed,
            alert,
            Some(Reply::Resolve),
        )
        .await
    }

    fn is_muted(&self, rule_id: &str, alert: &Alert) -> bool {
        let target_id = get_target_id(alert);
        self.mutes
            .iter()
            .any(|mute| mute.covers(rule_id, &target_id, Some(&alert.subject)))
    }

    fn is_silenced(
        &self,
        rule_id: &str,
        parsed: &ParsedRule,
        alert: &Alert,
        now: DateTime<Utc>,
    ) -> bool {
        self.is_muted(rule_id, alert)
            || parsed.options.is_quiet(now)
            || self.maintained.contains(&get_target_id(alert))
    }

    async fn end_mutes(
        &mut self,
        rules: &[AlertRule],
        firing: &[Alert],
        names: &HashMap<String, String>,
        integrations: &[Integration],
        now: DateTime<Utc>,
    ) -> Result<()> {
        let mutes = self.database.list_alert_mutes().await?;
        let covered = |mute: &AlertMute| -> Vec<&Alert> {
            firing
                .iter()
                .filter(|alert| {
                    mute.covers(
                        &alert.rule_id,
                        &get_target_id(alert),
                        Some(&alert.subject),
                    )
                })
                .collect()
        };
        let (ended, active): (Vec<AlertMute>, Vec<AlertMute>) =
            mutes.into_iter().partition(|mute| match mute.ends_at {
                Some(at) => at <= now,
                None => covered(mute).is_empty(),
            });
        self.mutes = active;
        for mute in ended {
            self.database
                .delete_alert_mute(&AlertMuteId::from(mute.id.as_str()))
                .await?;
            if mute.ends_at.is_none() {
                continue;
            }
            let Some(rule) =
                rules.iter().find(|rule| rule.id == mute.rule_id && rule.enabled)
            else {
                continue;
            };
            let Some(parsed) = parse_rule(rule) else { continue };
            for alert in covered(&mute) {
                if self.is_muted(&rule.id, alert) {
                    continue;
                }

                let target_id = get_target_id(alert);
                let target_name =
                    names.get(&target_id).cloned().unwrap_or_else(|| target_id.clone());
                let lasted = u32::try_from((now - alert.started_at).num_seconds())
                    .unwrap_or_default();

                let body = format!(
                    "{target_name} · {}: {} for {}\nThe mute ended and it is still firing.",
                    alert.subject,
                    alert.value,
                    format_duration(lasted)
                );
                let notice = self
                    .make_alert_notice(
                        rule,
                        &parsed,
                        alert,
                        &target_name,
                        Moment::MuteEnded { lasted_secs: lasted },
                        "Still firing",
                        body,
                    )
                    .await;

                let level = Level::read(&alert.severity);
                self.notify(
                    parsed.recipients(level),
                    integrations,
                    &notice,
                    rule,
                    &parsed,
                    alert,
                    Some(Reply::Broadcast),
                )
                .await?;
            }
        }
        Ok(())
    }

    fn send_deploy_notes(
        &mut self,
        rules: &[AlertRule],
        facts: &[ServerFacts<'_>],
        integrations: &[Integration],
        now: DateTime<Utc>,
    ) {
        for (server_id, replacements) in self.deploys.take_ready(now) {
            let Some(server) = facts.iter().find(|server| server.server.id == server_id)
            else {
                continue;
            };
            if self.maintained.contains(&server_id) {
                continue;
            }

            let mut first: Option<&AlertRule> = None;
            let mut recipients: Vec<String> = Vec::new();
            for rule in rules {
                if !rule.enabled {
                    continue;
                }

                let Some(parsed) = parse_rule(rule) else { continue };
                let Condition::ProcessStopped { name } = &parsed.condition else {
                    continue;
                };

                let replaced = name.as_ref().is_none_or(|name| {
                    replacements.iter().any(|replacement| &replacement.name == name)
                });
                if !replaced
                    || !parsed.scope.includes(&server_id, &server.labels)
                    || parsed.options.is_quiet(now)
                    || self
                        .mutes
                        .iter()
                        .any(|mute| mute.covers(&rule.id, &server_id, None))
                {
                    continue;
                }

                if parsed
                    .options
                    .message_limit
                    .is_some_and(|limit| !self.try_slot(&rule.id, limit, now))
                {
                    continue;
                }

                first.get_or_insert(rule);
                for id in parsed.integration_ids {
                    if !recipients.contains(&id) {
                        recipients.push(id);
                    }
                }
            }

            let Some(first) = first else { continue };

            let notice = DeployNote {
                server_id: &server_id,
                server_name: &server.server.name,
                labels: &server.labels,
                replacements: &replacements,
                app_url: self.app_url.as_deref(),
            }
            .notice();

            tracing::info!(server_id, count = replacements.len(), "deploy noted");
            let log = DeliveryLog {
                rule_id: first.id.clone(),
                alert_id: None,
                reply: None,
            };
            notify_integrations(&self.database, &recipients, integrations, &notice, &log);
        }
    }

    fn try_slot(&mut self, rule_id: &str, limit: u32, now: DateTime<Utc>) -> bool {
        let sent = self.sent.entry(rule_id.to_string()).or_default();
        sent.retain(|at| (now - *at).num_seconds() < LIMIT_WINDOW_SECS);
        let is_free = sent.len() < usize::try_from(limit).unwrap_or(usize::MAX);
        if is_free {
            sent.push(now);
        }

        is_free
    }

    fn take_slot(&mut self, rule_id: &str, limit: u32, now: DateTime<Utc>) -> Slot {
        if self.try_slot(rule_id, limit, now) {
            return Slot::Send;
        }
        if self.limited.get(rule_id).is_some_and(|until| *until > now) {
            return Slot::Drop;
        }

        let until = self
            .sent
            .get(rule_id)
            .and_then(|sent| sent.first())
            .map_or(now, |at| *at + chrono::Duration::seconds(LIMIT_WINDOW_SECS));
        self.limited.insert(rule_id.to_string(), until);
        Slot::Summary(until)
    }

    async fn notify(
        &mut self,
        recipients: &[String],
        integrations: &[Integration],
        notice: &Notice,
        rule: &AlertRule,
        parsed: &ParsedRule,
        alert: &Alert,
        reply: Option<Reply>,
    ) -> Result<()> {
        let now = Utc::now();
        if self.is_silenced(&rule.id, parsed, alert, now) {
            return Ok(());
        }

        let log = DeliveryLog {
            rule_id: rule.id.clone(),
            alert_id: Some(alert.id.clone()),
            reply,
        };

        let Some(limit) = parsed.options.message_limit else {
            notify_integrations(&self.database, recipients, integrations, notice, &log);
            return Ok(());
        };

        match self.take_slot(&rule.id, limit, now) {
            Slot::Send => {
                notify_integrations(
                    &self.database,
                    recipients,
                    integrations,
                    notice,
                    &log,
                );
            }
            Slot::Drop => {}
            Slot::Summary(until) => {
                self.database
                    .mark_alert_rule_quiet(&AlertRuleId::from(rule.id.as_str()), until)
                    .await?;

                let time_zone = read_time_zone(parsed.options.time_zone.as_deref());
                let summary = Notice {
                    event: "alert.limited",
                    tone: Tone::Warning,
                    title: Self::make_title(parsed, "Limit reached", rule),
                    body: format!(
                        "{limit} messages in the last hour, so this rule is quiet until {}\nSee every alert in Daroyan.",
                        format_clock(until, time_zone)
                    ),
                    url: self.app_url.as_ref().map(|url| {
                        format!("{}/alerts/{}", url.trim_end_matches('/'), rule.id)
                    }),
                    data: json!({
                        "rule": { "id": rule.id, "name": rule.name },
                        "quiet_until": until.format(crate::time::ISO_FORMAT).to_string(),
                    }),
                    details: Details::default(),
                };

                let log = DeliveryLog {
                    rule_id: rule.id.clone(),
                    alert_id: None,
                    reply: None,
                };
                notify_integrations(
                    &self.database,
                    recipients,
                    integrations,
                    &summary,
                    &log,
                );
            }
        }

        Ok(())
    }
}

#[derive(Clone)]
pub struct DeliveryLog {
    pub rule_id: String,
    pub alert_id: Option<String>,
    pub reply: Option<Reply>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Quiet,
    Broadcast,
    Escalate,
    Resolve,
}

impl Reply {
    fn updates_parent(self) -> bool {
        matches!(self, Self::Escalate | Self::Resolve)
    }

    fn is_broadcast(self) -> bool {
        matches!(self, Self::Broadcast | Self::Escalate | Self::Resolve)
    }
}

pub fn notify_integrations(
    database: &Database,
    integration_ids: &[String],
    integrations: &[Integration],
    notice: &Notice,
    log: &DeliveryLog,
) {
    for integration in
        integrations.iter().filter(|item| integration_ids.contains(&item.id))
    {
        let database = database.clone();
        let integration = integration.clone();
        let notice = notice.clone();
        let log = log.clone();

        tokio::spawn(async move {
            if let Err(error) =
                deliver_notice(&database, &integration, &notice, Some(log)).await
            {
                tracing::warn!(integration_id = %integration.id, error = %error, "send an alert");
            }
        });
    }
}

type DeliveryKey = (String, String);

// One alert's messages to one integration go out in order, so a slow
// escalation can't repaint the parent after its resolve.
static ALERT_DELIVERIES: LazyLock<
    Mutex<HashMap<DeliveryKey, Arc<tokio::sync::Mutex<()>>>>,
> = LazyLock::new(Mutex::default);

pub async fn deliver_notice(
    database: &Database,
    integration: &Integration,
    notice: &Notice,
    log: Option<DeliveryLog>,
) -> Result<(), String> {
    let Some(key) = log
        .as_ref()
        .and_then(|log| log.alert_id.clone())
        .map(|alert_id| (alert_id, integration.id.clone()))
    else {
        return send_and_log(database, integration, notice, log).await;
    };

    let turn = Arc::clone(
        ALERT_DELIVERIES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(key.clone())
            .or_default(),
    );

    let outcome = {
        let _guard = turn.lock().await;
        send_and_log(database, integration, notice, log).await
    };

    let mut deliveries = ALERT_DELIVERIES.lock().unwrap_or_else(PoisonError::into_inner);
    if Arc::strong_count(&turn) == 2 {
        deliveries.remove(&key);
    }

    outcome
}

async fn send_and_log(
    database: &Database,
    integration: &Integration,
    notice: &Notice,
    log: Option<DeliveryLog>,
) -> Result<(), String> {
    let id = IntegrationId::from(integration.id.as_str());
    let reply = log.as_ref().and_then(|log| log.reply);

    let parent = match (&log, reply) {
        (Some(DeliveryLog { alert_id: Some(alert_id), .. }), Some(_)) => {
            find_thread(database, &AlertId::from(alert_id.as_str()), &id).await
        }
        _ => None,
    };
    let thread = parent
        .as_ref()
        .zip(reply)
        .map(|((_, parent), reply)| Thread { parent, broadcast: reply.is_broadcast() });

    let config =
        serde_json::from_value::<IntegrationConfig>(integration.config.clone()).ok();
    let outcome = match &config {
        Some(config) => send_notice(config, notice, thread).await,
        None => {
            Err("The integration settings are unreadable. Edit and save it again"
                .to_string())
        }
    };

    if let Some(config) = &config
        && outcome.is_ok()
        && let Some((parent_id, parent)) = &parent
        && reply.is_some_and(Reply::updates_parent)
    {
        refresh_parent(database, integration, config, parent_id, parent, notice).await;
    }

    if let Some(log) = log {
        let starts_thread = parent.is_none()
            && match reply {
                None => notice.event == "alert.firing",
                Some(reply) => reply == Reply::Escalate,
            };

        let posted = if starts_thread { outcome.clone().ok().flatten() } else { None };
        let delivery = NewAlertDelivery {
            id: new_id(Prefix::AlertDelivery),
            rule_id: log.rule_id,
            alert_id: log.alert_id,
            integration_id: integration.id.clone(),
            integration_name: integration.name.clone(),
            message: notice.summarize(),
            error: outcome.clone().err(),
            sent_at: Utc::now(),
            chat_channel_id: posted.as_ref().map(|posted| posted.channel_id.clone()),
            chat_payload: posted
                .as_ref()
                .and_then(|posted| posted.payload.as_ref())
                .map(Value::to_string),
            chat_message_id: posted.map(|posted| posted.message_id),
        };

        if let Err(error) = database.create_alert_delivery(delivery).await {
            tracing::error!(integration_id = %integration.id, error = %error, "log a delivery");
        }
    }

    if let Err(error) =
        database.record_integration_delivery(&id, outcome.clone().err()).await
    {
        tracing::error!(integration_id = %integration.id, error = %error, "record a delivery");
    }

    outcome.map(|_| ())
}

async fn refresh_parent(
    database: &Database,
    integration: &Integration,
    config: &IntegrationConfig,
    parent_id: &str,
    parent: &ChatMessage,
    notice: &Notice,
) {
    let body = match update_parent(config, parent, notice).await {
        Ok(Some(body)) => body,
        Ok(None) => return,
        Err(error) => {
            tracing::warn!(integration_id = %integration.id, error = %error, "update the alert message");
            return;
        }
    };

    if let Err(error) = database.update_chat_payload(parent_id, body.to_string()).await {
        tracing::error!(integration_id = %integration.id, error = %error, "save the alert message");
    }

    if notice.tone == Tone::Resolved
        && let Err(error) = add_resolved_reaction(config, parent).await
    {
        tracing::warn!(integration_id = %integration.id, error = %error, "react to the resolved alert");
    }
}

async fn find_thread(
    database: &Database,
    alert_id: &AlertId,
    integration_id: &IntegrationId,
) -> Option<(String, ChatMessage)> {
    let delivery = database
        .find_alert_thread(alert_id, integration_id)
        .await
        .inspect_err(|error| {
            tracing::error!(alert_id = %alert_id.as_str(), error = %error, "find the alert thread");
        })
        .ok()??;

    let message = ChatMessage {
        channel_id: delivery.chat_channel_id?,
        message_id: delivery.chat_message_id?,
        payload: delivery
            .chat_payload
            .and_then(|payload| serde_json::from_str(&payload).ok()),
    };

    Some((delivery.id, message))
}

fn read_login_targets(
    parsed: &ParsedRule,
    facts: &[ServerFacts<'_>],
    hits: Vec<LoginHit>,
) -> Vec<TargetReadings> {
    let mut latest: HashMap<(String, String), LoginHit> = HashMap::new();
    for hit in hits {
        let key = (hit.server_id.clone(), hit.ip.clone());
        if latest.get(&key).is_none_or(|seen| seen.at <= hit.at) {
            latest.insert(key, hit);
        }
    }

    facts
        .iter()
        .filter(|server| parsed.scope.includes(&server.server.id, &server.labels))
        .map(|server| {
            let mut readings: Vec<Reading> = latest
                .values()
                .filter(|hit| hit.server_id == server.server.id)
                .map(|hit| make_reading(&hit.ip, 1.0, hit.label.clone()))
                .collect();
            readings.sort_by(|left, right| left.subject.cmp(&right.subject));

            TargetReadings {
                id: server.server.id.clone(),
                name: server.server.name.clone(),
                target: Target::Server,
                readings: Some(readings),
                cut: Vec::new(),
            }
        })
        .collect()
}

fn read_server_facts(server: &Server) -> ServerFacts<'_> {
    ServerFacts {
        server,
        labels: serde_json::from_value(server.labels.clone()).unwrap_or_else(|error| {
            tracing::warn!(server_id = %server.id, %error, "unreadable server labels, using none");
            Vec::new()
        }),
        mem_total: serde_json::from_value::<Host>(server.host.clone())
            .map(|host| host.mem_total)
            .unwrap_or_default(),
        report: server
            .last_report
            .clone()
            .and_then(|report| serde_json::from_value(report).ok()),
    }
}

fn describe_alert(
    rule: &AlertRule,
    target: Target,
    target_id: &str,
    target_name: &str,
    alert: &Alert,
) -> Value {
    let target_key = target.kind();
    json!({
        "id": alert.id,
        "status": alert.status,
        "severity": alert.severity,
        "rule": { "id": rule.id, "name": rule.name },
        (target_key): { "id": target_id, "name": target_name },
        "subject": alert.subject,
        "value": alert.value,
        "started_at": alert.started_at.format(crate::time::ISO_FORMAT).to_string(),
        "resolved_at": alert.resolved_at.map(|at| at.format(crate::time::ISO_FORMAT).to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_each_read_error_once_per_rule() {
        let mut errors = ReadErrors::default();
        assert!(errors.is_new("rule_1", "wrong kind"));
        assert!(!errors.is_new("rule_1", "wrong kind"));
        assert!(errors.is_new("rule_2", "wrong kind"));
        assert!(errors.is_new("rule_1", "missing metric"));

        errors.clear("rule_1");
        assert!(errors.is_new("rule_1", "missing metric"));

        errors.keep(&HashSet::from(["rule_1".to_string()]));
        assert!(errors.is_new("rule_2", "wrong kind"));
    }
}
