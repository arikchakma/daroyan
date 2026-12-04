use std::collections::{BTreeMap, HashMap};

use chrono::Utc;
use daroyan_protocol::report::{ContainerSource, ContainerStats};
use duckdb::types::Value as SqlValue;
use duckdb::{Connection, params, params_from_iter};
use serde::Serialize;
use utoipa::ToSchema;

use crate::analytics::Analytics;
use crate::db::ids::ServerId;
use crate::error::Result;

pub const MAX_CONTAINERS: usize = 100;
const MAX_TEXT_BYTES: usize = 256;

#[derive(Serialize, ToSchema, Clone, Debug, PartialEq)]
pub struct ContainerGroup {
    pub group: String,
    pub names: Vec<String>,
    pub source: Option<ContainerSource>,
    pub cpu: f64,
    pub mem_used: u64,
    pub mem_limit: Option<u64>,
    pub net_in_speed: Option<u64>,
    pub net_out_speed: Option<u64>,
    pub read_speed: Option<u64>,
    pub write_speed: Option<u64>,
}

impl From<&ContainerStats> for ContainerGroup {
    fn from(container: &ContainerStats) -> Self {
        Self {
            group: container.group.clone(),
            names: vec![container.name.clone()],
            source: container.source,
            cpu: f64::from(container.cpu),
            mem_used: container.mem_used,
            mem_limit: container.mem_limit,
            net_in_speed: container.net_in_speed,
            net_out_speed: container.net_out_speed,
            read_speed: container.read_speed,
            write_speed: container.write_speed,
        }
    }
}

impl ContainerGroup {
    fn add(&mut self, container: &ContainerStats) {
        let sum =
            |total: Option<u64>, value: Option<u64>| Some(total?.saturating_add(value?));

        self.names.push(container.name.clone());
        self.cpu += f64::from(container.cpu);
        self.mem_used = self.mem_used.saturating_add(container.mem_used);
        self.mem_limit = sum(self.mem_limit, container.mem_limit);
        self.net_in_speed = sum(self.net_in_speed, container.net_in_speed);
        self.net_out_speed = sum(self.net_out_speed, container.net_out_speed);
        self.read_speed = sum(self.read_speed, container.read_speed);
        self.write_speed = sum(self.write_speed, container.write_speed);
    }

