use std::collections::{BTreeMap, HashMap};

use daroyan_protocol::report::{ContainerSource, ContainerStats};
use duckdb::{Connection, params};
use serde::Serialize;
use utoipa::ToSchema;

use crate::analytics::Analytics;
use crate::db::ids::ServerId;
use crate::error::Result;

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

impl ContainerGroup {
    fn new(container: &ContainerStats) -> Self {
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

    pub fn mem_percent(&self, host_total: u64) -> Option<f64> {
        let total = self.mem_limit.unwrap_or(host_total);

        (total > 0).then(|| self.mem_used as f64 * 100.0 / total as f64)
    }
}

pub fn group_containers(containers: &[ContainerStats]) -> Vec<ContainerGroup> {
    let mut groups: BTreeMap<&str, ContainerGroup> = BTreeMap::new();

    for container in containers {
        match groups.get_mut(container.group.as_str()) {
            Some(group) => group.add(container),
            None => {
                groups.insert(&container.group, ContainerGroup::new(container));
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

    let mut appender = conn.appender("container_states")?;
    for row in rows {
        let group = &row.group;
        appender.append_row(params![
            row.server_id,
            row.taken_at,
            group.group,
            group.names.join(","),
            group.source.map(to_source_text),
            group.names.len() as u32,
            group.cpu,
            group.mem_used,
            group.mem_limit,
            group.net_in_speed,
            group.net_out_speed,
            group.read_speed,
            group.write_speed,
        ])?;
    }

    appender.flush()
}

fn to_source_text(source: ContainerSource) -> &'static str {
    match source {
        ContainerSource::Compose => "compose",
        ContainerSource::Kamal => "kamal",
    }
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
    from_ms: i64,
    bucket_ms: i64,
) -> Result<Vec<ContainerPoint>> {
    let server_id = server_id.to_string();

    analytics
        .read(move |conn| {
            let mut statement = conn.prepare(
                "SELECT (taken_at // ?) * ? AS at, container_group, avg(cpu), avg(mem_used) \
                 FROM container_states WHERE server_id = ? AND taken_at >= ? \
                 GROUP BY 1, 2 ORDER BY 1, 2",
            )?;

            statement
                .query_map(params![bucket_ms, bucket_ms, server_id, from_ms], |row| {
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

#[derive(Clone, Debug, PartialEq)]
pub struct ContainerSample {
    pub at: i64,
    pub group: String,
    pub cpu: f64,
    pub mem_used: f64,
    pub mem_limit: Option<u64>,
}

pub async fn list_container_samples(
    analytics: &Analytics,
    server_id: &str,
    since: i64,
    bucket_ms: i64,
) -> Result<Vec<ContainerSample>> {
    let server_id = server_id.to_string();

    analytics
        .read(move |conn| {
            let mut statement = conn.prepare(
                "SELECT (taken_at // ?) * ? AS at, container_group, avg(cpu), avg(mem_used), \
                 max(mem_limit) FROM container_states WHERE server_id = ? AND taken_at >= ? \
                 GROUP BY 1, 2 ORDER BY 2, 1",
            )?;

            statement
                .query_map(params![bucket_ms, bucket_ms, server_id, since], |row| {
                    Ok(ContainerSample {
                        at: row.get(0)?,
                        group: row.get(1)?,
                        cpu: row.get(2)?,
                        mem_used: row.get(3)?,
                        mem_limit: row.get(4)?,
                    })
                })?
                .collect()
        })
        .await
}

pub async fn aggregate_container_metric(
    analytics: &Analytics,
    expression: String,
    since: i64,
) -> Result<HashMap<String, Vec<(String, f64)>>> {
    analytics
        .read(move |conn| {
            let mut statement = conn.prepare(&format!(
                "SELECT server_id, container_group, {expression} FROM container_states \
                 WHERE taken_at >= ? GROUP BY server_id, container_group"
            ))?;
            let rows = statement.query_map([since], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<f64>>(2)?,
                ))
            })?;

            let mut values: HashMap<String, Vec<(String, f64)>> = HashMap::new();
            for row in rows {
                let (server_id, group, value) = row?;
                if let Some(value) = value {
                    values.entry(server_id).or_default().push((group, value));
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
        assert_eq!(groups[0].mem_percent(1000), Some(50.0));
        assert_eq!(groups[1].mem_percent(1000), Some(9.0));
    }

    #[tokio::test]
    async fn stores_and_buckets_container_rows() {
        let path = std::env::temp_dir()
            .join(format!("containers-{}.duckdb", std::process::id()));
        let analytics = Analytics::open(&path).unwrap();
        analytics
            .run(|conn| {
                conn.execute_batch(include_str!(
                    "../../../daroyan-migration/duckdb/0017_container_states.sql"
                ))?;
                let mut rows =
                    to_container_rows("srv_1", 1_000, &[container("a-1", "a", 10, None)]);
                rows.extend(to_container_rows(
                    "srv_1",
                    11_000,
                    &[container("a-1", "a", 30, None)],
                ));
                append_containers(conn, &rows)
            })
            .unwrap();

        let server_id = ServerId::from("srv_1");
        let points = list_container_points(&analytics, &server_id, 0, 60_000)
            .await
            .unwrap();
        assert_eq!(points.len(), 1);
        assert_eq!(points[0].group, "a");
        assert!((points[0].mem_used - 20.0).abs() < f64::EPSILON);

        let values =
            aggregate_container_metric(&analytics, "max(mem_used)".to_string(), 0)
                .await
                .unwrap();
        assert_eq!(values["srv_1"], [("a".to_string(), 30.0)]);

        drop(analytics);
        let _ = std::fs::remove_file(&path);
    }
}
