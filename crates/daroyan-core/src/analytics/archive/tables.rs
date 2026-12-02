use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use duckdb::{Connection, params};

use crate::analytics::Purge;
use crate::analytics::archive::{PARQUET_OPTIONS, quote_literal};

const WATERMARK_PREFIX: &str = "table_watermark:";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableKind {
    Rows { ingested: &'static str },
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
    const fn rows(name: &'static str, ingested: &'static str, kept: Kept) -> Self {
        Self {
            name,
            kind: TableKind::Rows { ingested },
            key: None,
            kept,
        }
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

pub const TABLES: [Table; 13] = [
    Table::rows("server_states", "ingested_at", Kept::Days),
    Table::rows("disk_states", "ingested_at", Kept::Days),
    Table::rows("server_events", "ingested_at", Kept::Days),
    Table::rows("spans", "received_at", Kept::Days),
    Table::rows("span_exceptions", "ingested_at", Kept::Days),
    Table::rows("uptime_results", "ingested_at", Kept::Uptime),
    Table::rows("cron_runs", "ingested_at", Kept::Uptime),
    Table::rows("metric_points", "ingested_at", Kept::Points),
    Table {
        key: Some("series_id, hour"),
        ..Table::rows("metric_rollups", "ingested_at", Kept::Rollups)
    },
    Table::snapshot("metric_series", "series_id", Kept::Rollups),
    Table::snapshot("log_volume", "minute, server_id, service, severity", Kept::Volume),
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

impl FromStr for Subject {
    type Err = String;

    fn from_str(kind: &str) -> Result<Self, Self::Err> {
        match kind {
            "server" => Ok(Self::Server),
            "check" => Ok(Self::Check),
            "cron" => Ok(Self::Cron),
            _ => Err(format!("unknown deleted subject: {kind}")),
        }
    }
}

#[derive(Debug)]
pub struct TableFiles {
    pub table: Table,
    pub files: Vec<PathBuf>,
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

pub fn list_deletions(conn: &Connection) -> duckdb::Result<Vec<(Subject, String)>> {
    let mut statement = conn
        .prepare("SELECT kind, subject_id FROM deleted_subjects ORDER BY deleted_at")?;
    let rows = statement
        .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;

    let mut deletions = Vec::new();
    for row in rows {
        let (kind, subject_id) = row?;
        match kind.parse() {
            Ok(subject) => deletions.push((subject, subject_id)),
            Err(error) => tracing::warn!(%error, "skip a deleted subject"),
        }
    }

    Ok(deletions)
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
        TableKind::Rows { ingested } => {
            format!(" WHERE {ingested} > {from} AND {ingested} <= {until}")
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

pub fn restore_tables(
    conn: &Connection,
    restored: &[TableFiles],
    apply_deletion: impl Fn(&Connection, Subject, &str) -> duckdb::Result<()>,
) -> duckdb::Result<()> {
    conn.execute_batch("BEGIN TRANSACTION")?;

    let loaded = load_tables(conn, restored, apply_deletion);
    if let Err(error) = loaded {
        conn.execute_batch("ROLLBACK").ok();
        return Err(error);
    }

    conn.execute_batch("COMMIT")
}

fn load_tables(
    conn: &Connection,
    restored: &[TableFiles],
    apply_deletion: impl Fn(&Connection, Subject, &str) -> duckdb::Result<()>,
) -> duckdb::Result<()> {
    for TableFiles { table, files, until } in restored {
        if !files.is_empty() {
            conn.execute(&to_restore_sql(*table, files), [])?;
        }
        if let Some(until) = until {
            write_table_watermark(conn, *table, *until)?;
        }
    }

    for (subject, subject_id) in list_deletions(conn)? {
        apply_deletion(conn, subject, &subject_id)?;
    }

    Ok(())
}

fn to_restore_sql(table: Table, files: &[PathBuf]) -> String {
    let name = table.name;
    let source = to_parquet_source(files);

    match (table.kind, table.key) {
        (TableKind::Rows { ingested }, Some(key)) => format!(
            "INSERT INTO {name} BY NAME SELECT * FROM {source} \
             ANTI JOIN {name} USING ({key}) \
             QUALIFY row_number() OVER (PARTITION BY {key} ORDER BY {ingested} DESC) = 1"
        ),
        (TableKind::Rows { ingested }, None) => format!(
            "INSERT INTO {name} BY NAME SELECT * FROM {source} \
             WHERE {ingested} < (SELECT coalesce(min({ingested}), 9223372036854775807) FROM {name})"
        ),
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
                until: (!table.is_snapshot()).then_some(100),
            });
        }

        let target = open();
        target
            .execute_batch(
                "INSERT INTO server_events VALUES ('srv_1', 50, 'agent_started', '{}', 15);",
            )
            .unwrap();
        restore_tables(&target, &restored, |conn, subject, subject_id| {
            assert_eq!(subject, Subject::Server);
            conn.execute("DELETE FROM server_events WHERE server_id = ?", [subject_id])
                .map(|_| ())
        })
        .unwrap();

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