    pub fn value(&self, measure: ContainerMeasure) -> ContainerValue {
        match measure {
            ContainerMeasure::Cpu => ContainerValue {
                group: self.group.clone(),
                value: self.cpu,
                limit_percent: None,
            },
            ContainerMeasure::Memory => ContainerValue {
                group: self.group.clone(),
                value: self.mem_used as f64,
                limit_percent: self
                    .mem_limit
                    .filter(|limit| *limit > 0)
                    .map(|limit| self.mem_used as f64 * 100.0 / limit as f64),
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerMeasure {
    Cpu,
    Memory,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContainerValue {
    pub group: String,
    pub value: f64,
    pub limit_percent: Option<f64>,
}

impl ContainerMeasure {
    pub fn percent(
        self,
        value: f64,
        limit_percent: Option<f64>,
        host_total: u64,
    ) -> Option<f64> {
        match self {
            Self::Cpu => Some(value),
            Self::Memory => limit_percent
                .or_else(|| (host_total > 0).then(|| value * 100.0 / host_total as f64)),
        }
    }
}

impl ContainerValue {
    pub fn percent(&self, measure: ContainerMeasure, host_total: u64) -> Option<f64> {
        measure.percent(self.value, self.limit_percent, host_total)
    }
}

pub fn limit_containers(containers: &mut Vec<ContainerStats>) {
    containers.truncate(MAX_CONTAINERS);

    for container in containers {
        for text in [&mut container.id, &mut container.name, &mut container.group] {
            truncate_text(text);
        }
    }
}

fn truncate_text(text: &mut String) {
    if text.len() <= MAX_TEXT_BYTES {
        return;
    }

    let end = (0..=MAX_TEXT_BYTES)
        .rev()
        .find(|index| text.is_char_boundary(*index))
        .unwrap_or(0);
    text.truncate(end);
}

pub fn group_containers(containers: &[ContainerStats]) -> Vec<ContainerGroup> {
    let mut groups: BTreeMap<&str, ContainerGroup> = BTreeMap::new();

    for container in containers {
        match groups.get_mut(container.group.as_str()) {
            Some(group) => group.add(container),
            None => {
                groups.insert(&container.group, ContainerGroup::from(container));
            }
        }
    }

    let mut groups: Vec<ContainerGroup> = groups.into_values().collect();
    for group in &mut groups {
        group.names.sort();
    }
    groups.sort_by_key(|group| std::cmp::Reverse(group.mem_used));

    groups
}

pub struct ContainerRow {
    server_id: String,
    taken_at: i64,
    group: ContainerGroup,
}

pub fn to_container_rows(
    server_id: &str,
    taken_at: i64,
    containers: &[ContainerStats],
) -> Vec<ContainerRow> {
    group_containers(containers)
        .into_iter()
        .map(|group| ContainerRow { server_id: server_id.to_string(), taken_at, group })
        .collect()
}

pub fn append_containers(conn: &Connection, rows: &[ContainerRow]) -> duckdb::Result<()> {
    if rows.is_empty() {
        return Ok(());
    }

    let ingested_at = Utc::now().timestamp_millis();
    let mut appender = conn.appender("container_states")?;
    for row in rows {
        let group = &row.group;
        appender.append_row(params![
            row.server_id,
            row.taken_at,
            group.group,
            group.cpu,
            group.mem_used,
            group.mem_limit,
            ingested_at,
        ])?;
    }

    appender.flush()
}

#[derive(Serialize, ToSchema, Clone, Debug, PartialEq)]
pub struct ContainerPoint {
    pub at: i64,
    pub group: String,
    pub cpu: f64,
    pub mem_used: f64,
}

pub async fn list_container_points(
    analytics: &Analytics,
    server_id: &ServerId,
    groups: Vec<String>,
    from_ms: i64,
    bucket_ms: i64,
) -> Result<Vec<ContainerPoint>> {
    let marks = match groups.len() {
        0 => "NULL".to_string(),
        count => vec!["?"; count].join(", "),
    };
    let values: Vec<SqlValue> =
        [SqlValue::BigInt(bucket_ms), SqlValue::BigInt(bucket_ms)]
            .into_iter()
            .chain(groups.into_iter().map(SqlValue::Text))
            .chain([SqlValue::Text(server_id.to_string()), SqlValue::BigInt(from_ms)])
            .collect();

    analytics
        .read(move |conn| {
            let mut statement = conn.prepare(&format!(
                "WITH samples AS ( \
                 SELECT (taken_at // ?) * ? AS bucket, taken_at, \
                 CASE WHEN container_group IN ({marks}) THEN container_group ELSE '' END AS shown, \
                 cpu, mem_used FROM container_states WHERE server_id = ? AND taken_at >= ?), \
                 reports AS (SELECT bucket, count(DISTINCT taken_at) AS count FROM samples GROUP BY 1) \
                 SELECT bucket, shown, sum(cpu) / any_value(count), sum(mem_used) / any_value(count) \
                 FROM samples JOIN reports USING (bucket) GROUP BY 1, 2 ORDER BY 1, 2"
            ))?;

            statement
                .query_map(params_from_iter(values), |row| {
                    Ok(ContainerPoint {
                        at: row.get(0)?,
                        group: row.get(1)?,
                        cpu: row.get(2)?,
                        mem_used: row.get(3)?,
                    })
                })?
                .collect()
        })
        .await
}

pub async fn aggregate_container_values(
    analytics: &Analytics,
    value_sql: String,
    percent_sql: String,
    since: i64,
) -> Result<HashMap<String, Vec<ContainerValue>>> {
    analytics
        .read(move |conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT server_id, container_group, {value_sql}, {percent_sql} \
                 FROM container_states WHERE taken_at >= ? GROUP BY server_id, container_group"
            ))?;
            let rows = statement.query_map([since], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<f64>>(2)?,
                    row.get::<_, Option<f64>>(3)?,
                ))
            })?;

            let mut values: HashMap<String, Vec<ContainerValue>> = HashMap::new();
            for row in rows {
                let (server_id, group, value, limit_percent) = row?;
                if let Some(value) = value {
                    values.entry(server_id).or_default().push(ContainerValue {
                        group,
                        value,
                        limit_percent,
                    });
                }
            }

            Ok(values)
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn container(
        name: &str,
        group: &str,
        mem_used: u64,
        mem_limit: Option<u64>,
    ) -> ContainerStats {
        ContainerStats {
            id: name.to_string(),
            name: name.to_string(),
            group: group.to_string(),
            source: Some(ContainerSource::Compose),
            cpu: 1.5,
            mem_used,
            mem_limit,
            net_in_speed: Some(10),
            net_out_speed: None,
            read_speed: Some(1),
            write_speed: Some(2),
        }
    }

    #[test]
    fn groups_replicas_and_sorts_by_memory() {
        let groups = group_containers(&[
            container("demo-worker-2", "demo-worker", 40, Some(100)),
            container("demo-postgres-1", "demo-postgres", 90, None),
            container("demo-worker-1", "demo-worker", 60, Some(100)),
        ]);

        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].group, "demo-worker");
        assert_eq!(groups[0].names, ["demo-worker-1", "demo-worker-2"]);
        assert_eq!(groups[0].mem_used, 100);
        assert_eq!(groups[0].mem_limit, Some(200));
        assert!((groups[0].cpu - 3.0).abs() < f64::EPSILON);
        assert_eq!(groups[0].net_in_speed, Some(20));
        assert_eq!(groups[0].net_out_speed, None);

