ALTER TABLE server_states ADD COLUMN ingested_at BIGINT;
ALTER TABLE disk_states ADD COLUMN ingested_at BIGINT;
ALTER TABLE server_events ADD COLUMN ingested_at BIGINT;
ALTER TABLE span_exceptions ADD COLUMN ingested_at BIGINT;
ALTER TABLE uptime_results ADD COLUMN ingested_at BIGINT;
ALTER TABLE cron_runs ADD COLUMN ingested_at BIGINT;
ALTER TABLE metric_points ADD COLUMN ingested_at BIGINT;
ALTER TABLE metric_rollups ADD COLUMN ingested_at BIGINT;

UPDATE server_states SET ingested_at = taken_at;
UPDATE disk_states SET ingested_at = taken_at;
UPDATE server_events SET ingested_at = occurred_at;
UPDATE span_exceptions SET ingested_at = occurred_at // 1000;
UPDATE uptime_results SET ingested_at = checked_at;
UPDATE cron_runs SET ingested_at = finished_at;
UPDATE metric_points SET ingested_at = taken_at;
UPDATE metric_rollups SET ingested_at = hour;

CREATE TABLE deleted_subjects (
    kind VARCHAR NOT NULL,
    subject_id VARCHAR NOT NULL,
    deleted_at BIGINT NOT NULL,
    PRIMARY KEY (kind, subject_id)
);
