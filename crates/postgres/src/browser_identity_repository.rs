//! Validated, immutable browser login and session evidence.

use std::{error::Error, fmt};

use fleetiq_domain::{ActorId, ExternalIdentity, UnixTimeMillis};

mod repository;

pub use repository::PostgresBrowserIdentityRepository;

/// Explains why browser authentication evidence cannot be constructed.
///
/// Diagnostics contain only the affected field and its expected format.
#[derive(Debug)]
pub struct BrowserEvidenceError {
    field: &'static str,
    requirement: &'static str,
}

impl fmt::Display for BrowserEvidenceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} {}", self.field, self.requirement)
    }
}

impl Error for BrowserEvidenceError {}

fn validate_digest(value: &str, field: &'static str) -> Result<(), BrowserEvidenceError> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(BrowserEvidenceError {
            field,
            requirement: "must be a 64-character lowercase hexadecimal digest",
        });
    }
    Ok(())
}

fn validate_expiry(value: UnixTimeMillis, field: &'static str) -> Result<(), BrowserEvidenceError> {
    if value.get() <= 0 {
        return Err(BrowserEvidenceError {
            field,
            requirement: "must be a positive Unix millisecond deadline",
        });
    }
    Ok(())
}

/// Server-owned evidence required to complete one browser-bound OIDC login.
///
/// Only hashes of the browser's state and binding credentials are stored. The
/// PKCE verifier remains backend-only during token exchange. State and nonce
/// are provider authorization parameters carried in the redirect; authentication
/// material must never enter routine diagnostics.
#[derive(Clone, Eq, PartialEq)]
pub struct BrowserLoginAttempt {
    /// Lowercase hexadecimal SHA-256 digest of the OIDC state credential.
    state_digest: String,
    /// Stable SHA-256 binding of trusted issuer, client, and authority configuration.
    ///
    /// The callback rejects attempts created under a different trust domain.
    provider_digest: String,
    /// Lowercase hexadecimal SHA-256 digest of the browser binding cookie.
    browser_digest: String,
    /// Server-held RFC 7636 verifier, consumed once during token exchange.
    pkce_verifier: String,
    /// OIDC nonce correlated with the redirect and verified identity token.
    nonce: String,
    /// Exclusive login completion deadline in Unix milliseconds.
    expires_at: UnixTimeMillis,
}

impl BrowserLoginAttempt {
    /// Constructs browser-bound login evidence from its persisted representation.
    ///
    /// # Errors
    ///
    /// Returns [`BrowserEvidenceError`] unless each digest is 64 lowercase hex
    /// characters, the verifier is 43–128 unreserved ASCII characters, the
    /// nonce contains 16–256 characters from the unpadded base64url alphabet,
    /// and the deadline is positive.
    pub fn try_new(
        state_digest: String,
        provider_digest: String,
        browser_digest: String,
        pkce_verifier: String,
        nonce: String,
        expires_at: UnixTimeMillis,
    ) -> Result<Self, BrowserEvidenceError> {
        validate_digest(
            &state_digest,
            "identity.browser_login_attempts.state_digest",
        )?;
        validate_digest(
            &provider_digest,
            "identity.browser_login_attempts.provider_digest",
        )?;
        validate_digest(
            &browser_digest,
            "identity.browser_login_attempts.browser_digest",
        )?;
        if !(43..=128).contains(&pkce_verifier.len())
            || !pkce_verifier.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'~' | b'-')
            })
        {
            return Err(BrowserEvidenceError {
                field: "identity.browser_login_attempts.pkce_verifier",
                requirement: "must contain 43 to 128 unreserved ASCII characters",
            });
        }
        if !(16..=256).contains(&nonce.len())
            || !nonce
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err(BrowserEvidenceError {
                field: "identity.browser_login_attempts.nonce",
                requirement: "must contain 16 to 256 base64url characters",
            });
        }
        validate_expiry(expires_at, "identity.browser_login_attempts.expires_at_ms")?;
        Ok(Self {
            state_digest,
            provider_digest,
            browser_digest,
            pkce_verifier,
            nonce,
            expires_at,
        })
    }

    /// Returns the issuer, client, and authority binding used to initiate login.
    pub fn provider_digest(&self) -> &str {
        &self.provider_digest
    }

    /// Borrows the backend-only PKCE verifier for token exchange.
    pub fn pkce_verifier(&self) -> &str {
        &self.pkce_verifier
    }

    /// Borrows the nonce for verification against the provider identity token.
    pub fn nonce(&self) -> &str {
        &self.nonce
    }
}

