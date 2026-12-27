//! Isolated live child: bounded private stdin/stdout only, no environment.
mod child;
mod json_child;

use fleetiq_protocol_sdk::live_wire::{ClassifiedRequest, LiveRequest};
use fleetiq_protocol_wasm::{classify_live_turn, live_turn};
use std::process::ExitCode;

fn main() -> ExitCode {
    child::exit_code(json_child::run(|bytes| {
        if let Ok(request) = serde_json::from_slice::<ClassifiedRequest<LiveRequest>>(bytes) {
            let result = classify_live_turn(request.classify)?;
            return json_child::stage_response(|response| serde_json::to_writer(response, &result));
        }
        let request = serde_json::from_slice(bytes)?;
        let result = live_turn(request)?;
        json_child::stage_response(|response| serde_json::to_writer(response, &result))
    }))
}
