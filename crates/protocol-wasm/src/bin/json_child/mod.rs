use super::child::{self, WorkerFailure};
use fleetiq_protocol_sdk::replay_wire::{REPLAY_REQUEST_LIMIT, REPLAY_RESPONSE_LIMIT};
use fleetiq_protocol_wasm::ReplayExecutionError;
use std::io::{self, Write};

pub(super) fn run(
    process: impl FnOnce(&[u8]) -> Result<ResponseBuffer, WorkerFailure>,
) -> Result<(), WorkerFailure> {
    child::install_limits()?;
    if std::env::args_os().len() != 1 {
        return Err(WorkerFailure::Unavailable);
    }

    let response = process(&child::read_request(REPLAY_REQUEST_LIMIT)?)?;

    let mut stdout = io::stdout().lock();
    stdout
        .write_all(&response.bytes)
        .and_then(|()| stdout.flush())
        .map_err(|_| WorkerFailure::Unavailable)
}

pub(super) fn stage_response(
    encode: impl FnOnce(&mut dyn Write) -> serde_json::Result<()>,
) -> Result<ResponseBuffer, WorkerFailure> {
    let limit = usize::try_from(REPLAY_RESPONSE_LIMIT).map_err(|_| WorkerFailure::Unavailable)?;
    let mut response = ResponseBuffer::new(limit)?;
    encode(&mut response)?;
    Ok(response)
}

pub(super) struct ResponseBuffer {
    bytes: Vec<u8>,
    limit: usize,
}

impl ResponseBuffer {
    fn new(limit: usize) -> Result<Self, WorkerFailure> {
        // Reserve before encoding so host allocation failure stays distinct from rejection.
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(limit)
            .map_err(|_| WorkerFailure::Unavailable)?;
        Ok(Self { bytes, limit })
    }
}

impl Write for ResponseBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit - self.bytes.len() {
            return Err(io::Error::other("worker response exceeds byte limit"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl From<serde_json::Error> for WorkerFailure {
    fn from(_: serde_json::Error) -> Self {
        Self::Rejected
    }
}

impl From<ReplayExecutionError> for WorkerFailure {
    fn from(error: ReplayExecutionError) -> Self {
        match error {
            ReplayExecutionError::Rejected => Self::Rejected,
            ReplayExecutionError::Unavailable => Self::Unavailable,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_reservation_failure_is_unavailable() {
        assert!(matches!(
            ResponseBuffer::new(usize::MAX),
            Err(WorkerFailure::Unavailable)
        ));
    }

    #[test]
    fn json_serialization_stops_at_the_response_byte_limit() {
        let limit = usize::try_from(REPLAY_RESPONSE_LIMIT).unwrap();
        let mut text = "x".repeat(limit - 2);
        assert!(stage_response(|response| serde_json::to_writer(response, &text)).is_ok());

        // The extra character moves the closing quote past the cap.
        text.push('x');
        let failure = stage_response(|response| {
            let result = serde_json::to_writer(response, &text);
            assert!(
                result.is_err(),
                "serialization wrote past the response byte limit"
            );
            result
        });
        assert!(matches!(failure, Err(WorkerFailure::Rejected)));
    }
}
