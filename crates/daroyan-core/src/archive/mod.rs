mod recover;
mod search;
mod tables;
mod upkeep;

use std::ops::AddAssign;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use object_store::aws::AmazonS3Builder;
use object_store::buffered::BufWriter;
use object_store::path::Path;
use object_store::{ObjectStore, ObjectStoreExt};
use tokio::io::AsyncWriteExt;
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

use crate::analytics::archive::export::stage_logs;
use crate::analytics::archive::{
    ArchivedFile, FileKind, FileMeta, HOUR_MS, StagedFile, record_files,
};
use crate::analytics::{Analytics, Purge, Retention};
use crate::config::ArchiveConfig;
use crate::error::Result;

pub use recover::Reconcile;
pub use search::{count_any_log_buckets, list_any_log_context, search_logs};
pub use tables::{TableRestore, TableTidy};
pub use upkeep::Upkeep;

pub const TENANT: &str = "default";
const EXPORT_INTERVAL: Duration = Duration::from_secs(60 * 60);
const EXPORT_SETTLE_MS: i64 = 60_000;
const UPKEEP_INTERVAL: Duration = Duration::from_secs(60 * 60);
const UPKEEP_DELAY: Duration = Duration::from_secs(10 * 60);
const CHECK_OBJECT: &str = ".daroyan-check";
const DEFAULT_RETENTION_DAYS: u32 = 90;
const DEFAULT_LOG_RETENTION_DAYS: u32 = 7;
const DEFAULT_CACHE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const RANGE_SECRET: &str = "daroyan_archive";

#[derive(Clone)]
pub struct Archive {
    store: Arc<dyn ObjectStore>,
    root: String,
    work_dir: PathBuf,
    retention_days: u32,
    log_retention_days: u32,
    cache_bytes: u64,
    range_bucket: Option<String>,
    last_error: Arc<Mutex<Option<String>>>,
    upkeep_error: Arc<Mutex<Option<String>>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Export {
    pub files: usize,
    pub rows: i64,
    pub bytes: u64,
}

impl AddAssign for Export {
    fn add_assign(&mut self, other: Self) {
        self.files += other.files;
        self.rows += other.rows;
        self.bytes += other.bytes;
    }
}

impl TryFrom<&ArchiveConfig> for Archive {
    type Error = object_store::Error;

    fn try_from(config: &ArchiveConfig) -> object_store::Result<Self> {
        rustls::crypto::ring::default_provider().install_default().ok();

        let mut builder = AmazonS3Builder::new()
            .with_bucket_name(&config.bucket)
            .with_region(&config.region);
        if let Some(endpoint) = &config.endpoint {
            builder = builder
                .with_endpoint(endpoint)
                .with_allow_http(endpoint.starts_with("http://"));
        }
        if let (Some(key_id), Some(secret)) =
            (&config.access_key_id, &config.secret_access_key)
        {
            builder = builder.with_access_key_id(key_id).with_secret_access_key(secret);
        }

        Ok(Self::new(
            Arc::new(builder.build()?),
            &config.prefix,
            config.cache_dir.clone(),
        )
        .with_retention_days(config.retention_days)
        .with_cache_bytes(config.cache_bytes))
    }
}

impl Archive {
    pub fn new(store: Arc<dyn ObjectStore>, prefix: &str, work_dir: PathBuf) -> Self {
        Self {
            store,
            root: prefix.trim_matches('/').to_string(),
            work_dir,
            retention_days: DEFAULT_RETENTION_DAYS,
            log_retention_days: DEFAULT_LOG_RETENTION_DAYS,
            cache_bytes: DEFAULT_CACHE_BYTES,
            range_bucket: None,
            last_error: Arc::default(),
            upkeep_error: Arc::default(),
        }
    }

    pub fn with_retention_days(mut self, retention_days: u32) -> Self {
        self.retention_days = retention_days;
        self
    }

    pub fn with_log_retention_days(mut self, log_retention_days: u32) -> Self {
        self.log_retention_days = log_retention_days;
        self
    }

