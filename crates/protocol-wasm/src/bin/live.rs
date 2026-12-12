//! Isolated live child: bounded private stdin/stdout only, no environment.
mod child;
mod json_child;

use fleetiq_protocol_wasm::live_turn;
use std::process::ExitCode;

fn main() -> ExitCode {
    child::exit_code(json_child::run(|bytes| {
        let request = serde_json::from_slice(bytes)?;
        let result = live_turn(request)?;
        json_child::stage_response(|response| serde_json::to_writer(response, &result))
    }))
}
