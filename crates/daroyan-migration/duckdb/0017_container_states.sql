CREATE TABLE container_states (
    server_id VARCHAR NOT NULL,
    taken_at BIGINT NOT NULL,
    container_group VARCHAR NOT NULL,
    names VARCHAR NOT NULL,
    source VARCHAR,
    count UINTEGER NOT NULL,
    cpu DOUBLE NOT NULL,
    mem_used UBIGINT NOT NULL,
    mem_limit UBIGINT,
    net_in_speed UBIGINT,
    net_out_speed UBIGINT,
    read_speed UBIGINT,
    write_speed UBIGINT
)
