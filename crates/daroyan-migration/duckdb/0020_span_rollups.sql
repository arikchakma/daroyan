CREATE TABLE span_rollups (
    minute BIGINT NOT NULL,
    service VARCHAR NOT NULL,
    kind VARCHAR NOT NULL,
    target VARCHAR NOT NULL,
    system VARCHAR NOT NULL,
    bucket UTINYINT NOT NULL,
    requests BIGINT NOT NULL,
    errors BIGINT NOT NULL,
    duration_us BIGINT NOT NULL,
    ingested_at BIGINT NOT NULL,
    PRIMARY KEY (minute, service, kind, target, system, bucket)
);
