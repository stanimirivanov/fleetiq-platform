//! Bounded `CANRover` FMS v1 boot-event, state and recovery validation.
mod boot;
mod cbor;
mod state;
pub use state::{IdList, Mode, Origin, Report, Snapshot, Status};
#[cfg(target_arch = "wasm32")]
mod component;

#[cfg(not(target_arch = "wasm32"))]
mod host;
#[cfg(not(target_arch = "wasm32"))]
pub use host::{
    BootEvent, BootEvidence, BootProfile, BootRecord, Damage, EventContent, EventIdentity,
    QueueRing, Rejection, StableBytes,
};
