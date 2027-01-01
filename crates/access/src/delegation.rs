//! Evidence shared by the trusted issuance adapter and the isolated reader.
//! No browser or tenant permission is accepted here.

use fleetiq_domain::{ActorId, ExternalIdentity, IdentityAuthorityId};
use std::{error::Error, future::Future};

/// Fixed pilot trust configuration. Changing any trust setting rotates the digest.
pub struct Profile {
    /// Exact configured delegated issuer.
    pub issuer: String,
    /// External identity namespace.
    pub authority: IdentityAuthorityId,
    /// Installation, issuer, client and recovery generation digest.
    pub trust: [u8; 32],
}

/// Signature-verified facts from the issuer adapter. Never deserialize from a request body.
#[derive(Clone)]
pub struct Claims {
    /// Exact issuer.
    pub issuer: String,
    /// Authorized confidential client.
    pub client: String,
    /// Complete audience list, retaining duplicates.
    pub audiences: Vec<String>,
    /// Complete delegated scope.
    pub scope: String,
    /// Authenticated authority and opaque subject.
    pub identity: ExternalIdentity,
    /// Digest of the broker login.
    pub session: [u8; 32],
    /// Domain-separated digest of issuer, client and unique issuance identifier.
    pub issuance: [u8; 32],
    /// Inclusive start in epoch milliseconds.
    pub issued_ms: i64,
    /// Exclusive deadline in epoch milliseconds.
    pub expires_ms: i64,
}

/// Independent authenticated observation for one broker login and issuance.
#[derive(Clone)]
pub struct Status {
    /// Subject whose eligibility was checked.
    pub identity: ExternalIdentity,
    /// Observed broker login digest.
    pub session: [u8; 32],
    /// Observed issuance digest.
    pub issuance: [u8; 32],
    /// Both the login and membership are current.
    pub eligible: bool,
    /// Monotonic roster revision for this subject.
    pub revision: i64,
    /// Roster incarnation, rotated after recovery.
    pub authority_instance: [u8; 32],
    /// Conservative time of observation including upstream lag and clock uncertainty.
    pub observed_ms: i64,
}

/// Checked facts for one registration or read decision.
pub struct Binding<'a> {
    claims: &'a Claims,
    status: &'a Status,
    profile: &'a Profile,
}

impl Profile {
    /// Enforces the exact pilot profile after cryptographic validation.
    /// Missing, stale or inconsistent status yields no evidence.
    pub fn verify<'a>(
        &'a self,
        c: &'a Claims,
        status: Option<&'a Status>,
        now_ms: i64,
    ) -> Option<Binding<'a>> {
        let s = status?;
        let lifetime = c.expires_ms.checked_sub(c.issued_ms)?;
        let age = now_ms.checked_sub(s.observed_ms)?;
        (self.issuer.starts_with("https://")
            && self.issuer.len() > 8
            && self.issuer.len() <= 2048
            && self.issuer == c.issuer
            && c.identity.authority_id() == &self.authority
            && c.client == "fleetiq-grafana-broker-pilot-01"
            && c.audiences == ["urn:fleetiq:delegated-history:pilot-01"]
            && c.scope == "fleetiq.history.read"
            && c.issued_ms > 0
            && (1..=300_000).contains(&lifetime)
            && c.issued_ms <= s.observed_ms
            && now_ms < c.expires_ms
            && (0..30_000).contains(&age)
            && s.eligible
            && s.revision > 0
            && s.identity == c.identity
            && s.issuance == c.issuance
            && s.session == c.session)
            .then_some(Binding {
                claims: c,
                status: s,
                profile: self,
            })
    }
}
impl Binding<'_> {
    /// Immutable verified issuance facts.
    pub const fn claims(&self) -> &Claims {
        self.claims
    }
    /// Independently checked status.
    pub const fn status(&self) -> &Status {
        self.status
    }
    /// Current trust generation.
    pub const fn profile(&self) -> &Profile {
        self.profile
    }
}

/// Durable issuance boundary. Only the issuer may register or close an issuance.
pub trait LoginRegistry: Send + Sync {
    /// Storage failures deny the operation.
    type Error: Error + Send + Sync + 'static;
    /// Register the current actor or confirm an identical open retry.
    /// # Errors
    /// Returns storage errors when durable registration cannot be confirmed.
    fn register(
        &self,
        binding: &Binding<'_>,
    ) -> impl Future<Output = Result<bool, Self::Error>> + Send;
    /// Resolve only a previously registered, matching and still active actor.
    /// # Errors
    /// Returns storage errors when the original binding cannot be checked.
    fn resolve(
        &self,
        binding: &Binding<'_>,
    ) -> impl Future<Output = Result<Option<ActorId>, Self::Error>> + Send;
    /// Permanently close this issuance, even when registration is still pending.
    /// # Errors
    /// Returns storage errors when closure cannot be confirmed.
    fn close(&self, issuance: &[u8; 32]) -> impl Future<Output = Result<(), Self::Error>> + Send;
}
impl std::fmt::Debug for Profile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Profile").finish_non_exhaustive()
    }
}
impl std::fmt::Debug for Claims {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Claims").finish_non_exhaustive()
    }
}
impl std::fmt::Debug for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Status").finish_non_exhaustive()
    }
}
impl std::fmt::Debug for Binding<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Binding").finish_non_exhaustive()
    }
}