impl fmt::Debug for BrowserLoginAttempt {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BrowserLoginAttempt")
            .field("credentials", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// Immutable server session issued after a trusted operator sign-in.
///
/// A session captures authentication evidence, never tenant authorization.
/// Consumers must re-resolve the external identity to the same active actor
/// and enforce current grants on every protected request. No provider tokens
/// or raw session cookie credentials are persisted.
#[derive(Clone, Eq, PartialEq)]
pub struct BrowserSession {
    /// Lowercase hexadecimal SHA-256 digest of the opaque session credential.
    credential_digest: String,
    /// Stable SHA-256 binding of trusted issuer, client, and authority configuration.
    ///
    /// Consumers reject sessions when this trust domain changes. Client secrets
    /// are excluded so ordinary secret rotation preserves valid sessions.
    provider_digest: String,
    /// Exact authenticated authority and provider subject.
    identity: ExternalIdentity,
    /// Actor to which the verified identity resolved when this session began.
    actor_id: ActorId,
    /// Exclusive session authentication deadline in Unix milliseconds.
    expires_at: UnixTimeMillis,
}

impl BrowserSession {
    /// Constructs session evidence for a resolved actor and verified external identity.
    ///
    /// # Errors
    ///
    /// Returns [`BrowserEvidenceError`] unless both digests are 64 lowercase hex
    /// characters and the deadline is positive.
    ///
    /// # Examples
    ///
    /// ```
    /// use fleetiq_domain::{
    ///     ActorId, ExternalIdentity, ExternalIdentitySubject, IdentityAuthorityId, UnixTimeMillis,
    /// };
    /// use fleetiq_postgres::BrowserSession;
    ///
    /// let identity = ExternalIdentity::new(
    ///     IdentityAuthorityId::new("workforce")?,
    ///     ExternalIdentitySubject::new("operator-27")?,
    /// );
    /// let expires_at = UnixTimeMillis::new(1_800_000_000_000);
    /// let session = BrowserSession::try_new(
    ///     "a".repeat(64),
    ///     "b".repeat(64),
    ///     identity,
    ///     ActorId::new("operator-27")?,
    ///     expires_at,
    /// )?;
    /// assert_eq!(session.expires_at(), expires_at);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn try_new(
        credential_digest: String,
        provider_digest: String,
        identity: ExternalIdentity,
        actor_id: ActorId,
        expires_at: UnixTimeMillis,
    ) -> Result<Self, BrowserEvidenceError> {
        validate_digest(
            &credential_digest,
            "identity.browser_sessions.credential_digest",
        )?;
        validate_digest(
            &provider_digest,
            "identity.browser_sessions.provider_digest",
        )?;
        validate_expiry(expires_at, "identity.browser_sessions.expires_at_ms")?;
        Ok(Self {
            credential_digest,
            provider_digest,
            identity,
            actor_id,
            expires_at,
        })
    }

    /// Returns the issuer, client, and authority binding captured at sign-in.
    pub fn provider_digest(&self) -> &str {
        &self.provider_digest
    }

    /// Returns the verified external identity to re-resolve for authentication.
    pub const fn identity(&self) -> &ExternalIdentity {
        &self.identity
    }

    /// Returns the actor to which the external identity resolved at sign-in.
    pub const fn actor_id(&self) -> &ActorId {
        &self.actor_id
    }

    /// Returns the exclusive session authentication deadline in Unix milliseconds.
    pub const fn expires_at(&self) -> UnixTimeMillis {
        self.expires_at
    }
}

impl fmt::Debug for BrowserSession {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BrowserSession")
            .field("authentication", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}
