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
    accepted_sq bigint GENERATED ALWAYS AS (CASE WHEN NOT stored THEN sq END) STORED,
    first_disposition text GENERATED ALWAYS AS (
        CASE WHEN stored THEN 'stored' ELSE 'accepted' END
    ) STORED,
    PRIMARY KEY (ring, boot, sq),
    UNIQUE (ring, boot, accepted_sq)
);
CREATE TABLE bench.records (
    ordinal bigint GENERATED ALWAYS AS IDENTITY UNIQUE,
    ring text NOT NULL,
    boot bigint NOT NULL,
    sq bigint NOT NULL,
    frames jsonb NOT NULL,
    history boolean NOT NULL,
    qos smallint NOT NULL,
    reset_ring text CHECK (reset_ring IS NULL OR (ring = 'e' AND reset_ring IN ('t', 'e'))),
    PRIMARY KEY (ring, boot, sq),
    FOREIGN KEY (ring, boot, sq) REFERENCES bench.winners (ring, boot, accepted_sq)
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
        ('accepted', 'repeat', 'conflict', 'stored', 'unsupported')),
    first_disposition text GENERATED ALWAYS AS (
        CASE WHEN disposition IN ('accepted', 'stored') THEN disposition END
    ) STORED,
    UNIQUE (ring, boot, sq, first_disposition),
    FOREIGN KEY (ring, boot, sq) REFERENCES bench.winners
);
-- The reference below checks the outcome. A key cannot have both outcomes.
CREATE UNIQUE INDEX one_first_delivery ON bench.deliveries (ring, boot, sq)
    WHERE first_disposition IS NOT NULL;
-- Claim before writing evidence, but never commit a claim alone. A stored
-- recovery has no accepted_sq and must still have its original stored delivery.
ALTER TABLE bench.winners
    ADD CONSTRAINT winner_requires_record
        FOREIGN KEY (ring, boot, accepted_sq) REFERENCES bench.records
        DEFERRABLE INITIALLY DEFERRED,
    ADD CONSTRAINT winner_requires_delivery
        FOREIGN KEY (ring, boot, sq, first_disposition)
        REFERENCES bench.deliveries (ring, boot, sq, first_disposition)
        DEFERRABLE INITIALLY DEFERRED;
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
