//! Bounded `CANRover` FMS v1 boot-event validation.
mod boot;
mod cbor;
#[cfg(target_arch = "wasm32")]
mod component;

#[cfg(not(target_arch = "wasm32"))]
mod host;
#[cfg(not(target_arch = "wasm32"))]
pub use host::{
    BootEvent, BootEvidence, BootProfile, BootRecord, Damage, EventContent, EventIdentity,
    Rejection, StableBytes,
};
