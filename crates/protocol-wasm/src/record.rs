//! Isolated, stateless record component execution.
use crate::{
    ReplayExecutionError::{self, Rejected, Unavailable},
    WasmSandbox,
    sandbox::InvocationLimiter,
    worker,
    worker_policy::ARTIFACT_BYTES,
};
use fleetiq_protocol_sdk::record_wire::{
    ItemProposal, PacketProposal, RecordIdentity, RecordPins, RecordRequest,
};
use wasmtime::component::{Component, Linker};

mod bindings {
    wasmtime::component::bindgen!({ path: "wit/record", world: "record-v1" });
}

/// Independent record reader contract.
pub const RECORD_WIT: &str = include_str!("../wit/record/record.wit");

/// Compile and invoke a fresh record reader in the dedicated worker only.
///
/// # Errors
/// Rejects invalid evidence, incompatible components and failed calls.
pub fn inspect_record(request: RecordRequest) -> Result<PacketProposal, ReplayExecutionError> {
    let RecordRequest {
        pins,
        artifact,
        packet,
    } = request;
    if !(20..=1280).contains(&packet.len())
        || artifact.is_empty()
        || artifact.len() > ARTIFACT_BYTES.get()
    {
        return Err(Rejected);
    }
    let expected = fleetiq_protocol_host::record::expected_packet(&packet).ok_or(Rejected)?;
    let package = worker::package(pins.package_id.clone(), pins.package_version.clone())?;
    if pins
        != RecordPins::reviewed(
            package.id().as_str().into(),
            package.version().as_str().into(),
            &artifact,
        )
    {
        return Err(Rejected);
    }
    let sandbox = WasmSandbox::for_worker().map_err(|_| Unavailable)?;
    let reader = bind(&sandbox, &artifact)?;
    let budget = worker::invocation_budget()?;
    let mut store = sandbox.prepare_store(budget).map_err(|_| Unavailable)?;
    let result = reader.instantiate(&mut store).and_then(|instance| {
        instance
            .fleetiq_records_reader()
            .call_inspect(&mut store, &packet)
    });
    let (result, _) = sandbox
        .complete_invocation(&store, budget, result)
        .map_err(|_| Rejected)?;
    if !(1..=16).contains(&result.items.len()) {
        return Err(Rejected);
    }
    let proposal = PacketProposal {
        kind: result.kind,
        items: result
            .items
            .into_iter()
            .map(|item| ItemProposal {
                offset: item.offset,
                size: item.size,
                key: item.key.map(|k| RecordIdentity {
                    queue: k.queue,
                    boot: k.boot,
                    sequence: k.sequence,
                }),
            })
            .collect(),
    };
    if proposal != expected {
        return Err(Rejected);
    }
    Ok(expected)
}

/// Verify the exact record world without invoking guest code.
///
/// # Errors
/// Returns rejection for invalid components, imports or mismatched exports.
pub fn admit_record(artifact: &[u8]) -> Result<(), ReplayExecutionError> {
    let sandbox = WasmSandbox::for_worker().map_err(|_| Unavailable)?;
    bind(&sandbox, artifact).map(|_| ())
}

fn bind(
    sandbox: &WasmSandbox,
    artifact: &[u8],
) -> Result<bindings::RecordV1Pre<InvocationLimiter>, ReplayExecutionError> {
    if artifact.is_empty() || artifact.len() > ARTIFACT_BYTES.get() {
        return Err(Rejected);
    }
    let engine = sandbox.engine();
    let component = Component::new(engine, artifact).map_err(|_| Rejected)?;
    let ty = component.component_type();
    if ty.imports(engine).len() != 0
        || !ty
            .exports(engine)
            .map(|(name, _)| name)
            .eq(["fleetiq:records/reader@1.0.0"])
    {
        return Err(Rejected);
    }
    let pre = Linker::<InvocationLimiter>::new(engine)
        .instantiate_pre(&component)
        .map_err(|_| Rejected)?;
    let reader = bindings::RecordV1Pre::new(pre).map_err(|_| Rejected)?;
    Ok(reader)
}
