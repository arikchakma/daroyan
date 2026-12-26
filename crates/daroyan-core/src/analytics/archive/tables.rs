use std::collections::HashMap;
use std::path::{Path, PathBuf};

use duckdb::{Connection, params};

use crate::analytics::archive::{PARQUET_OPTIONS, quote_literal};
use crate::analytics::{Purge, delete_recorded_subjects};

const WATERMARK_PREFIX: &str = "table_watermark:";
const NEWEST: i64 = i64::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableKind {
    Rows,
    Snapshot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kept {
    Days,
    Uptime,
    Points,
    Rollups,
    Volume,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Table {
    pub name: &'static str,
    pub kind: TableKind,
    pub key: Option<&'static str>,
    pub kept: Kept,
}

impl Table {
    const fn rows(name: &'static str, kept: Kept) -> Self {
        Self { name, kind: TableKind::Rows, key: None, kept }
    }

    const fn keyed_rows(name: &'static str, key: &'static str, kept: Kept) -> Self {
        Self { key: Some(key), ..Self::rows(name, kept) }
    }

    const fn snapshot(name: &'static str, key: &'static str, kept: Kept) -> Self {
        Self {
            name,
            kind: TableKind::Snapshot,
            key: Some(key),
            kept,
        }
    }

    pub fn is_snapshot(self) -> bool {
        self.kind == TableKind::Snapshot
    }

    pub fn cutoff_ms(self, purge: &Purge) -> i64 {
        match self.kept {
            Kept::Days => purge.cutoff_ms,
            Kept::Uptime => purge.uptime_cutoff_ms,
            Kept::Points => purge.point_cutoff_ms,
            Kept::Rollups => purge.rollup_cutoff_ms,
            Kept::Volume => purge.volume_cutoff_ms,
        }
    }

    fn watermark_name(self) -> String {
        format!("{WATERMARK_PREFIX}{}", self.name)
    }
}

pub const TABLES: [Table; 15] = [
    Table::rows("server_states", Kept::Days),
    Table::rows("disk_states", Kept::Days),
    Table::rows("server_events", Kept::Days),
    Table::rows("spans", Kept::Days),
    Table::rows("span_exceptions", Kept::Days),
    Table::rows("uptime_results", Kept::Uptime),
    Table::rows("cron_runs", Kept::Uptime),
    Table::rows("metric_points", Kept::Points),
    Table::keyed_rows("metric_rollups", "series_id, hour", Kept::Rollups),
    Table::keyed_rows("log_volume", "minute, server_id, service, severity", Kept::Volume),
    Table::rows("container_states", Kept::Days),
    Table::keyed_rows(
        "span_rollups",
        "minute, service, kind, target, system, bucket",
        Kept::Days,
    ),
    Table::snapshot("metric_series", "series_id", Kept::Rollups),
    Table::snapshot("access_sources", "server_id, ip", Kept::Days),
    Table::snapshot("deleted_subjects", "kind, subject_id", Kept::Rollups),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subject {
    Server,
    Check,
    Cron,
}

impl Subject {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Check => "check",
            Self::Cron => "cron",
        }
    }
}

#[derive(Debug)]
pub struct TableFiles {
    pub table: Table,
    pub files: Vec<PathBuf>,
    pub after: Option<i64>,
    pub until: Option<i64>,
}

pub fn record_deletion(
    conn: &Connection,
    subject: Subject,
    subject_id: &str,
    deleted_at: i64,
) -> duckdb::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO deleted_subjects (kind, subject_id, deleted_at) VALUES (?, ?, ?)",
        params![subject.as_str(), subject_id, deleted_at],
    )?;

    Ok(())
}

pub fn read_table_watermarks(conn: &Connection) -> duckdb::Result<HashMap<String, i64>> {
    let mut statement = conn.prepare(
        "SELECT substr(name, length(?) + 1), value FROM archive_state WHERE starts_with(name, ?)",
    )?;
    let rows = statement.query_map([WATERMARK_PREFIX, WATERMARK_PREFIX], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?;

    rows.collect()
}

pub fn first_ingested(
    conn: &Connection,
    table: Table,
    after: Option<i64>,
    until: i64,
) -> duckdb::Result<Option<i64>> {
    conn.query_row(
        &format!(
            "SELECT min(ingested_at) FROM {} WHERE ingested_at > ? AND ingested_at <= ?",
            table.name
        ),
        params![after.unwrap_or(i64::MIN), until],
        |row| row.get(0),
    )
}

pub fn write_table_watermark(
    conn: &Connection,
    table: Table,
    until: i64,
) -> duckdb::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO archive_state (name, value) VALUES (?, ?)",
        params![table.watermark_name(), until],
    )?;

    Ok(())
}

