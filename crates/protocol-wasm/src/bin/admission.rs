//! Isolated admission worker. The parent supplies bounded bytes on stdin only.
//! No provider/database environment, package-controlled paths or native caches
//! are accepted. Exit 0 means typed import-free admission; 2 is rejection and
//! 78 means isolation/startup failure. This process never invokes guest exports.
mod child;
#[path = "../worker_policy.rs"]
mod worker_policy;

use child::WorkerFailure::{self, Rejected, Unavailable};
use fleetiq_protocol_wasm::{ComponentAdmissionPolicy, WasmSandbox};
use fleetiq_telemetry::{ProtocolPackageId, ProtocolPackageRef, ProtocolPackageVersion};
use std::process::ExitCode;
use worker_policy::{ARTIFACT_BYTES, EPOCH_TICK, STACK_BYTES, WorkerWorld};

fn main() -> ExitCode {
    child::exit_code(run())
}

fn run() -> Result<(), WorkerFailure> {
    child::install_limits()?;
    let mut args = std::env::args_os().skip(1);
    let arg = args.next().ok_or(Unavailable)?;
    if arg == "record-v1" && args.len() == 0 {
        let bytes = child::read_request(ARTIFACT_BYTES.get() as u64)?;
        return fleetiq_protocol_wasm::admit_record(&bytes).map_err(|failure| match failure {
            fleetiq_protocol_wasm::ReplayExecutionError::Rejected => Rejected,
            fleetiq_protocol_wasm::ReplayExecutionError::Unavailable => Unavailable,
        });
    }
    let world = arg
        .to_str()
        .and_then(WorkerWorld::parse)
        .ok_or(Unavailable)?;
    if args.next().is_some() {
        return Err(Unavailable);
    }

    let bytes = child::read_request(ARTIFACT_BYTES.get() as u64)?;
    let sandbox = WasmSandbox::new(EPOCH_TICK, STACK_BYTES).map_err(|_| Unavailable)?;
    let package = ProtocolPackageRef::new(
        ProtocolPackageId::new("admission.validation").map_err(|_| Unavailable)?,
        ProtocolPackageVersion::new("1").map_err(|_| Unavailable)?,
    );
    let policy = ComponentAdmissionPolicy::new(ARTIFACT_BYTES);
    match world {
        WorkerWorld::RuntimeV1 => sandbox
            .admit_protocol_component(package, &bytes, policy)
            .map(|_| ()),
        WorkerWorld::IdentityV1 => sandbox
            .admit_identity_protocol_component(package, &bytes, policy)
            .map(|_| ()),
    }
    .map_err(|_| Rejected)
}
