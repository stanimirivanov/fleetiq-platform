//! Bounded `CANRover` FMS v1 event, alarm, diagnostic, state and recovery validation.
#[cfg(any(not(target_arch = "wasm32"), feature = "application-records"))]
mod application;
#[cfg(any(not(target_arch = "wasm32"), feature = "application-records"))]
pub use application::QueueReport;
mod boot;
mod cbor;
mod state;
pub use state::{AlarmSnapshot, IdList, Mode, Origin, QueueWindow, Report, Snapshot, Status};
#[cfg(target_arch = "wasm32")]
mod component;

#[cfg(not(target_arch = "wasm32"))]
mod host;
#[cfg(not(target_arch = "wasm32"))]
pub use host::{
    ApplicationKind, ApplicationRecord, BootEvent, BootEvidence, BootProfile, BootRecord, Damage,
    EventContent, EventIdentity, Rejection, StableBytes,
};

/// Original device queue named by the FMS wire identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueueRing {
    /// Events and device alarms.
    Event,
    /// Telemetry and diagnostics.
    Telemetry,
}