pub fn stage_table(
    conn: &Connection,
    table: Table,
    from: i64,
    until: i64,
    local: &Path,
) -> duckdb::Result<usize> {
    let filter = match table.kind {
        TableKind::Rows => {
            format!(" WHERE ingested_at > {from} AND ingested_at <= {until}")
        }
        TableKind::Snapshot => String::new(),
    };

    conn.execute(
        &format!(
            "COPY (SELECT * FROM {}{filter}) TO '{}' ({PARQUET_OPTIONS})",
            table.name,
            quote_literal(&local.to_string_lossy())
        ),
        [],
    )
}

pub fn merge_files(
    conn: &Connection,
    files: &[PathBuf],
    local: &Path,
) -> duckdb::Result<()> {
    conn.execute(
        &format!(
            "COPY (SELECT * FROM {}) TO '{}' ({PARQUET_OPTIONS})",
            to_parquet_source(files),
            quote_literal(&local.to_string_lossy())
        ),
        [],
    )?;

    Ok(())
}

pub fn restore_tables(conn: &Connection, restored: &[TableFiles]) -> duckdb::Result<()> {
    conn.execute_batch("BEGIN TRANSACTION")?;

    let loaded = load_tables(conn, restored);
    if let Err(error) = loaded {
        conn.execute_batch("ROLLBACK").ok();
        return Err(error);
    }

    conn.execute_batch("COMMIT")
}

fn load_tables(conn: &Connection, restored: &[TableFiles]) -> duckdb::Result<()> {
    for TableFiles { table, files, after, until } in restored {
        if !files.is_empty() {
            conn.execute(&to_restore_sql(*table, files, *after), [])?;
        }

        if let Some(until) = until {
            write_table_watermark(conn, *table, *until)?;
        }
    }

    delete_recorded_subjects(conn)
}

fn to_restore_sql(table: Table, files: &[PathBuf], after: Option<i64>) -> String {
    let name = table.name;
    let source = to_parquet_source(files);
    let newer = |column: &str| {
        after.map_or_else(|| "true".to_string(), |after| format!("{column} > {after}"))
    };

    match (table.kind, table.key) {
        (TableKind::Rows, Some(key)) => format!(
            "INSERT INTO {name} BY NAME SELECT archived.* FROM {source} AS archived \
             ANTI JOIN {name} USING ({key}) \
             WHERE {} \
             QUALIFY row_number() OVER (PARTITION BY {key} ORDER BY archived.ingested_at DESC) = 1",
            newer("archived.ingested_at")
        ),
        (TableKind::Rows, None) => {
            let newer = newer("ingested_at");
            format!(
                "INSERT INTO {name} BY NAME SELECT * FROM {source} \
                 WHERE {newer} AND ingested_at < \
                 (SELECT coalesce(min(ingested_at), {NEWEST}) FROM {name} WHERE {newer})"
            )
        }
        (TableKind::Snapshot, Some(key)) => format!(
            "INSERT INTO {name} BY NAME SELECT * FROM {source} ANTI JOIN {name} USING ({key})"
        ),
        (TableKind::Snapshot, None) => {
            format!("INSERT INTO {name} BY NAME SELECT * FROM {source}")
        }
    }
}

fn to_parquet_source(files: &[PathBuf]) -> String {
    let list = files
        .iter()
        .map(|file| format!("'{}'", quote_literal(&file.to_string_lossy())))
        .collect::<Vec<_>>()
        .join(", ");

    format!("read_parquet([{list}], union_by_name = true)")
}

#[cfg(test)]
mod tests {
    use std::fs;

    use daroyan_migration::duckdb::run_migrations;

    use super::*;

    fn open() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        run_migrations(&conn).unwrap();
        conn
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("daroyan-table-archive-{name}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap();

        dir
    }

    fn table(name: &str) -> Table {
        *TABLES.iter().find(|table| table.name == name).unwrap()
    }

