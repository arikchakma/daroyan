use std::collections::HashSet;

use daroyan_protocol::report::ContainerCount;

use crate::alerts::rules::{
    Condition, ContainerRule, LogGroup, TraceMeasure, TraceRule, format_duration,
    format_ms, make_trace_subject,
};
use crate::analytics::container_states::{
    ContainerGroup, ContainerValue, group_containers,
};
use crate::analytics::metrics::query::{MetricMeasure, format_metric_value};
use crate::analytics::spans::SpanStat;
use crate::servers::report::LastReport;
use crate::servers::status::get_percent;

#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub subject: String,
    pub value: f64,
    pub label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Ok,
    Warning,
    Critical,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warning => "warning",
            Self::Critical => "critical",
        }
    }

    pub fn read(value: &str) -> Self {
        if value == "warning" { Self::Warning } else { Self::Critical }
    }
}

pub fn is_past(condition: &Condition, value: f64, limit: f64) -> bool {
    if condition.is_below() { value < limit } else { value > limit }
}

pub fn rate(condition: &Condition, warning: Option<f64>, value: f64) -> Level {
    let Some(critical) = condition.critical() else {
        return Level::Critical;
    };
    if is_past(condition, value, critical)
        || (matches!(condition, Condition::Logs { .. }) && value >= critical)
    {
        Level::Critical
    } else if warning.is_some_and(|warning| is_past(condition, value, warning)) {
        Level::Warning
    } else {
        Level::Ok
    }
}

pub struct ServerSnapshot<'a> {
    pub is_connected: bool,
    pub mem_total: u64,
    pub report: Option<&'a LastReport>,
    pub log_counts: &'a [(String, u64)],
}

