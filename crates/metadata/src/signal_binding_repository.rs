use std::{error::Error, future::Future};

use fleetiq_domain::{
    AssetId, RecordRevision, SignalBinding, SignalBindingId, SignalSource, TenantId,
};

use crate::{InvalidMetadataPage, LookaheadRows, pagination::KeysetPage};

// Preserve the application-facing query name while semantic policy owns it.
pub use fleetiq_semantics::SignalBindingSnapshotQuery;

/// A bounded, exclusive-keyset request for a bitemporal binding snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SignalBindingSnapshotPageQuery {
    snapshot: SignalBindingSnapshotQuery,
    limit: u8,
    after: Option<SignalBindingId>,
}

impl SignalBindingSnapshotPageQuery {
    /// Maximum number of bindings returned by one page.
    pub const MAX_LIMIT: u8 = 100;

    /// Creates a page request with a limit between 1 and 100.
    ///
    /// # Errors
    ///
    /// Returns an error when the limit is outside the supported range.
    pub fn new(
        snapshot: SignalBindingSnapshotQuery,
        limit: u8,
        after: Option<SignalBindingId>,
    ) -> Result<Self, InvalidSignalBindingPageLimit> {
        if limit == 0 || limit > Self::MAX_LIMIT {
            return Err(InvalidSignalBindingPageLimit);
        }
        Ok(Self {
            snapshot,
            limit,
            after,
        })
    }

    /// Returns the explicit physical and recorded-time cutoffs.
    pub const fn snapshot(&self) -> SignalBindingSnapshotQuery {
        self.snapshot
    }

    /// Returns the maximum result count.
    pub const fn limit(&self) -> u8 {
        self.limit
    }

    /// Returns the exclusive stable-identity cursor.
    pub fn after(&self) -> Option<&SignalBindingId> {
        self.after.as_ref()
    }
}

/// A signal-binding page limit outside 1 through 100.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidSignalBindingPageLimit;

impl std::fmt::Display for InvalidSignalBindingPageLimit {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("signal-binding page limit must be between 1 and 100")
    }
}

impl Error for InvalidSignalBindingPageLimit {}

/// One ordered page of recorded bindings selecting a source or target asset.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SignalBindingSnapshotPage(KeysetPage<SignalBinding, SignalBindingId>);

impl SignalBindingSnapshotPage {
    pub(crate) fn from_lookahead(
        query: &SignalBindingSnapshotPageQuery,
        entries: LookaheadRows<SignalBinding, SignalBindingId>,
    ) -> Result<Self, InvalidMetadataPage> {
        KeysetPage::complete(
            query.limit(),
            query.after(),
            entries,
            |entry| Ok(entry.id()),
            |previous, current| previous < current,
        )
        .map(Self)
    }

    /// Returns binding revisions in ascending stable-identity order.
    pub fn bindings(&self) -> &[SignalBinding] {
        self.0.entries()
    }

    /// Returns the exclusive cursor for the next page, if one exists.
    pub fn next_after(&self) -> Option<&SignalBindingId> {
        self.0.next()
    }
}

/// Persists and resolves revisioned decoded-signal attributions.
///
/// Each inserted value is a complete immutable revision. Implementations must
/// serialize concurrent changes to one stable binding identity, reject gaps in
/// its recorded revision sequence, and preserve tenant boundaries.
pub trait SignalBindingRepository: Send + Sync {
    /// The infrastructure-specific failure returned by this repository.
    type Error: Error + Send + Sync + 'static;

    /// Appends one immutable signal-binding revision.
    fn insert_revision(
        &self,
        binding: &SignalBinding,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;

    /// Finds one exact recorded revision within a tenant.
    fn find_revision(
        &self,
        tenant_id: &TenantId,
        binding_id: &SignalBindingId,
        revision: RecordRevision,
    ) -> impl Future<Output = Result<Option<SignalBinding>, Self::Error>> + Send;

    /// Resolves bindings for a decoded source in a bitemporal snapshot.
    ///
    /// The result contains the latest revision of each candidate binding known
    /// by `query.known_at()` when that revision still selects `source` and is
    /// effective at `query.effective_at()`.
    fn find_for_source(
        &self,
        tenant_id: &TenantId,
        source: &SignalSource,
        query: SignalBindingSnapshotQuery,
    ) -> impl Future<Output = Result<Vec<SignalBinding>, Self::Error>> + Send;

    /// Reads at most limit+1 latest-known bindings for a decoded source.
    ///
    /// Returns rows in strictly ascending stable-ID order after the cursor.
    ///
    /// Implementations must choose each candidate's latest known revision
    /// before filtering its source and physical effective interval.
    fn find_for_source_page_rows(
        &self,
        tenant_id: &TenantId,
        source: &SignalSource,
        query: &SignalBindingSnapshotPageQuery,
    ) -> impl Future<Output = Result<LookaheadRows<SignalBinding, SignalBindingId>, Self::Error>> + Send;

    /// Reads at most limit+1 latest-known bindings targeting an asset.
    ///
    /// Returns rows in strictly ascending stable-ID order after the cursor.
    ///
    /// `None` means the current tenant asset does not exist; an existing asset
    /// without effective bindings returns an empty batch. Implementations must
    /// select each candidate's latest known revision before filtering its
    /// target and physical effective interval.
    fn find_for_target_page_rows(
        &self,
        tenant_id: &TenantId,
        asset_id: &AssetId,
        query: &SignalBindingSnapshotPageQuery,
    ) -> impl Future<
        Output = Result<Option<LookaheadRows<SignalBinding, SignalBindingId>>, Self::Error>,
    > + Send;
}
