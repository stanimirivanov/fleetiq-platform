use super::child::{self, WorkerFailure};
use fleetiq_protocol_sdk::replay_wire::{REPLAY_REQUEST_LIMIT, REPLAY_RESPONSE_LIMIT};
use fleetiq_protocol_wasm::ReplayExecutionError;
use std::io::{self, Write};

pub(super) fn run(
    process: impl FnOnce(&[u8], &mut dyn Write) -> Result<(), WorkerFailure>,
) -> Result<(), WorkerFailure> {
    child::install_limits()?;
    if std::env::args_os().len() != 1 {
        return Err(WorkerFailure::Unavailable);
    }

    let mut response = ResponseBuffer::default();
    {
        let request = child::read_request(REPLAY_REQUEST_LIMIT)?;
        process(&request, &mut response)?;
    }

    let mut stdout = io::stdout().lock();
    stdout
        .write_all(&response.0)
        .and_then(|()| stdout.flush())
        .map_err(|_| WorkerFailure::Unavailable)
}

#[derive(Default)]
struct ResponseBuffer(Vec<u8>);

impl Write for ResponseBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() as u64 > REPLAY_RESPONSE_LIMIT - self.0.len() as u64 {
            return Err(io::Error::other("worker response exceeds byte limit"));
        }
        if self.0.capacity() == 0 {
            // Reserve once when encoding starts so Vec growth cannot exceed the wire cap.
            let capacity = usize::try_from(REPLAY_RESPONSE_LIMIT).map_err(io::Error::other)?;
            self.0
                .try_reserve_exact(capacity)
                .map_err(io::Error::other)?;
        }
        self.0.extend_from_slice(bytes);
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