    pub fn with_cache_bytes(mut self, cache_bytes: u64) -> Self {
        self.cache_bytes = cache_bytes;
        self
    }

    pub async fn with_range_reads(
        mut self,
        analytics: &Analytics,
        config: &ArchiveConfig,
    ) -> Self {
        let sql = create_range_secret(config);
        match analytics.write(move |conn| conn.execute_batch(&sql)).await {
            Ok(()) => self.range_bucket = Some(config.bucket.clone()),
            Err(error) => tracing::warn!(
                %error,
                "cannot read the archive with httpfs, so archived files are downloaded instead"
            ),
        }

        self
    }

    pub fn read_last_error(&self) -> Option<String> {
        self.last_error.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn remember_error(&self, error: Option<String>) {
        *self.last_error.lock().unwrap_or_else(PoisonError::into_inner) = error;
    }

    pub fn read_upkeep_error(&self) -> Option<String> {
        self.upkeep_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn remember_upkeep_error(&self, error: Option<String>) {
        *self.upkeep_error.lock().unwrap_or_else(PoisonError::into_inner) = error;
    }

    fn object_path(&self, relative: &str) -> Path {
        if self.root.is_empty() {
            return Path::from(relative);
        }

        Path::from(format!("{}/{relative}", self.root))
    }

    fn log_path(&self, file: &StagedFile) -> Path {
        let start = DateTime::<Utc>::from_timestamp_millis(file.hour * HOUR_MS)
            .unwrap_or_default();

        let day = start.format("%Y-%m-%d");

        match file.kind {
            FileKind::Hour => self.object_path(&format!(
                "logs/v1/tenant={TENANT}/dt={day}/hour={}/{}",
                start.format("%H"),
                file.name
            )),
            FileKind::Day => self
                .object_path(&format!("logs/v1/tenant={TENANT}/dt={day}/{}", file.name)),
        }
    }

    pub async fn check(&self) -> Result<()> {
        let path = self.object_path(CHECK_OBJECT);
        self.store.put(&path, "ok".into()).await?;
        self.store.delete(&path).await?;

        Ok(())
    }

    pub async fn export_logs(&self, analytics: &Analytics) -> Result<Export> {
        let staging = reset_dir(self.work_dir.join("export")).await?;
        let dir = staging.clone();
        let until = Utc::now().timestamp_millis() - EXPORT_SETTLE_MS;
        let staged = analytics.read(move |conn| stage_logs(conn, &dir, until)).await?;

        let created_at = Utc::now().timestamp_millis();
        let mut archived = Vec::with_capacity(staged.files.len());
        let mut uploaded = Ok(());
        for file in staged.files {
            uploaded =
                self.publish(file, created_at).await.map(|file| archived.push(file));
            if uploaded.is_err() {
                break;
            }
        }
        tokio::fs::remove_dir_all(&staging).await.ok();
        uploaded?;

        let export = Export {
            files: archived.len(),
            rows: archived.iter().map(|archived| archived.meta.rows).sum(),
            bytes: archived.iter().map(|archived| archived.meta.bytes).sum(),
        };
        let until = staged.until;
        analytics
            .write(move |conn| record_files(conn, &archived, TENANT, until))
            .await?;

        Ok(export)
    }

    async fn publish(&self, file: StagedFile, created_at: i64) -> Result<ArchivedFile> {
        let (path, bytes) = self.upload(&file).await?;
        let archived = ArchivedFile {
            path: path.to_string(),
            meta: FileMeta::new(file, bytes, created_at),
        };
        self.write_meta(&archived.path, &archived.meta).await?;

        Ok(archived)
    }

    async fn upload(&self, file: &StagedFile) -> Result<(Path, u64)> {
        let path = self.log_path(file);
        let bytes = self.upload_file(&file.local, &path).await?;

        Ok((path, bytes))
    }

    async fn upload_file(&self, local: &std::path::Path, path: &Path) -> Result<u64> {
        let mut source = tokio::fs::File::open(local).await?;
        let bytes = source.metadata().await?.len();

        let mut writer = BufWriter::new(Arc::clone(&self.store), path.clone());
        let copied = tokio::io::copy(&mut source, &mut writer).await;
        let finished = match copied {
            Ok(_) => writer.shutdown().await,
            Err(error) => Err(error),
        };
        if let Err(error) = finished {
            writer.abort().await.ok();
            return Err(error.into());
        }

        Ok(bytes)
    }

    async fn download(&self, path: &Path, local: &std::path::Path) -> Result<()> {
        let mut stream = self.store.get(path).await?.into_stream();
        let mut file = tokio::fs::File::create(local).await?;
        while let Some(chunk) = stream.try_next().await? {
            file.write_all(&chunk).await?;
        }
        file.flush().await?;

        Ok(())
    }
}

fn create_range_secret(config: &ArchiveConfig) -> String {
    let quote = |text: &str| text.replace('\'', "''");
    let mut options = vec![
        "TYPE s3".to_string(),
        "URL_STYLE 'path'".to_string(),
        format!("REGION '{}'", quote(&config.region)),
        format!("SCOPE 's3://{}'", quote(&config.bucket)),
    ];
    if let (Some(key_id), Some(secret)) =
        (&config.access_key_id, &config.secret_access_key)
    {
        options.push(format!("KEY_ID '{}'", quote(key_id)));
        options.push(format!("SECRET '{}'", quote(secret)));
    }
    if let Some(endpoint) = &config.endpoint {
        let host = endpoint
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_end_matches('/');
        options.push(format!("ENDPOINT '{}'", quote(host)));
        options.push(format!("USE_SSL {}", !endpoint.starts_with("http://")));
    }

    format!(
        "INSTALL httpfs; LOAD httpfs; CREATE OR REPLACE SECRET {RANGE_SECRET} ({})",
        options.join(", ")
    )
}

fn meta_path(path: &str) -> String {
    format!("{path}.json")
}

async fn reset_dir(dir: PathBuf) -> Result<PathBuf> {
    tokio::fs::remove_dir_all(&dir).await.ok();
    tokio::fs::create_dir_all(&dir).await?;

    Ok(dir)
}

impl Archive {
    async fn catch_up(&self, analytics: &Analytics) -> Result<()> {
        let done = self.reconcile(analytics).await?;
        if !done.is_empty() {
            tracing::info!(
                adopted = done.adopted,
                superseded = done.superseded,
                described = done.described,
                "matched the archive file list to the bucket"
            );
        }

        Ok(())
    }

    async fn run_export(&self, analytics: &Analytics, tables_ready: &mut bool) {
        let exported = async {
            self.catch_up(analytics).await?;
            self.export_logs(analytics).await
        };
        let logs = exported.await;
        match &logs {
            Ok(done) => tracing::info!(
                files = done.files,
                rows = done.rows,
                bytes = done.bytes,
                "archived logs"
            ),
            Err(error) => tracing::error!(%error, "archive logs"),
        }

        let tables = self.run_table_export(analytics, tables_ready).await;
        let error = logs.err().or(tables.err()).map(|error| error.to_string());
        self.remember_error(error);
    }

    async fn run_table_export(
        &self,
        analytics: &Analytics,
        tables_ready: &mut bool,
    ) -> Result<()> {
        if !*tables_ready {
            let restored = self.restore_tables(analytics).await.inspect_err(|error| {
                tracing::error!(%error, "restore tables from the archive");
            })?;
            if restored.files > 0 {
                tracing::info!(
                    tables = restored.tables,
                    files = restored.files,
                    "restored tables from the archive"
                );
            }
            *tables_ready = true;
        }

        let done = self.export_tables(analytics).await?;
        tracing::info!(
            files = done.files,
            rows = done.rows,
            bytes = done.bytes,
            "archived tables"
        );

        Ok(())
    }

    async fn run_upkeep(&self, analytics: &Analytics, retention: Retention) {
        self.remember_upkeep_error(None);
        let tidied = async {
            self.catch_up(analytics).await?;
            self.tidy(analytics).await
        };

        match tidied.await {
            Ok(done) => tracing::info!(
                merged = done.merged,
                expired = done.expired,
                deleted = done.deleted,
                "tidied the log archive"
            ),
            Err(error) => {
                self.remember_upkeep_error(Some(error.to_string()));
                tracing::error!(%error, "tidy the log archive");
            }
        }

        let purge = Purge::at(Utc::now().timestamp_millis(), retention);
        match self.tidy_tables(analytics, purge).await {
            Ok(done) => tracing::info!(
                merged = done.merged,
                expired = done.expired,
                deleted = done.deleted,
                "tidied the table archive"
            ),
            Err(error) => {
                self.remember_upkeep_error(Some(error.to_string()));
                tracing::error!(%error, "tidy the table archive");
            }
        }
    }
}

pub fn spawn_archive_task(
    archive: Archive,
    analytics: Analytics,
    retention: Retention,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        if let Err(error) = archive.check().await {
            archive.remember_error(Some(error.to_string()));
            tracing::error!(
                %error,
                "cannot write to the archive bucket, check ARCHIVE_URL and its keys"
            );
        }

        let mut export = tokio::time::interval(EXPORT_INTERVAL);
        export.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut upkeep = tokio::time::interval_at(
            tokio::time::Instant::now() + UPKEEP_DELAY,
            UPKEEP_INTERVAL,
        );
        upkeep.set_missed_tick_behavior(MissedTickBehavior::Delay);

        let mut tables_ready = false;
        loop {
            tokio::select! {
                _ = export.tick() => archive.run_export(&analytics, &mut tables_ready).await,
                _ = upkeep.tick() => archive.run_upkeep(&analytics, retention).await,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use futures_util::TryStreamExt;
    use object_store::ObjectStore;
    use object_store::memory::InMemory;

    use super::Archive;
    use crate::analytics::Analytics;
    use crate::analytics::archive::create_log_tables;

    #[tokio::test]
    async fn uploads_hourly_files_and_records_them() {
        let dir = std::env::temp_dir()
            .join(format!("daroyan-archive-upload-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let analytics = Analytics::open(&dir.join("daroyan.duckdb")).unwrap();
        analytics
            .run(|conn| {
                create_log_tables(conn)?;
                conn.execute_batch(
                    "INSERT INTO log_lines (server_id, logged_at, service, stream, severity, message, attributes, ingested_at) \
                     VALUES ('srv_1', 1794002400000, 'api', 'otlp', 9, 'done', '{\"user.id\":\"u_1\"}', 1), \
                            ('srv_1', 1794006000000, 'api', 'otlp', 9, 'done', NULL, 1);",
                )
            })
            .unwrap();

        let store = Arc::new(InMemory::new());
        let archive = Archive::new(store.clone(), "/prod/", dir.join("work"));
        archive.check().await.unwrap();

        let export = archive.export_logs(&analytics).await.unwrap();
        assert_eq!((export.files, export.rows), (2, 2));
        assert!(export.bytes > 0);
        assert!(!dir.join("work").join("export").exists());

        let mut paths: Vec<String> = store
            .list(None)
            .map_ok(|meta| meta.location.to_string())
            .try_filter(|path| std::future::ready(!path.ends_with(".json")))
            .try_collect()
            .await
            .unwrap();
        paths.sort();
        assert_eq!(paths.len(), 2);
        assert!(
            paths[0].starts_with("prod/logs/v1/tenant=default/dt=2026-11-06/hour=22/"),
            "{paths:?}"
        );
        assert!(
            paths[1].starts_with("prod/logs/v1/tenant=default/dt=2026-11-06/hour=23/")
        );

        let recorded: Vec<String> = analytics
            .run(|conn| {
                conn.prepare("SELECT path FROM archive_files ORDER BY path")?
                    .query_map([], |row| row.get(0))?
                    .collect()
            })
            .unwrap();
        assert_eq!(recorded, paths);

        let again = archive.export_logs(&analytics).await.unwrap();
        assert_eq!(again.files, 0);

        std::fs::remove_dir_all(dir).ok();
    }
}
