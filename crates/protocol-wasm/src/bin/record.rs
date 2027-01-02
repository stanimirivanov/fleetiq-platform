//! Separate opt-in record process with no live or replay fallback.
mod child;
mod json_child;

fn main() -> std::process::ExitCode {
    child::exit_code(json_child::run(|bytes| {
        let proposal = fleetiq_protocol_wasm::inspect_record(serde_json::from_slice(bytes)?)?;
        json_child::stage_response(|out| serde_json::to_writer(out, &proposal))
    }))
}
