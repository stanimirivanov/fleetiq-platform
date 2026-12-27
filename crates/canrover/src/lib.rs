//! Bounded `CANRover` FMS v1 event, alarm, diagnostic, state and recovery validation.
#[cfg(any(not(target_arch = "wasm32"), feature = "application-records"))]
mod application;
mod boot;
mod cbor;
mod state;
pub use state::{AlarmSnapshot, IdList, Mode, Origin, Report, Snapshot, Status};
#[cfg(target_arch = "wasm32")]
mod component;

#[cfg(not(target_arch = "wasm32"))]
mod host;
#[cfg(not(target_arch = "wasm32"))]
pub use host::{
    ApplicationKind, ApplicationRecord, BootEvent, BootEvidence, BootProfile, BootRecord, Damage,
    EventContent, EventIdentity, QueueRing, Rejection, StableBytes,
};
