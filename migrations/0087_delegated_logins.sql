-- Empty additive registry. Trigger installation briefly locks the two identity
-- tables. Disable delegated callers before rollback and retain closure evidence.
CREATE TABLE identity.delegated_logins (
    issuance BYTEA PRIMARY KEY CHECK (octet_length(issuance) = 32),
    closed BOOLEAN NOT NULL,
    session_digest BYTEA UNIQUE CHECK (octet_length(session_digest) = 32),
    trust_digest BYTEA CHECK (octet_length(trust_digest) = 32),
    issuer TEXT CHECK (char_length(issuer) BETWEEN 9 AND 2048),
    authority_id TEXT,
    subject TEXT,
    actor_id TEXT REFERENCES identity.actors (actor_id),
    roster_instance BYTEA CHECK (octet_length(roster_instance) = 32),
    eligibility_revision BIGINT CHECK (eligibility_revision > 0),
    issued_ms BIGINT CHECK (issued_ms > 0),
    expires_ms BIGINT CHECK (expires_ms > issued_ms AND expires_ms - issued_ms <= 300000),
    CHECK (
        num_nonnulls(session_digest, trust_digest, issuer, authority_id, subject,
            actor_id, roster_instance, eligibility_revision, issued_ms, expires_ms) = 10
        OR (closed AND session_digest IS NULL AND actor_id IS NULL))
);
COMMENT ON TABLE identity.delegated_logins IS 'Pilot v1 only. One binding per issuance or a terminal pre-registration tombstone. No tokens or grants.';

CREATE INDEX delegated_login_mapping ON identity.delegated_logins (authority_id, subject) WHERE NOT closed;
CREATE INDEX delegated_login_actor ON identity.delegated_logins (actor_id) WHERE NOT closed;

CREATE FUNCTION identity.close_mapping_logins()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    UPDATE identity.delegated_logins
    SET closed = TRUE
    WHERE authority_id = OLD.authority_id AND subject = OLD.subject AND NOT closed;

    RETURN NULL;
END;
$$;

CREATE TRIGGER close_mapping_logins
    AFTER DELETE OR UPDATE ON identity.external_actor_identities
    FOR EACH ROW
    EXECUTE FUNCTION identity.close_mapping_logins();

CREATE FUNCTION identity.close_suspended_logins()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    UPDATE identity.delegated_logins
    SET closed = TRUE
    WHERE actor_id = OLD.actor_id AND NOT closed;

    RETURN NULL;
END;
$$;

CREATE TRIGGER close_suspended_logins
    AFTER UPDATE OF is_active ON identity.actors
    FOR EACH ROW WHEN (OLD.is_active AND NOT NEW.is_active)
    EXECUTE FUNCTION identity.close_suspended_logins();