    fn count(conn: &Connection, sql: &str) -> i64 {
        conn.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    #[test]
    fn stages_only_rows_in_the_window() {
        let dir = scratch("window");
        let conn = open();
        conn.execute_batch(
            "INSERT INTO server_events VALUES ('srv_1', 5, 'agent_started', '{}', 10), \
                                              ('srv_1', 6, 'agent_started', '{}', 20), \
                                              ('srv_1', 7, 'agent_started', '{}', 30);",
        )
        .unwrap();

        let local = dir.join("events.parquet");
        let rows = stage_table(&conn, table("server_events"), 10, 30, &local).unwrap();
        assert_eq!(rows, 2);

        let empty = dir.join("empty.parquet");
        assert_eq!(
            stage_table(&conn, table("server_events"), 30, 40, &empty).unwrap(),
            0
        );

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn restores_rows_snapshots_and_deletions() {
        let dir = scratch("restore");
        let source = open();
        source
            .execute_batch(
                "INSERT INTO server_events VALUES ('srv_1', 5, 'agent_started', '{}', 10), \
                                                  ('srv_2', 6, 'agent_started', '{}', 20); \
                 INSERT INTO access_sources VALUES ('srv_1', '10.0.0.1', 1, 2); \
                 INSERT INTO metric_rollups (series_id, hour, points, ingested_at) VALUES (1, 0, 1, 10), (1, 0, 2, 20); \
                 INSERT INTO deleted_subjects VALUES ('server', 'srv_2', 30);",
            )
            .unwrap();

        let mut restored = Vec::new();
        for name in
            ["server_events", "access_sources", "metric_rollups", "deleted_subjects"]
        {
            let table = table(name);
            let local = dir.join(format!("{name}.parquet"));
            stage_table(&source, table, 0, 100, &local).unwrap();
            restored.push(TableFiles {
                table,
                files: vec![local],
                after: None,
                until: (!table.is_snapshot()).then_some(100),
            });
        }

        let target = open();
        target
            .execute_batch(
                "INSERT INTO server_events VALUES ('srv_1', 50, 'agent_started', '{}', 15);",
            )
            .unwrap();
        restore_tables(&target, &restored).unwrap();

        assert_eq!(
            count(&target, "SELECT count(*) FROM server_events"),
            2,
            "keeps the newer local row and restores the older one, then drops srv_2"
        );
        assert_eq!(count(&target, "SELECT count(*) FROM access_sources"), 1);
        assert_eq!(count(&target, "SELECT points FROM metric_rollups"), 2);
        assert_eq!(
            read_table_watermarks(&target).unwrap().get("metric_rollups"),
            Some(&100)
        );
        assert!(!read_table_watermarks(&target).unwrap().contains_key("access_sources"));

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn restores_only_rows_after_the_local_watermark() {
        let dir = scratch("behind");
        let source = open();
        source
            .execute_batch(
                "INSERT INTO server_events VALUES ('srv_1', 5, 'agent_started', '{}', 10), \
                                                  ('srv_1', 6, 'agent_started', '{}', 20), \
                                                  ('srv_1', 7, 'agent_started', '{}', 30);",
            )
            .unwrap();

        let table = table("server_events");
        let local = dir.join("events.parquet");
        stage_table(&source, table, 0, 30, &local).unwrap();

        let target = open();
        target
            .execute_batch(
                "INSERT INTO server_events VALUES ('srv_1', 5, 'agent_started', '{}', 10), \
                                                  ('srv_1', 8, 'agent_started', '{}', 40);",
            )
            .unwrap();
        let restored = [TableFiles {
            table,
            files: vec![local],
            after: Some(10),
            until: Some(30),
        }];
        restore_tables(&target, &restored).unwrap();

        assert_eq!(
            count(&target, "SELECT sum(occurred_at) FROM server_events"),
            5 + 6 + 7 + 8
        );
        assert_eq!(
            read_table_watermarks(&target).unwrap().get("server_events"),
            Some(&30)
        );

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn merges_files_with_different_columns() {
        let dir = scratch("merge");
        let conn = open();
        let old = dir.join("old.parquet");
        let new = dir.join("new.parquet");
        conn.execute_batch(&format!(
            "COPY (SELECT 1 AS a) TO '{}' (FORMAT parquet); \
             COPY (SELECT 2 AS a, 'x' AS b) TO '{}' (FORMAT parquet);",
            old.display(),
            new.display()
        ))
        .unwrap();

        let merged = dir.join("merged.parquet");
        merge_files(&conn, &[old, new], &merged).unwrap();
        assert_eq!(
            count(
                &conn,
                &format!("SELECT count(b) FROM read_parquet('{}')", merged.display())
            ),
            1
        );

        fs::remove_dir_all(dir).ok();
    }
}
