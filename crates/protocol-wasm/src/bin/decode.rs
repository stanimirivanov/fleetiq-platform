//! Isolated replay child: bounded private stdin/stdout only, no environment.
mod child;
mod json_child;

use fleetiq_protocol_wasm::replay_frame;
use std::process::ExitCode;

fn main() -> ExitCode {
    child::exit_code(json_child::run(|bytes, response| {
        let request = serde_json::from_slice(bytes)?;
        serde_json::to_writer(response, &replay_frame(request)?)?;
        Ok(())
    }))
}
