use std::collections::BTreeMap;
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use futures_util::{StreamExt, TryStreamExt, stream};
use object_store::ObjectStoreExt;
use object_store::path::Path;

use crate::analytics::archive::DAY_MS;
use crate::analytics::archive::tables::{
    TABLES, Table, TableFiles, first_ingested, merge_files, read_table_watermarks,
    restore_tables, stage_table, write_table_watermark,
};
use crate::analytics::{Analytics, Purge};
use crate::archive::{Archive, EXPORT_SETTLE_MS, Export, reset_dir};
use crate::error::{Error, Result};

const TABLE_ROOT: &str = "tables/v1";
const SNAPSHOT: &str = "snapshot.parquet";
const DOWNLOADS: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableFile {
    pub path: Path,
    pub from: i64,
    pub until: i64,
}

impl TableFile {
    fn parse(path: Path) -> Option<Self> {
        let name = path.filename()?.strip_suffix(".parquet")?;
        let (from, until) = name.rsplit_once('-')?;
        let (from, until) = (from.parse().ok()?, until.parse().ok()?);

        (from < until).then_some(Self { path, from, until })
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Chain {
    pub kept: Vec<TableFile>,
    pub superseded: Vec<TableFile>,
}

impl Chain {
    pub fn plan(mut files: Vec<TableFile>) -> Self {
        files.sort_by(|a, b| a.from.cmp(&b.from).then(b.until.cmp(&a.until)));

        let mut chain = Self::default();
        let mut covered = i64::MIN;
        for file in files {
            if file.until <= covered {
                chain.superseded.push(file);
                continue;
            }
            if file.from < covered {
                tracing::warn!(path = %file.path, "an archived table file overlaps the one before it");
            }

            covered = file.until;
            chain.kept.push(file);
        }

        chain
    }

    pub fn until(&self) -> Option<i64> {
        self.kept.last().map(|file| file.until)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TableTidy {
    pub merged: usize,
    pub expired: usize,
    pub deleted: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TableRestore {
    pub tables: usize,
    pub files: usize,
}

impl Archive {
    fn table_dir(&self, table: Table) -> Path {
        self.object_path(&format!("{TABLE_ROOT}/{}", table.name))
    }

    fn table_file_path(&self, table: Table, from: i64, until: i64) -> Path {
        let day = DateTime::<Utc>::from_timestamp_millis(until)
            .unwrap_or_default()
            .format("%Y-%m-%d");

        self.object_path(&format!(
            "{TABLE_ROOT}/{}/dt={day}/{from}-{until}.parquet",
            table.name
        ))
    }

    fn snapshot_path(&self, table: Table) -> Path {
        self.object_path(&format!("{TABLE_ROOT}/{}/{SNAPSHOT}", table.name))
    }

    async fn list_table_files(&self, table: Table) -> Result<Vec<TableFile>> {
        let snapshot = self.snapshot_path(table);

        Ok(self
            .store
            .list(Some(&self.table_dir(table)))
            .try_filter_map(|object| {
                let file = (object.location != snapshot)
                    .then(|| TableFile::parse(object.location))
                    .flatten();
                std::future::ready(Ok(file))
            })
            .try_collect()
            .await?)
    }

    pub async fn export_tables(&self, analytics: &Analytics) -> Result<Export> {
        let staging = reset_dir(self.work_dir.join("tables")).await?;
        let until = Utc::now().timestamp_millis() - EXPORT_SETTLE_MS;
        let watermarks = analytics.read(read_table_watermarks).await?;

        let mut export = Export::default();
        let mut failed = None;
        for table in TABLES {
            let watermark = watermarks.get(table.name).copied();
            let exported = if table.is_snapshot() {
                self.export_snapshot(analytics, table, &staging).await
            } else {
                self.export_rows(analytics, table, watermark, until, &staging).await
            };

            match exported {
                Ok(done) => export += done,
                Err(error) => {
                    tracing::error!(%error, table = table.name, "archive a table");
                    failed.get_or_insert(error);
                }
            }
        }

        tokio::fs::remove_dir_all(&staging).await.ok();

        match failed {
            Some(error) => Err(error),
            None => Ok(export),
        }
    }

    async fn export_rows(
        &self,
        analytics: &Analytics,
        table: Table,
        watermark: Option<i64>,
        until: i64,
        staging: &std::path::Path,
    ) -> Result<Export> {
        let mut export = Export::default();
        let mut after = watermark;
        while let Some(first) = analytics
            .read(move |conn| first_ingested(conn, table, after, until))
            .await?
        {
            let from = after.unwrap_or(first - 1);
            let end = until.min(to_day_end(first));
            let path = self.table_file_path(table, from, end);
            export += self
                .export_file(analytics, table, (from, end), &path, staging)
                .await?;

            analytics
                .write(move |conn| write_table_watermark(conn, table, end))
                .await?;
            after = Some(end);
        }

        Ok(export)
    }

    async fn export_snapshot(
        &self,
        analytics: &Analytics,
        table: Table,
        staging: &std::path::Path,
    ) -> Result<Export> {
        let path = self.snapshot_path(table);

        self.export_file(analytics, table, (0, 0), &path, staging).await
    }

    async fn export_file(
        &self,
        analytics: &Analytics,
        table: Table,
        (from, until): (i64, i64),
        path: &Path,
        staging: &std::path::Path,
    ) -> Result<Export> {
        let local = staging.join(format!("{}.parquet", table.name));
        let target = local.clone();
        let rows = analytics
            .read(move |conn| stage_table(conn, table, from, until, &target))
            .await?;

        let bytes = self.upload_file(&local, path).await;
        tokio::fs::remove_file(&local).await.ok();

        Ok(Export {
            files: 1,
            rows: i64::try_from(rows).unwrap_or(i64::MAX),
            bytes: bytes?,
        })
    }

    pub async fn tidy_tables(
        &self,
        analytics: &Analytics,
        purge: Purge,
    ) -> Result<TableTidy> {
        let staging = reset_dir(self.work_dir.join("table-upkeep")).await?;
        let today = purge.now_ms.div_euclid(DAY_MS);

        let mut tidy = TableTidy::default();
        let mut failed = None;
        for table in TABLES.into_iter().filter(|table| !table.is_snapshot()) {
            let tidied = self.tidy_table(analytics, table, purge, today, &staging).await;
            match tidied {
                Ok(done) => {
                    tidy.merged += done.merged;
                    tidy.expired += done.expired;
                    tidy.deleted += done.deleted;
                }
                Err(error) => {
                    tracing::error!(%error, table = table.name, "tidy an archived table");
                    failed.get_or_insert(error);
                }
            }
        }

        tokio::fs::remove_dir_all(&staging).await.ok();

        match failed {
            Some(error) => Err(error),
            None => Ok(tidy),
        }
    }

    async fn tidy_table(
        &self,
        analytics: &Analytics,
        table: Table,
        purge: Purge,
        today: i64,
        staging: &std::path::Path,
    ) -> Result<TableTidy> {
        let Chain { kept, superseded } = Chain::plan(self.list_table_files(table).await?);
        let cutoff = table.cutoff_ms(&purge);
        let (expired, live): (Vec<TableFile>, Vec<TableFile>) =
            kept.into_iter().partition(|file| file.until < cutoff);

        let mut tidy = TableTidy {
            deleted: self.delete_files(&superseded).await?,
            expired: self.delete_files(&expired).await?,
            ..TableTidy::default()
        };

        let mut days: BTreeMap<i64, Vec<TableFile>> = BTreeMap::new();
        for file in live.into_iter().filter(|file| file.until.div_euclid(DAY_MS) < today)
        {
            days.entry(file.until.div_euclid(DAY_MS)).or_default().push(file);
        }

        for files in days.into_values().filter(|files| files.len() > 1) {
            self.merge_day(analytics, table, &files, staging).await?;
            tidy.merged += files.len();
        }

        Ok(tidy)
    }

    async fn merge_day(
        &self,
        analytics: &Analytics,
        table: Table,
        files: &[TableFile],
        staging: &std::path::Path,
    ) -> Result<()> {
        let (Some(first), Some(last)) = (files.first(), files.last()) else {
            return Ok(());
        };

        let dir = reset_dir(staging.join(table.name)).await?;
        let locals = self.download_all(files, &dir).await?;

        let merged = dir.join("merged.parquet");
        let target = merged.clone();
        analytics
            .read(move |conn| merge_files(conn, &locals, &target))
            .await?;

        let path = self.table_file_path(table, first.from, last.until);
        self.upload_file(&merged, &path).await?;

        self.delete_files(files).await?;
        tokio::fs::remove_dir_all(&dir).await.ok();

        Ok(())
    }

    async fn delete_files(&self, files: &[TableFile]) -> Result<usize> {
        if files.is_empty() {
            return Ok(0);
        }

        let paths: Vec<_> = files.iter().map(|file| Ok(file.path.clone())).collect();
        self.store
            .delete_stream(stream::iter(paths).boxed())
            .try_collect::<Vec<_>>()
            .await?;

        Ok(files.len())
    }

    async fn download_all(
        &self,
        files: &[TableFile],
        dir: &std::path::Path,
    ) -> Result<Vec<PathBuf>> {
        let downloads: Vec<_> = files
            .iter()
            .enumerate()
            .map(|(index, file)| {
                let local = dir.join(format!("{index}.parquet"));
                async move {
                    self.download(&file.path, &local).await?;
                    Ok::<_, Error>(local)
                }
            })
            .collect();

        stream::iter(downloads).buffered(DOWNLOADS).try_collect().await
    }

    pub async fn restore_tables(&self, analytics: &Analytics) -> Result<TableRestore> {
        let watermarks = analytics.read(read_table_watermarks).await?;

        let mut behind = Vec::new();
        for table in TABLES.into_iter().filter(|table| !table.is_snapshot()) {
            let after = watermarks.get(table.name).copied();
            let chain = Chain::plan(self.list_table_files(table).await?);
            if chain.until() > after {
                behind.push((table, after, chain));
            }
        }

        if behind.is_empty() {
            return Ok(TableRestore::default());
        }

        let staging = reset_dir(self.work_dir.join("restore")).await?;
        let restored = match self.download_tables(behind, &staging).await {
            Ok(restored) => restored,
            Err(error) => {
                tokio::fs::remove_dir_all(&staging).await.ok();
                return Err(error);
            }
        };

        let done = TableRestore {
            tables: restored.iter().filter(|table| !table.files.is_empty()).count(),
            files: restored.iter().map(|table| table.files.len()).sum(),
        };
        let loaded = analytics.write(move |conn| restore_tables(conn, &restored)).await;

        tokio::fs::remove_dir_all(&staging).await.ok();
        loaded?;

        Ok(done)
    }

    async fn download_tables(
        &self,
        behind: Vec<(Table, Option<i64>, Chain)>,
        staging: &std::path::Path,
    ) -> Result<Vec<TableFiles>> {
        let mut restored = Vec::with_capacity(TABLES.len());
        for table in TABLES.into_iter().filter(|table| table.is_snapshot()) {
            let dir = reset_dir(staging.join(table.name)).await?;
            let path = self.snapshot_path(table);
            let files = match self.store.head(&path).await {
                Ok(_) => {
                    let local = dir.join(SNAPSHOT);
                    self.download(&path, &local).await?;
                    vec![local]
                }
                Err(object_store::Error::NotFound { .. }) => Vec::new(),
                Err(error) => return Err(error.into()),
            };

            restored.push(TableFiles { table, files, after: None, until: None });
        }

        for (table, after, chain) in behind {
            let dir = reset_dir(staging.join(table.name)).await?;
            let until = chain.until();
            let missing: Vec<TableFile> = chain
                .kept
                .into_iter()
                .filter(|file| Some(file.until) > after)
                .collect();
            let files = self.download_all(&missing, &dir).await?;

            restored.push(TableFiles { table, files, after, until });
        }

        Ok(restored)
    }
}

fn to_day_end(at: i64) -> i64 {
    (at.div_euclid(DAY_MS) + 1) * DAY_MS - 1
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use object_store::memory::InMemory;
    use object_store::path::Path;
    use object_store::{ObjectStore, ObjectStoreExt};

    use daroyan_migration::duckdb::run_migrations;
    use futures_util::TryStreamExt;

    use super::{Chain, TableFile};
    use crate::analytics::archive::DAY_MS;
    use crate::analytics::archive::tables::{
        Subject, TABLES, read_table_watermarks, record_deletion, stage_table,
        write_table_watermark,
    };
    use crate::analytics::{Analytics, Purge, Retention};
    use crate::archive::Archive;

    fn file(from: i64, until: i64) -> TableFile {
        TableFile {
            path: Path::from(format!("t/{from}-{until}.parquet")),
            from,
            until,
        }
    }

    #[test]
    fn keeps_the_longest_file_for_each_start() {
        let chain = Chain::plan(vec![
            file(20, 30),
            file(0, 10),
            file(10, 15),
            file(10, 20),
            file(0, 20),
            file(40, 50),
        ]);

        assert_eq!(chain.kept, [file(0, 20), file(20, 30), file(40, 50)]);
        assert_eq!(chain.superseded, [file(0, 10), file(10, 20), file(10, 15)]);
        assert_eq!(chain.until(), Some(50));
    }

    #[test]
    fn parses_file_names() {
        let parsed = TableFile::parse(Path::from(
            "p/tables/v1/spans/dt=2026-12-01/0-1764547200000.parquet",
        ));
        assert_eq!(
            parsed.map(|file| (file.from, file.until)),
            Some((0, 1_764_547_200_000))
        );
        assert!(
            TableFile::parse(Path::from("p/tables/v1/spans/snapshot.parquet")).is_none()
        );
    }

    fn open(dir: &std::path::Path) -> Analytics {
        std::fs::create_dir_all(dir).unwrap();
        let analytics = Analytics::open(&dir.join("daroyan.duckdb")).unwrap();
        analytics.run(run_migrations).unwrap();
        analytics
    }

    async fn list(store: &InMemory) -> Vec<String> {
        let mut paths: Vec<String> = store
            .list(None)
            .map_ok(|object| object.location.to_string())
            .try_collect()
            .await
            .unwrap();
        paths.sort();
        paths
    }

    #[tokio::test]
    async fn exports_tables_and_restores_them_into_an_empty_database() {
        let dir = std::env::temp_dir()
            .join(format!("daroyan-table-export-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();

        let source = open(&dir.join("source"));
        source
            .run(|conn| {
                conn.execute_batch(
                    "INSERT INTO server_events VALUES ('srv_1', 5, 'agent_started', '{}', 10), \
                                                      ('srv_2', 6, 'agent_started', '{}', 20); \
                     INSERT INTO access_sources VALUES ('srv_1', '10.0.0.1', 1, 2);",
                )
            })
            .unwrap();

        let store = Arc::new(InMemory::new());
        let archive = Archive::new(store.clone(), "prod", dir.join("work"));
        let export = archive.export_tables(&source).await.unwrap();
        assert_eq!(export.rows, 3);

        let paths = list(&store).await;
        assert!(
            paths
                .iter()
                .any(|path| path.starts_with("prod/tables/v1/server_events/dt="))
        );
        assert!(
            paths.contains(&"prod/tables/v1/access_sources/snapshot.parquet".to_string())
        );
        assert!(
            paths.contains(&"prod/tables/v1/metric_series/snapshot.parquet".to_string())
        );

        let again = archive.export_tables(&source).await.unwrap();
        assert_eq!(again.rows, 1);

        source
            .run(|conn| record_deletion(conn, Subject::Server, "srv_2", 30))
            .unwrap();
        archive.export_tables(&source).await.unwrap();

        let target = open(&dir.join("target"));
        let restored = archive.restore_tables(&target).await.unwrap();
        assert_eq!((restored.tables, restored.files), (4, 4));

        let events: Vec<String> = target
            .run(|conn| {
                conn.prepare("SELECT server_id FROM server_events")?
                    .query_map([], |row| row.get(0))?
                    .collect()
            })
            .unwrap();
        assert_eq!(events, ["srv_1"]);

        let skipped = archive.restore_tables(&target).await.unwrap();
        assert_eq!(skipped.files, 0);

        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn splits_exports_by_day_and_catches_up_a_database_that_is_behind() {
        let dir = std::env::temp_dir()
            .join(format!("daroyan-table-behind-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();

        let day = DAY_MS;
        let insert = |analytics: &Analytics, at: i64| {
            analytics
                .run(move |conn| {
                    conn.execute(
                        "INSERT INTO server_events VALUES ('srv_1', ?, 'agent_started', '{}', ?)",
                        [at, at],
                    )
                    .map(|_| ())
                })
                .unwrap();
        };

        let source = open(&dir.join("source"));
        insert(&source, day + 5);
        insert(&source, 3 * day + 5);

        let store = Arc::new(InMemory::new());
        let archive = Archive::new(store.clone(), "prod", dir.join("work"));
        archive.export_tables(&source).await.unwrap();

        let events: Vec<String> = list(&store)
            .await
            .into_iter()
            .filter(|path| path.contains("server_events"))
            .collect();
        assert_eq!(
            events,
            [
                format!(
                    "prod/tables/v1/server_events/dt=1970-01-02/{}-{}.parquet",
                    day + 4,
                    2 * day - 1
                ),
                format!(
                    "prod/tables/v1/server_events/dt=1970-01-04/{}-{}.parquet",
                    2 * day - 1,
                    4 * day - 1
                ),
            ]
        );

        let behind = open(&dir.join("behind"));
        insert(&behind, day + 5);
        behind
            .run(|conn| write_table_watermark(conn, TABLES[2], 2 * day - 1))
            .unwrap();
        insert(&behind, 5 * day);

        let restored = archive.restore_tables(&behind).await.unwrap();
        assert_eq!(restored.files, 1 + 3);

        let events: Vec<i64> = behind
            .run(|conn| {
                conn.prepare("SELECT occurred_at FROM server_events ORDER BY 1")?
                    .query_map([], |row| row.get(0))?
                    .collect()
            })
            .unwrap();
        assert_eq!(events, [day + 5, 3 * day + 5, 5 * day]);

        let watermarks = behind.read(read_table_watermarks).await.unwrap();
        assert_eq!(watermarks.get("server_events"), Some(&(4 * day - 1)));

        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn merges_old_hours_and_expires_files_past_retention() {
        let dir = std::env::temp_dir()
            .join(format!("daroyan-table-tidy-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();

        let analytics = open(&dir);
        let store = Arc::new(InMemory::new());
        let archive = Archive::new(store.clone(), "prod", dir.join("work"));
        let day = DAY_MS;

        for (from, until, at) in
            [(0, day / 2, 1), (day / 2, day / 2 + 10, 2), (day / 2 + 10, 40 * day, 3)]
        {
            analytics
                .run(|conn| {
                    conn.execute(
                        "INSERT INTO server_events VALUES ('srv_1', ?, 'agent_started', '{}', ?)",
                        [at, until],
                    )
                    .map(|_| ())
                })
                .unwrap();
            let local = dir.join(format!("{from}.parquet"));
            let target = local.clone();
            analytics
                .read(move |conn| stage_table(conn, TABLES[2], from, until, &target))
                .await
                .unwrap();
            archive
                .upload_file(&local, &archive.table_file_path(TABLES[2], from, until))
                .await
                .unwrap();
        }
        store
            .put(
                &Path::from("prod/tables/v1/server_events/dt=1970-01-01/0-100.parquet"),
                "old".into(),
            )
            .await
            .unwrap();

        let retention = Retention {
            days: 60,
            log_days: 7,
            archive_days: None,
            metric_days: 7,
            metric_rollup_days: 90,
        };
        let purge = Purge::at(41 * day, retention);
        let tidy = archive.tidy_tables(&analytics, purge).await.unwrap();
        assert_eq!((tidy.deleted, tidy.expired, tidy.merged), (1, 0, 2));

        let events: Vec<String> = list(&store)
            .await
            .into_iter()
            .filter(|path| path.contains("server_events"))
            .collect();
        assert_eq!(
            events,
            [
                format!(
                    "prod/tables/v1/server_events/dt=1970-01-01/0-{}.parquet",
                    day / 2 + 10
                ),
                format!(
                    "prod/tables/v1/server_events/dt=1970-02-10/{}-{}.parquet",
                    day / 2 + 10,
                    40 * day
                ),
            ]
        );

        let purge = Purge::at(100 * day, retention);
        let tidy = archive.tidy_tables(&analytics, purge).await.unwrap();
        assert_eq!(tidy.expired, 1);

        std::fs::remove_dir_all(dir).ok();
    }
}
