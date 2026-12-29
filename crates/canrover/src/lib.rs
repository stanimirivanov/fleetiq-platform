//! Bounded `CANRover` FMS v1 validation and synthetic battery catalogue decoding.
#[cfg(any(not(target_arch = "wasm32"), feature = "application-records"))]
mod application;
#[cfg(any(not(target_arch = "wasm32"), feature = "application-records"))]
pub use application::QueueReport;
#[cfg(any(not(target_arch = "wasm32"), feature = "battery-catalogue"))]
pub mod battery;
#[cfg(all(feature = "plaintext-bench", not(target_arch = "wasm32")))]
pub mod bench;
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
    ApplicationKind, ApplicationRecord, BatteryEvidence, BootEvent, BootEvidence, BootProfile,
    BootRecord, Damage, EventContent, EventIdentity, Rejection, StableBytes, TelemetryDelivery,
};

/// Original device queue named by the FMS wire identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueueRing {
    /// Events and device alarms.
    Event,
    /// Telemetry and diagnostics.
    Telemetry,
}