pub fn find_readings(
    condition: &Condition,
    server: &ServerSnapshot,
) -> Option<Vec<Reading>> {
    if let Condition::Logs { level, within_secs, service, group_by, .. } = condition {
        if *group_by == LogGroup::Source {
            return Some(
                server
                    .log_counts
                    .iter()
                    .map(|(source, found)| {
                        make_log_reading(source, *found, level, *within_secs)
                    })
                    .collect(),
            );
        }

        let subject = service.as_deref().unwrap_or("Logs");
        let found = server.log_counts.iter().map(|(_, found)| found).sum();
        return Some(vec![make_log_reading(subject, found, level, *within_secs)]);
    }
    let report = server.report?;
    if let Condition::Offline = condition {
        return Some(if server.is_connected {
            Vec::new()
        } else {
            vec![make_reading("Server", 1.0, "Offline".to_string())]
        });
    }
    if !server.is_connected {
        return None;
    }
    let state = &report.state;
    let readings = match condition {
        Condition::Cpu { .. } => {
            let cpu = f64::from(state.cpu);
            vec![make_reading("CPU", cpu, format_percent(cpu))]
        }
        Condition::Memory { .. } => {
            let memory = get_percent(state.mem_used, server.mem_total);
            vec![make_reading("Memory", memory, format_percent(memory))]
        }
        Condition::Disk { .. } => state
            .disks
            .iter()
            .map(|disk| {
                let used = get_percent(disk.disk_used, disk.disk_total);
                make_reading(&disk.mount, used, format_percent(used))
            })
            .collect(),
        Condition::Load { .. } => {
            vec![make_reading("Load", state.load1, format!("{:.2}", state.load1))]
        }
        Condition::ProcessStopped { name } => report
            .processes
            .iter()
            .filter(|process| name.as_ref().is_none_or(|name| &process.name == name))
            .filter(|process| process.count == 0)
            .map(|process| make_reading(&process.name, 1.0, "Stopped".to_string()))
            .collect(),
        Condition::ProcessDegraded { name } => report
            .processes
            .iter()
            .filter(|process| name.as_ref().is_none_or(|name| &process.name == name))
            .filter(|process| process.count > 0)
            .filter_map(|process| {
                let containers = process.containers.filter(ContainerCount::is_short)?;
                let label = format!(
                    "{} of {} running",
                    containers.running, containers.min_running
                );
                Some(make_reading(&process.name, 1.0, label))
            })
            .collect(),
        Condition::PortClosed { name } => report
            .ports
            .iter()
            .map(|port| {
                let label = port
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("{}:{}", port.host, port.port));
                (port, label)
            })
            .filter(|(_, label)| name.as_ref().is_none_or(|name| label == name))
            .filter(|(port, _)| !port.open)
            .map(|(_, label)| make_reading(&label, 1.0, "Closed".to_string()))
            .collect(),
        Condition::ContainerCpu { .. } | Condition::ContainerMemory { .. } => condition
            .container_rule()
            .map(|rule| {
                let groups = group_containers(&report.containers);
                find_container_readings(&rule, &groups, server.mem_total, None)
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    Some(readings)
}

pub fn find_container_readings(
    rule: &ContainerRule,
    groups: &[ContainerGroup],
    mem_total: u64,
    windowed: Option<&[ContainerValue]>,
) -> Vec<Reading> {
    let current: HashSet<&str> =
        groups.iter().map(|group| group.group.as_str()).collect();
    let latest: Vec<ContainerValue>;
    let values = match windowed {
        Some(values) => values,
        None => {
            latest = groups.iter().map(|group| group.value(rule.measure)).collect();
            &latest
        }
    };

    values
        .iter()
        .filter(|value| {
            current.contains(value.group.as_str()) && rule.includes(&value.group)
        })
        .filter_map(|value| {
            let percent = value.percent(rule.measure, mem_total)?;
            Some(make_reading(&value.group, percent, format_rate(percent)))
        })
        .collect()
}

pub const NO_DATA: &str = "No data";

pub fn make_reading(subject: &str, value: f64, label: String) -> Reading {
    Reading { subject: subject.to_string(), value, label }
}

pub fn make_log_reading(
    subject: &str,
    found: u64,
    level: &str,
    within_secs: u32,
) -> Reading {
    make_reading(
        subject,
        found as f64,
        format!("{found} {level} lines in {}", format_duration(within_secs)),
    )
}

pub fn find_trace_readings(
    trace: &TraceRule,
    stats: &[SpanStat],
) -> Option<Vec<Reading>> {
    if stats.is_empty() {
        return None;
    }

    let min_requests = u64::from(trace.min_requests);
    let readings = stats
        .iter()
        .filter(|stat| stat.requests >= min_requests)
        .filter_map(|stat| make_trace_reading(trace.measure, stat))
        .collect();

    Some(readings)
}

pub fn find_metric_readings(name: &str, measure: &MetricMeasure) -> Option<Vec<Reading>> {
    if measure.readings.is_empty() {
        return None;
    }

    let readings = measure
        .readings
        .iter()
        .map(|reading| {
            make_reading(
                reading.group.as_deref().unwrap_or(name),
                reading.value,
                format_metric_value(reading.value, &measure.unit, measure.aggregation),
            )
        })
        .collect();

    Some(readings)
}

pub fn make_trace_reading(measure: TraceMeasure, stat: &SpanStat) -> Option<Reading> {
    let subject = make_trace_subject(&stat.service, stat.route.as_deref());

    match measure {
        TraceMeasure::Errors => {
            let percent = stat.error_percent();
            Some(make_reading(
                &subject,
                percent,
                format!("{} errors", format_rate(percent)),
            ))
        }
        TraceMeasure::Latency(percentile) => {
            let ms = stat.duration_us? / 1000.0;
            Some(make_reading(&subject, ms, format!("{percentile} {}", format_ms(ms))))
        }
    }
}

pub fn format_rate(percent: f64) -> String {
    let rate = format!("{percent:.1}");
    format!("{}%", rate.trim_end_matches(".0"))
}

pub fn format_percent(value: f64) -> String {
    format!("{value:.0}%")
}

#[cfg(test)]
mod tests {
    use daroyan_protocol::report::{
        ContainerStats, DiskState, PortState, ProcessState, ProcessStatus, State,
    };

    use super::*;

    fn make_report() -> LastReport {
        LastReport {
            state: State {
                taken_at: 0,
                uptime: 0,
                cpu: 96.4,
                load1: 0.5,
                load5: 0.0,
                load15: 0.0,
                mem_used: 50,
                swap_used: 0,
                process_count: 0,
                tcp_conn_count: 0,
                udp_conn_count: 0,
                disks: vec![DiskState {
                    mount: "/".to_string(),
                    filesystem: "ext4".to_string(),
                    disk_total: 100,
                    disk_used: 93,
                    inode_total: 0,
                    inode_used: 0,
                    read_speed: 0,
                    write_speed: 0,
                }],
                nics: Vec::new(),
            },
            processes: vec![make_process("Nginx", 4), make_process("Inboxing Worker", 0)],
            ports: vec![PortState {
                name: Some("Redis".to_string()),
                host: "redis-1".to_string(),
                port: 6379,
                open: false,
                latency_ms: None,
            }],
            top: Vec::new(),
            containers: Vec::new(),
        }
    }

    fn make_process(name: &str, count: u32) -> ProcessState {
        ProcessState {
            name: name.to_string(),
            status: if count > 0 {
                ProcessStatus::Running
            } else {
                ProcessStatus::Stopped
            },
            count,
            started_at: None,
            cpu: 0.0,
            mem_used: 0,
            read_speed: 0,
            write_speed: 0,
            controllable: true,
            container: None,
            containers: None,
        }
    }

    fn evaluate(condition: Condition, is_connected: bool) -> Option<Vec<Reading>> {
        let report = make_report();
        let server = ServerSnapshot {
            is_connected,
            mem_total: 100,
            report: Some(&report),
            log_counts: &[],
        };
        find_readings(&condition, &server)
    }

    fn breaching(condition: Condition, is_connected: bool) -> Vec<String> {
        evaluate(condition.clone(), is_connected)
            .unwrap()
            .into_iter()
            .filter(|reading| rate(&condition, None, reading.value) != Level::Ok)
            .map(|reading| reading.subject)
            .collect()
    }

    #[test]
    fn finds_breaches_in_a_report() {
        assert_eq!(
            evaluate(Condition::Cpu { above: 90.0 }, true).unwrap(),
            [Reading {
                subject: "CPU".to_string(),
                value: 96.4000015258789,
                label: "96%".to_string()
            }]
        );
        assert!(breaching(Condition::Memory { above: 60.0 }, true).is_empty());
        assert_eq!(breaching(Condition::Disk { above: 90.0 }, true), ["/"]);
        assert_eq!(
            breaching(Condition::ProcessStopped { name: None }, true),
            ["Inboxing Worker"]
        );
        assert!(
            breaching(
                Condition::ProcessStopped { name: Some("Nginx".to_string()) },
                true
            )
            .is_empty()
        );
        assert_eq!(breaching(Condition::PortClosed { name: None }, true), ["Redis"]);
    }

    #[test]
    fn finds_docker_services_with_too_few_containers() {
        let with_containers = |name: &str, running: u32, min_running: u32| ProcessState {
            containers: Some(ContainerCount { running, min_running }),
            ..make_process(name, running)
        };
        let report = LastReport {
            processes: vec![
                with_containers("Web", 2, 2),
                with_containers("Worker", 1, 3),
                with_containers("Api", 3, 2),
                with_containers("Queue", 0, 2),
                make_process("Nginx", 1),
            ],
            ..make_report()
        };
        let server = ServerSnapshot {
            is_connected: true,
            mem_total: 100,
            report: Some(&report),
            log_counts: &[],
        };

        let readings =
            find_readings(&Condition::ProcessDegraded { name: None }, &server).unwrap();
        assert_eq!(
            readings,
            [Reading {
                subject: "Worker".to_string(),
                value: 1.0,
                label: "1 of 3 running".to_string()
            }]
        );
        assert_eq!(
            find_readings(
                &Condition::ProcessDegraded { name: Some("Web".to_string()) },
                &server
            )
            .unwrap(),
            []
        );
        assert!(rate(&Condition::ProcessDegraded { name: None }, None, 1.0) != Level::Ok);
    }

    #[test]
    fn reads_container_cpu_and_memory_per_group() {
        let container = |name: &str, group: &str, cpu: f32, mem_used: u64, mem_limit| {
            ContainerStats {
                id: name.to_string(),
                name: name.to_string(),
                group: group.to_string(),
                source: None,
                cpu,
                mem_used,
                mem_limit,
                net_in_speed: None,
                net_out_speed: None,
                read_speed: None,
                write_speed: None,
            }
        };
        let report = LastReport {
            containers: vec![
                container("demo-worker-1", "demo-worker", 0.5, 30, None),
                container("demo-worker-2", "demo-worker", 0.25, 20, None),
                container("demo-api-web-1", "demo-api-web", 4.0, 90, Some(100)),
            ],
            ..make_report()
        };
        let server = ServerSnapshot {
            is_connected: true,
            mem_total: 200,
            report: Some(&report),
            log_counts: &[],
        };

        let cpu =
            find_readings(&Condition::ContainerCpu { above: 1.0, name: None }, &server)
                .unwrap();
        assert_eq!(cpu.len(), 2);
        assert_eq!(cpu[0], make_reading("demo-api-web", 4.0, "4%".to_string()));
        assert_eq!(cpu[1], make_reading("demo-worker", 0.75, "0.8%".to_string()));

        let memory = Condition::ContainerMemory {
            above: 50.0,
            name: Some("demo-worker".to_string()),
        };
        assert_eq!(
            find_readings(&memory, &server).unwrap(),
            [make_reading("demo-worker", 25.0, "25%".to_string())]
        );

        let groups = group_containers(&report.containers);
        let windowed = [
            ContainerValue {
                group: "demo-api-web".to_string(),
                value: 190.0,
                limit_percent: Some(95.0),
            },
            ContainerValue {
                group: "gone".to_string(),
                value: 190.0,
                limit_percent: Some(99.0),
            },
        ];
        let memory = Condition::ContainerMemory { above: 50.0, name: None };
        assert_eq!(
            find_container_readings(
                &memory.container_rule().unwrap(),
                &groups,
                200,
                Some(&windowed)
            ),
            [make_reading("demo-api-web", 95.0, "95%".to_string())]
        );
    }

    #[test]
    fn rates_warning_and_critical_levels() {
        let cpu = Condition::Cpu { above: 90.0 };
        assert_eq!(rate(&cpu, Some(70.0), 95.0), Level::Critical);
        assert_eq!(rate(&cpu, Some(70.0), 80.0), Level::Warning);
        assert_eq!(rate(&cpu, Some(70.0), 60.0), Level::Ok);
        let cert = Condition::CertDays { below: 7.0 };
        assert_eq!(rate(&cert, Some(14.0), 3.0), Level::Critical);
        assert_eq!(rate(&cert, Some(14.0), 10.0), Level::Warning);
        assert_eq!(rate(&cert, Some(14.0), 30.0), Level::Ok);
    }

    #[test]
    fn only_the_offline_rule_runs_while_a_server_is_offline() {
        assert_eq!(evaluate(Condition::Cpu { above: 90.0 }, false), None);
        assert_eq!(breaching(Condition::Offline, false), ["Server"]);
        assert!(evaluate(Condition::Offline, true).unwrap().is_empty());
        let server = ServerSnapshot {
            is_connected: false,
            mem_total: 0,
            report: None,
            log_counts: &[],
        };
        assert_eq!(find_readings(&Condition::Offline, &server), None);
    }

    #[test]
    fn reads_trace_stats_per_service_above_the_minimum() {
        let stat = |service: &str, route: Option<&str>, requests, errors, duration_us| {
            SpanStat {
                service: service.to_string(),
                route: route.map(str::to_string),
                requests,
                errors,
                duration_us,
            }
        };
        let errors: Condition = serde_json::from_str(
            r#"{"kind":"trace_errors","above":5,"within_secs":300,"min_requests":10}"#,
        )
        .unwrap();
        let trace = errors.trace_rule().unwrap();

        assert_eq!(find_trace_readings(&trace, &[]), None);

        let stats = [stat("api", None, 1204, 86, None), stat("cron", None, 2, 1, None)];
        let readings = find_trace_readings(&trace, &stats).unwrap();
        assert_eq!(readings.len(), 1);
        assert_eq!(readings[0].subject, "api");
        assert_eq!(readings[0].label, "7.1% errors");
        assert_eq!(rate(&errors, None, readings[0].value), Level::Critical);

        let quiet = [stat("cron", None, 2, 2, None)];
        assert_eq!(find_trace_readings(&trace, &quiet), Some(Vec::new()));

        let latency: Condition = serde_json::from_str(
            r#"{"kind":"trace_latency","above":1000,"within_secs":300,"group_by":"route"}"#,
        )
        .unwrap();
        let trace = latency.trace_rule().unwrap();
        let stats = [stat("api", Some("GET /search"), 40, 0, Some(2_400_000.0))];
        let readings = find_trace_readings(&trace, &stats).unwrap();
        assert_eq!(readings[0].subject, "api · GET /search");
        assert_eq!(readings[0].value, 2400.0);
        assert_eq!(readings[0].label, "p95 2.4 s");
        assert_eq!(format_rate(20.0), "20%");
    }

    #[test]
    fn groups_log_lines_by_server_or_source() {
        let counts = [("api".to_string(), 4), ("worker".to_string(), 2)];
        let server = ServerSnapshot {
            is_connected: true,
            mem_total: 0,
            report: None,
            log_counts: &counts,
        };
        let logs = |group_by| Condition::Logs {
            level: "error".to_string(),
            count: 3,
            within_secs: 300,
            service: None,
            text: None,
            group_by,
        };

        let readings = find_readings(&logs(LogGroup::Server), &server).unwrap();
        let read = |readings: Vec<Reading>| -> Vec<(String, f64)> {
            readings
                .into_iter()
                .map(|reading| (reading.subject, reading.value))
                .collect()
        };
        assert_eq!(read(readings), [("Logs".to_string(), 6.0)]);

        let readings = find_readings(&logs(LogGroup::Source), &server).unwrap();
        assert_eq!(
            read(readings),
            [("api".to_string(), 4.0), ("worker".to_string(), 2.0)]
        );
    }
}