        let memory = ContainerMeasure::Memory;
        assert_eq!(groups[0].value(memory).percent(memory, 1000), Some(50.0));
        assert_eq!(groups[1].value(memory).percent(memory, 1000), Some(9.0));
    }

    #[test]
    fn caps_the_list_and_long_names() {
        let mut containers: Vec<ContainerStats> = (0..MAX_CONTAINERS + 5)
            .map(|index| container(&format!("c-{index}"), "g", 1, None))
            .collect();
        containers[0].name = "é".repeat(200);

        limit_containers(&mut containers);

        assert_eq!(containers.len(), MAX_CONTAINERS);
        assert!(containers[0].name.len() <= MAX_TEXT_BYTES);
        assert!(containers[0].name.chars().all(|character| character == 'é'));
    }

    #[tokio::test]
    async fn stores_buckets_and_aggregates_container_rows() {
        let path = std::env::temp_dir()
            .join(format!("containers-{}.duckdb", std::process::id()));
        let analytics = Analytics::open(&path).unwrap();
        analytics
            .run(|conn| {
                conn.execute_batch(include_str!(
                    "../../../daroyan-migration/duckdb/0018_container_states.sql"
                ))?;
                let mut rows = to_container_rows(
                    "srv_1",
                    1_000,
                    &[
                        container("app-blue", "app", 400, Some(512)),
                        container("app-green", "app", 400, Some(512)),
                        container("ci-1", "ci-1", 5, None),
                        container("ci-2", "ci-2", 7, None),
                    ],
                );
                rows.extend(to_container_rows(
                    "srv_1",
                    11_000,
                    &[container("app-green", "app", 400, Some(512))],
                ));
                append_containers(conn, &rows)
            })
            .unwrap();

        let server_id = ServerId::from("srv_1");
        let points = list_container_points(
            &analytics,
            &server_id,
            vec!["app".to_string()],
            0,
            60_000,
        )
        .await
        .unwrap();
        assert_eq!(points.len(), 2);
        assert_eq!(points[0].group, "");
        assert!((points[0].mem_used - 6.0).abs() < f64::EPSILON);
        assert_eq!(points[1].group, "app");
        assert!((points[1].mem_used - 600.0).abs() < f64::EPSILON);

        let values = aggregate_container_values(
            &analytics,
            "max(mem_used)".to_string(),
            "max(mem_used * 100.0 / nullif(mem_limit, 0))".to_string(),
            0,
        )
        .await
        .unwrap();
        let app = values["srv_1"].iter().find(|value| value.group == "app").unwrap();
        assert!((app.value - 800.0).abs() < f64::EPSILON);
        assert_eq!(app.percent(ContainerMeasure::Memory, 4096), Some(78.125));

        let ci = values["srv_1"].iter().find(|value| value.group == "ci-1").unwrap();
        assert_eq!(ci.percent(ContainerMeasure::Memory, 100), Some(5.0));

        drop(analytics);
        let _ = std::fs::remove_file(&path);
    }
}
