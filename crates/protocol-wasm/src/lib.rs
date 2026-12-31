//! Bounded Wasmtime execution for `FleetIQ` protocol packages.
//!
//! Admit a component into a [`WasmSandbox`] and use that sandbox for all
//! invocations of the admitted component. Each framing and processing call
//! gets a fresh guest instance. The host supplies the unread or extracted bytes
//! and the explicit session state, sets fuel, wall-time and memory limits,
//! and applies only effects accepted by its processing gate.
//!
//! # Run a session turn
//!
//! This example admits a fixture component that uses the length of the
//! previous session state as its frame size. A turn extracts one complete
//! frame, retains the following bytes, and stages replies in guest order.
//!
//! ```
//! use std::{convert::Infallible, num::{NonZeroU64, NonZeroUsize}, time::Duration};
//!
//! use fleetiq_protocol_host::{
//!     FrameProcessingGate, FrameProcessingLimits, SessionInputBuffer, SessionState,
//! };
//! use fleetiq_protocol_sdk::SessionStateAction;
//! use fleetiq_protocol_wasm::{
//!     ComponentAdmissionPolicy, InvocationBudget, ProtocolSessionTurn,
//!     ProtocolSessionTurnBudgets, WasmSandbox,
//! };
//! use fleetiq_telemetry::{ProtocolPackageId, ProtocolPackageRef, ProtocolPackageVersion};
//!
//! # let mut resolve = wit_parser::Resolve::default();
//! # let wit = resolve.push_str("fixture.wit", fleetiq_protocol_wasm::PROTOCOL_PACKAGE_WIT)?;
//! # let world = resolve.select_world(&[wit], Some("protocol-package"))?;
//! # let mut module = wat::parse_str(include_str!(concat!(
//! #     env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ordered_turn.wat"
//! # )))?;
//! # wit_component::embed_component_metadata(
//! #     &mut module, &resolve, world, wit_component::StringEncoding::UTF8, false,
//! # )?;
//! # let artifact = wit_component::ComponentEncoder::default().module(&module)?.encode()?;
//! let nonzero = |value| NonZeroUsize::new(value).unwrap();
//! let sandbox = WasmSandbox::new(Duration::from_millis(10), nonzero(1 << 20))?;
//! let package = ProtocolPackageRef::new(
//!     ProtocolPackageId::new("example.protocol")?,
//!     ProtocolPackageVersion::new("1")?,
//! );
//! let component = sandbox.admit_protocol_component(
//!     package, &artifact, ComponentAdmissionPolicy::new(nonzero(artifact.len())),
//! )?;
//!
//! let budget = InvocationBudget::new(
//!     NonZeroU64::new(1_000_000).unwrap(), Duration::from_secs(1),
//!     nonzero(1 << 20), nonzero(1_000),
//! )?;
//! let budgets = ProtocolSessionTurnBudgets::new(budget, budget);
//! let gate = FrameProcessingGate::new(FrameProcessingLimits::new(
//!     nonzero(8), nonzero(4), nonzero(32), nonzero(64),
//! ));
//! let mut state = SessionState::new(nonzero(8));
//! state.update(|_| Ok::<_, Infallible>(SessionStateAction::Replace(b"old".to_vec().into())))?;
//! let mut input = SessionInputBuffer::new(nonzero(32));
//! input.push(b"ab")?;
//! assert!(matches!(
//!     sandbox.run_component_session_turn(&component, budgets, &gate, &mut state, &mut input)?,
//!     ProtocolSessionTurn::NeedMoreData { .. },
//! ));
//!
//! input.push(b"cnext")?;
//! let ProtocolSessionTurn::Processed(turn) =
//!     sandbox.run_component_session_turn(&component, budgets, &gate, &mut state, &mut input)?
//! else {
//!     panic!("three bytes complete this frame");
//! };
//! assert_eq!(turn.frame().as_bytes(), b"abc");
//! assert_eq!(turn.output().staged_replies().len(), 2);
//! assert_eq!(input.as_bytes(), b"next");
//! assert_eq!(state.as_bytes(), b"next");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod component_abi;

mod artifact;
mod budget;
mod error;
mod probe;
mod sandbox;
mod transfer;

pub use artifact::ModuleAdmissionPolicy;
pub use budget::{InvocationBudget, InvocationBudgetError};
pub use error::{InvocationError, ModuleAdmissionError, SandboxCreationError, TransferExportRole};
pub use probe::CompiledModule;
pub use sandbox::{InvocationReport, WasmSandbox};
pub use transfer::{
    CompiledTransferModule, GuestMemoryRegion, OpaqueTransferError, OpaqueTransferLimits,
    OpaqueTransferOutput, TransferExportNames,
};

pub use component_abi::{
    AdmittedIdentityProtocolComponent, AdmittedProtocolComponent, ComponentAdmissionError,
    ComponentAdmissionPolicy, ComponentOutputError, IDENTITY_PROTOCOL_PACKAGE_WIT,
    IDENTITY_PROTOCOL_PACKAGE_WORLD, IdentityInvocationError, PROTOCOL_PACKAGE_ABI_VERSION,
    PROTOCOL_PACKAGE_WIT, PROTOCOL_PACKAGE_WORLD, ProcessedProtocolFrame,
    ProcessedProtocolSessionTurn, ProtocolArtifactDigest, ProtocolComponentInvocationError,
    ProtocolFramePoll, ProtocolFramePollError, ProtocolFrameProcessingError, ProtocolSessionTurn,
    ProtocolSessionTurnBudgets, ProtocolSessionTurnError,
};

#[cfg(test)]
mod tests;

mod worker;
mod worker_policy;

mod replay;
pub use replay::{ReplayExecutionError, replay_frame};

mod live;
pub use live::{classify_live_turn, live_turn};

mod record;
pub use record::{RECORD_WIT, admit_record, inspect_record};
