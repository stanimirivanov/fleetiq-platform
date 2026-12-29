-- Only a newly created, disposable one-device database. No platform tables.
BEGIN;
CREATE ROLE :"role" LOGIN PASSWORD :'secret';
REVOKE ALL ON DATABASE :"role" FROM PUBLIC;
GRANT CONNECT ON DATABASE :"role" TO :"role";
CREATE SCHEMA bench;
CREATE TABLE bench.binding (digest text PRIMARY KEY);
INSERT INTO bench.binding VALUES (:'digest');
CREATE TABLE bench.connections (
    generation bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    started timestamptz NOT NULL DEFAULT clock_timestamp(),
    resumed boolean NOT NULL
);
CREATE TABLE bench.snapshots (
    ordinal bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    received_us bigint NOT NULL,
    observed timestamptz NOT NULL DEFAULT clock_timestamp(),
    kind text NOT NULL,
    payload bytea NOT NULL,
    stuck boolean NOT NULL,
    windows jsonb
);
-- The first committed form owns the key, even when no frames can be accepted.
CREATE TABLE bench.winners (
    ring text NOT NULL CHECK (ring IN ('t', 'e')),
    boot bigint NOT NULL,
    sq bigint NOT NULL,
    stable bytea NOT NULL,
    stored boolean NOT NULL,
    PRIMARY KEY (ring, boot, sq)
);
CREATE TABLE bench.records (
    ordinal bigint GENERATED ALWAYS AS IDENTITY UNIQUE,
    ring text NOT NULL,
    boot bigint NOT NULL,
    sq bigint NOT NULL,
    frames jsonb NOT NULL,
    history boolean NOT NULL,
    qos smallint NOT NULL,
    PRIMARY KEY (ring, boot, sq),
    FOREIGN KEY (ring, boot, sq) REFERENCES bench.winners
);
CREATE TABLE bench.deliveries (
    ordinal bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    received_us bigint NOT NULL,
    observed timestamptz NOT NULL DEFAULT clock_timestamp(),
    ring text, boot bigint, sq bigint,
    suffix text NOT NULL,
    qos smallint NOT NULL,
    payload bytea NOT NULL,
    disposition text NOT NULL CHECK (disposition IN
        ('accepted', 'repeat', 'conflict', 'stored', 'unsupported'))
);
CREATE TABLE bench.receipts (
    delivery bigint PRIMARY KEY REFERENCES bench.deliveries,
    confirmed timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX ON bench.deliveries (received_us) WHERE suffix = 'recover';
GRANT USAGE ON SCHEMA bench TO :"role";
GRANT SELECT ON ALL TABLES IN SCHEMA bench TO :"role";
GRANT INSERT ON bench.connections, bench.snapshots, bench.winners, bench.records,
    bench.deliveries, bench.receipts TO :"role";
COMMIT;
