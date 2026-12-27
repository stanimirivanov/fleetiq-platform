//! Private live execution adapter. One shared slot includes cancellation cleanup.
use crate::protocol_process::{Cancellation, supervise};
use fleetiq_ingestion::{
    LiveExecutionFailure, LiveExecutor, LivePrepared, ProtocolArtifactStore, ProtocolPackageRelease,
};
use fleetiq_postgres::PostgresProtocolArtifactStore;
use fleetiq_protocol_sdk::{
    DeviceIdentityClaim, ProposedReply, ReplyRelease,
    live_wire::{LiveRequest, LiveResponse},
    replay_wire::{REPLAY_REQUEST_LIMIT, replay_fingerprint},
};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::{Semaphore, oneshot};
#[derive(Clone)]
pub(crate) struct IsolatedLive {
    pool: sqlx::PgPool,
    slots: Arc<Semaphore>,
    worker: PathBuf,
}
pub(crate) fn installed_worker() -> std::io::Result<PathBuf> {
    let worker = std::env::current_exe()?.with_file_name(format!(
        "fleetiq-protocol-live{}",
        std::env::consts::EXE_SUFFIX
    ));
    if !std::fs::symlink_metadata(&worker)?.is_file() {
        return Err(std::io::Error::other(
            "live executor must be a regular file",
        ));
    }
    Ok(worker)
}
impl IsolatedLive {
    pub(crate) fn new(pool: sqlx::PgPool, worker: PathBuf) -> Self {
        Self {
            pool,
            slots: Arc::new(Semaphore::new(1)),
            worker,
        }
    }
    pub(crate) async fn drain(&self) {
        let _permit = self.slots.acquire().await;
    }
}
impl IsolatedLive {
    pub(crate) async fn invoke(
        &self,
        release: &ProtocolPackageRelease,
        unread: &[u8],
        state: &[u8],
        identify: bool,
    ) -> Result<(LiveRequest, LiveResponse), LiveExecutionFailure> {
        self.invoke_as(release, unread, state, identify, serde_json::to_vec)
            .await
    }

    pub(crate) async fn invoke_as<R: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        release: &ProtocolPackageRelease,
        unread: &[u8],
        state: &[u8],
        identify: bool,
        encode: impl FnOnce(&LiveRequest) -> serde_json::Result<Vec<u8>>,
    ) -> Result<(LiveRequest, R), LiveExecutionFailure> {
        use LiveExecutionFailure::{Rejected, Unavailable};
        if unread.is_empty() || unread.len() > 65536 || state.len() > 16384 {
            return Err(Rejected);
        }
        // The bounded connection set is the only waiting queue; cancellation
        // while waiting cannot reserve a child or leak its execution permit.
        let permit = self
            .slots
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Unavailable)?;
        let artifact = PostgresProtocolArtifactStore::new(self.pool.clone())
            .find(release)
            .await
            .map_err(|_| Unavailable)?
            .ok_or(Unavailable)?;
        let request = LiveRequest {
            policy: 1,
            execution: replay_fingerprint(),
            package_id: release.package().id().as_str().into(),
            package_version: release.package().version().as_str().into(),
            artifact: artifact.bytes().to_vec(),
            unread: unread.to_vec(),
            state: state.to_vec(),
            identify,
        };
        let bytes = encode(&request).map_err(|_| Rejected)?;
        if bytes.len() as u64 > REPLAY_REQUEST_LIMIT {
            return Err(Rejected);
        }
        let path = self.worker.clone();
        let (cancel, cancelled) = oneshot::channel();
        let (sender, receiver) = oneshot::channel();
        let _guard = Cancellation(Some(cancel));
        tokio::spawn(async move {
            let result = supervise::<R>(path, bytes, cancelled).await;
            drop(permit);
            // A cancelled caller may have already dropped the receiver.
            drop(sender.send(result));
        });
        let response =
            receiver
                .await
                .map_err(|_| Unavailable)?
                .map_err(|failure| match failure {
                    fleetiq_ingestion::ReplayFailure::Rejected => Rejected,
                    fleetiq_ingestion::ReplayFailure::Unavailable => Unavailable,
                })?;
        Ok((request, response))
    }
}
impl LiveExecutor for IsolatedLive {
    async fn prepare(
        &self,
        release: &ProtocolPackageRelease,
        unread: &[u8],
        state: &[u8],
        identify: bool,
    ) -> Result<Option<LivePrepared>, LiveExecutionFailure> {
        let (request, response) = self.invoke(release, unread, state, identify).await?;
        validate_response(response, request.execution, unread.len(), identify)
    }
}
pub(super) fn validate_response(
    response: LiveResponse,
    execution: [u8; 32],
    unread_len: usize,
    requires_claim: bool,
) -> Result<Option<LivePrepared>, LiveExecutionFailure> {
    use LiveExecutionFailure::{Rejected, Unavailable};
    if response.execution != execution {
        return Err(Unavailable);
    }
    response
        .turn
        .map(|turn| {
            if turn.consumed == 0
                || turn.consumed > unread_len
                || turn.state.len() > 16384
                || turn.outputs.len() > 1200
                || turn.replies.len() > 16
            {
                return Err(Rejected);
            }
            let identity = turn
                .identity
                .map(|(k, v)| DeviceIdentityClaim::new(k, v).map_err(|_| Rejected))
                .transpose()?;
            if identity.is_some() != requires_claim {
                return Err(Rejected);
            }
            let outputs = turn
                .outputs
                .into_iter()
                .map(|v| v.into_output().map_err(|_| Rejected))
                .collect::<Result<Vec<_>, _>>()?;
            let mut total = 0_usize;
            let replies = turn
                .replies
                .into_iter()
                .map(|r| {
                    total = total.saturating_add(r.bytes.len());
                    if r.bytes.len() > 4096 || total > 16384 {
                        return Err(Rejected);
                    }
                    ProposedReply::new(
                        r.bytes,
                        if r.durable {
                            ReplyRelease::AfterDurableAcceptance
                        } else {
                            ReplyRelease::AfterProcessing
                        },
                    )
                    .map_err(|_| Rejected)
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(LivePrepared {
                consumed: turn.consumed,
                identity,
                state: turn.state,
                outputs,
                replies,
            })
        })
        .transpose()
}
