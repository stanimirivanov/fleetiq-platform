//! Rebuildable current-property policy, consistent snapshot ports and worker boundary.
//!
//! History remains authoritative. Projection revisions describe committed batches,
//! not event-time watermarks; a durable pending queue closes commit-order gaps.
//! `fleetiq-live` remains a transport-independent envelope contract.
mod freshness;
mod ports;
mod precedence;
pub use precedence::compare_precedence;
mod snapshot;
pub use freshness::{Freshness, freshness};
pub use ports::{
    AppliedBatchCount, CurrentStateRepository, InvalidAppliedBatchCount, PreparedRebuild,
    ProjectionMaintenance, ProjectionTick, RebuildError,
};
pub use snapshot::{CurrentPropertySnapshot, CurrentStateService};

mod delivery;
pub use delivery::{DeliveryDecision, DeliveryPosition, RESUME_REVISION_WINDOW, delivery_decision};

mod fleet;
pub use fleet::{
    CoordinateEncoding, FleetAsset, FleetQuery, FleetReadError, FleetReadRepository,
    FleetReadService, FleetSnapshot, FleetSummary, InvalidFleetQuery, LocationMapping,
    LocationState, ObservedLocation, ObservedLocationQuality, classify_location,
};
