CREATE TABLE container_states (
    server_id VARCHAR NOT NULL,
    taken_at BIGINT NOT NULL,
    container_group VARCHAR NOT NULL,
    cpu DOUBLE NOT NULL,
    mem_used UBIGINT NOT NULL,
    mem_limit UBIGINT,
    ingested_at BIGINT
)
