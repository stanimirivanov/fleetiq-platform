//! A short-lived native child contains compiler crashes and resource exhaustion.
//! Request cancellation signals a supervisor that retains the capacity permit
//! through cleanup and the child handle's drop. An unsuccessful final wait
//! leaves `kill_on_drop` as a best-effort fallback before the permit is released.
use fleetiq_ingestion::{
    ProtocolAdmissionWorld, ProtocolArtifact, ProtocolCompiler, ProtocolCompilerError,
};
use std::{path::PathBuf, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::AsyncWriteExt,
    process::Command,
    sync::{Semaphore, oneshot},
};

#[cfg(test)]
mod tests;

pub(super) struct IsolatedCompiler {
    slots: Arc<Semaphore>,
}
impl IsolatedCompiler {
    pub(super) fn new() -> Self {
        Self {
            slots: Arc::new(Semaphore::new(1)),
        }
    }
}
struct Cancellation(Option<oneshot::Sender<()>>);
impl Drop for Cancellation {
    fn drop(&mut self) {
        if let Some(sender) = self.0.take() {
            sender.send(()).ok();
        }
    }
}
impl ProtocolCompiler for IsolatedCompiler {
    async fn validate(
        &self,
        artifact: &ProtocolArtifact,
        world: ProtocolAdmissionWorld,
    ) -> Result<(), ProtocolCompilerError> {
        self.compile(artifact, world.as_str()).await
    }
}
impl fleetiq_ingestion::record_routes::RecordCompiler for IsolatedCompiler {
    async fn validate_record(
        &self,
        artifact: &ProtocolArtifact,
    ) -> Result<(), ProtocolCompilerError> {
        self.compile(artifact, "record-v1").await
    }
}
impl IsolatedCompiler {
    async fn compile(
        &self,
        artifact: &ProtocolArtifact,
        world: &'static str,
    ) -> Result<(), ProtocolCompilerError> {
        let permit = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| ProtocolCompilerError::Busy)?;
        let executable = worker_path().ok_or(ProtocolCompilerError::Unavailable)?;
        let bytes = artifact.bytes().to_vec();
        let (cancel, cancelled) = oneshot::channel();
        let (result, receive) = oneshot::channel();
        let _cancellation = Cancellation(Some(cancel));
        tokio::spawn(async move {
            let outcome =
                run_worker(executable, world, bytes, cancelled, Duration::from_secs(15)).await;
            // Release capacity after the supervisor has finished with the child handle.
            drop(permit);
            result.send(outcome).ok();
        });
        receive
            .await
            .unwrap_or(Err(ProtocolCompilerError::Unavailable))
    }
}
fn worker_path() -> Option<PathBuf> {
    // Only the installed sibling binary is trusted; request/environment input
    // cannot choose an executable. A missing worker fails closed.
    Some(std::env::current_exe().ok()?.with_file_name(format!(
        "fleetiq-protocol-admission{}",
        std::env::consts::EXE_SUFFIX
    )))
}
async fn run_worker(
    executable: PathBuf,
    world: &'static str,
    bytes: Vec<u8>,
    cancelled: oneshot::Receiver<()>,
    timeout: Duration,
) -> Result<(), ProtocolCompilerError> {
    let mut command = Command::new(executable);
    command.arg(world);
    supervise(command, bytes, cancelled, timeout).await
}

async fn supervise(
    mut command: Command,
    bytes: Vec<u8>,
    mut cancelled: oneshot::Receiver<()>,
    timeout: Duration,
) -> Result<(), ProtocolCompilerError> {
    let mut child = command
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| ProtocolCompilerError::Unavailable)?;
    let work = async {
        let mut input = child
            .stdin
            .take()
            .ok_or(ProtocolCompilerError::Unavailable)?;
        input
            .write_all(&bytes)
            .await
            .map_err(|_| ProtocolCompilerError::Unavailable)?;
        drop(input);
        let status = child
            .wait()
            .await
            .map_err(|_| ProtocolCompilerError::Unavailable)?;
        match status.code() {
            Some(0) => Ok(()),
            Some(2) => Err(ProtocolCompilerError::Rejected),
            _ => Err(ProtocolCompilerError::Unavailable),
        }
    };
    let result = tokio::select! {
        result = tokio::time::timeout(timeout, work) => result.unwrap_or(Err(ProtocolCompilerError::Timeout)),
        _ = &mut cancelled => Err(ProtocolCompilerError::Unavailable),
    };
    if result.is_err() {
        // Try wait even if kill fails. Keep the primary supervision error.
        drop(child.kill().await);
        if child.wait().await.is_err() {
            eprintln!("protocol compiler child cleanup failed while waiting for exit");
        }
    }
    result
}
