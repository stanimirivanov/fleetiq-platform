use std::{io::Read as _, process::ExitCode};

pub(super) enum WorkerFailure {
    Rejected,
    Unavailable,
}

impl From<WorkerFailure> for ExitCode {
    fn from(failure: WorkerFailure) -> Self {
        Self::from(match failure {
            WorkerFailure::Rejected => 2,
            WorkerFailure::Unavailable => 78,
        })
    }
}

pub(super) fn exit_code(result: Result<(), WorkerFailure>) -> ExitCode {
    result.map_or_else(ExitCode::from, |()| ExitCode::SUCCESS)
}

pub(super) fn read_request(limit: u64) -> Result<Vec<u8>, WorkerFailure> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .lock()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| WorkerFailure::Rejected)?;
    if bytes.is_empty() || bytes.len() as u64 > limit {
        return Err(WorkerFailure::Rejected);
    }
    Ok(bytes)
}

#[cfg(not(target_os = "linux"))]
pub(super) fn install_limits() -> Result<(), WorkerFailure> {
    Err(WorkerFailure::Unavailable)
}

#[cfg(target_os = "linux")]
pub(super) fn install_limits() -> Result<(), WorkerFailure> {
    // Limit virtual address space and aggregate CPU before reading stdin.
    // The core-file ceiling keeps untrusted input out of crash dumps.
    for (resource, ceiling) in [
        (rlimit::Resource::CORE, 0),
        (rlimit::Resource::AS, 2 * 1024 * 1024 * 1024),
        (rlimit::Resource::CPU, 10),
    ] {
        resource
            .set(ceiling, ceiling)
            .map_err(|_| WorkerFailure::Unavailable)?;
    }
    Ok(())
}
