//! Isolated replay child: bounded private stdin/stdout only, no environment.
mod child;
mod json_child;

use fleetiq_protocol_wasm::replay_frame;
use std::process::ExitCode;

fn main() -> ExitCode {
    child::exit_code(json_child::run(|bytes| {
        let request = serde_json::from_slice(bytes)?;
        let result = replay_frame(request)?;
        json_child::stage_response(|response| serde_json::to_writer(response, &result))
    }))
}
