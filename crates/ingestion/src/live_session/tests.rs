use super::*;
use crate::*;
use fleetiq_domain::{
    ActorId, AssetId, DeviceEndpointId, SourceSignalId, TenantId, UnixTimeMillis,
};
use fleetiq_protocol_sdk::{DeviceIdentityClaim, ProposedReply, ReplyRelease};
use fleetiq_telemetry::{
    AcceptedPayload, DecodedMeasurement, DecodedValue, ObservationQuality, ProtocolPackageId,
    ProtocolPackageRef, ProtocolPackageVersion,
};
use std::{
    io,
    num::NonZeroU32,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
#[derive(Clone)]
struct Routing {
    snapshot: ProtocolSessionRoute,
    active: Arc<AtomicBool>,
}
impl ProtocolRoutingRepository for Routing {
    type Error = io::Error;
    fn find(
        &self,
        _: &TenantId,
        _: &AssetId,
        _: &ProtocolChannelId,
    ) -> impl std::future::Future<Output = io::Result<Option<ProtocolDeviceRoute>>> + Send {
        let result = { Ok(None) };
        std::future::ready(result)
    }
    fn change(
        &self,
        _: &ProtocolRouteCommand,
    ) -> impl std::future::Future<Output = io::Result<ProtocolRouteWrite>> + Send {
        let result = { Ok(ProtocolRouteWrite::Unavailable) };
        std::future::ready(result)
    }
    fn resolve(
        &self,
        channel: &RegisteredIdentityChannel,
        claim: &DeviceIdentityClaim,
    ) -> impl std::future::Future<Output = io::Result<Option<ProtocolSessionRoute>>> + Send {
        let result = {
            Ok((self.active.load(Ordering::SeqCst)
                && channel.tenant_id == self.snapshot.route.tenant_id
                && claim.kind() == "serial"
                && claim.value() == "registered")
                .then(|| self.snapshot.clone()))
        };
        std::future::ready(result)
    }
}
impl LiveRoutingRepository for Routing {
    fn bootstrap(
        &self,
        _: &RegisteredIdentityChannel,
    ) -> impl std::future::Future<Output = io::Result<Option<ProtocolPackageRelease>>> + Send {
        let result = {
            Ok(self
                .active
                .load(Ordering::SeqCst)
                .then(|| self.snapshot.release.clone()))
        };
        std::future::ready(result)
    }
}
#[derive(Default)]
enum ClaimScope {
    #[default]
    ExactOnly,
    Recovery,
}
#[derive(Clone, Copy)]
enum AcceptanceMismatch {
    Tenant,
    Identity,
    Context,
    Payload,
}
impl AcceptanceMismatch {
    const ALL: [Self; 4] = [Self::Context, Self::Payload, Self::Identity, Self::Tenant];
}
#[derive(Default)]
enum EnqueueOutcome {
    #[default]
    Normal,
    Rollback,
    Ambiguous,
    Conflict,
    Stall,
}

#[derive(Default)]
struct Stored {
    events: Vec<&'static str>,
    work: Vec<ReplayWork>,
    completed: usize,
    completed_batch: Option<DecodedObservationBatch>,
    claimed_live_frame_address: Option<usize>,
    live_batch_reused_frame_buffer: Option<bool>,
    enqueue_outcome: EnqueueOutcome,
    mismatch_enqueue: Option<AcceptanceMismatch>,
    fail_complete: bool,
    lost_claim: bool,
    replies: Vec<Vec<u8>>,
    claim_scope: ClaimScope,
}
#[derive(Clone, Default)]
struct Repository(Arc<Mutex<Stored>>);
impl ReplayRepository for Repository {
    type Error = io::Error;
    async fn enqueue(&self, work: &PendingReplayWork) -> io::Result<Option<ReplayWork>> {
        let result = {
            let mut s = self.0.lock().unwrap();
            s.events.push("accept");
            let accepted = ReplayWork::from_durable(
                work.message.clone().into_accepted_message(),
                work.context.clone(),
            )
            .unwrap();
            match s.enqueue_outcome {
                EnqueueOutcome::Rollback => {
                    return Err(io::Error::other("transaction rolled back"));
                }
                EnqueueOutcome::Conflict => return Ok(None),
                EnqueueOutcome::Normal | EnqueueOutcome::Ambiguous | EnqueueOutcome::Stall => {}
            }
            s.work.push(accepted.clone());
            if matches!(s.enqueue_outcome, EnqueueOutcome::Ambiguous) {
                Err(io::Error::other("private database diagnostic"))
            } else {
                let returned = match s.mismatch_enqueue {
                    None => accepted,
                    Some(AcceptanceMismatch::Context) => {
                        let mut other_context = work.context.clone();
                        other_context.session = "another-session".into();
                        ReplayWork::from_durable(accepted.message().clone(), other_context).unwrap()
                    }
                    Some(mismatch) => {
                        let message = accepted.message();
                        ReplayWork::from_durable(
                            AcceptedMessage::new(
                                if matches!(mismatch, AcceptanceMismatch::Identity) {
                                    fleetiq_telemetry::AcceptedMessageId::new("other").unwrap()
                                } else {
                                    message.id().clone()
                                },
                                if matches!(mismatch, AcceptanceMismatch::Tenant) {
                                    TenantId::new("tenant-b").unwrap()
                                } else {
                                    message.tenant_id().clone()
                                },
                                message.device_asset_id().clone(),
                                message.protocol_package().clone(),
                                message.received_at(),
                                if matches!(mismatch, AcceptanceMismatch::Payload) {
                                    AcceptedPayload::new(*b"H1")
                                } else {
                                    message.payload().clone()
                                },
                            ),
                            work.context.clone(),
                        )
                        .unwrap()
                    }
                };
                Ok(Some(returned))
            }
        };
        if matches!(
            self.0.lock().unwrap().enqueue_outcome,
            EnqueueOutcome::Stall
        ) {
            std::future::pending::<()>().await;
        }
        result
    }
    fn claim(&self) -> impl std::future::Future<Output = io::Result<Option<ReplayLease>>> + Send {
        let stored = self.0.lock().unwrap();
        assert!(
            matches!(stored.claim_scope, ClaimScope::Recovery),
            "live processing must never claim unrelated work"
        );
        let next = stored
            .work
            .get(stored.completed)
            .cloned()
            .map(|work| ReplayLease {
                work,
                generation: 1,
            });
        std::future::ready(Ok(next))
    }
    fn complete(
        &self,
        _: &ReplayLease,
        batch: &DecodedObservationBatch,
        _: &[u8],
    ) -> impl std::future::Future<Output = io::Result<bool>> + Send {
        let result = {
            let mut s = self.0.lock().unwrap();
            s.events.push("complete");
            let bytes = batch.message().payload().as_bytes();
            s.live_batch_reused_frame_buffer = s
                .claimed_live_frame_address
                .take()
                .map(|address| bytes.as_ptr().addr() == address);
            if s.fail_complete {
                Ok(false)
            } else {
                s.completed += 1;
                s.completed_batch = Some(batch.clone());
                Ok(true)
            }
        };
        std::future::ready(result)
    }
    fn poison(
        &self,
        _: &ReplayLease,
    ) -> impl std::future::Future<Output = io::Result<bool>> + Send {
        let result = { Ok(false) };
        std::future::ready(result)
    }
}
impl LiveReplayRepository for Repository {
    fn claim_exact(
        &self,
        message: &AcceptedMessage,
    ) -> impl std::future::Future<Output = io::Result<Option<ReplayLease>>> + Send {
        let result = {
            let mut s = self.0.lock().unwrap();
            s.events.push("claim");
            // This is the live session's accepted enqueue result. The lease
            // returned below can own an independently reconstructed payload.
            s.claimed_live_frame_address = Some(message.payload().as_bytes().as_ptr().addr());
            Ok((!s.lost_claim).then(|| ReplayLease {
                work: s
                    .work
                    .iter()
                    .find(|w| w.message() == message)
                    .unwrap()
                    .clone(),
                generation: 1,
            }))
        };
        std::future::ready(result)
    }
}
#[derive(Clone, Copy, Eq, PartialEq)]
enum Behavior {
    Normal,
    Revoke,
    Invalid,
    Mixed,
    Stall,
    FixedFrameSize(usize),
}
#[derive(Clone)]
struct Executor {
    active: Arc<AtomicBool>,
    behavior: Behavior,
}
impl LiveExecutor for Executor {
    async fn prepare(
        &self,
        _: &ProtocolPackageRelease,
        unread: &[u8],
        state: &[u8],
        identify: bool,
    ) -> Result<Option<LivePrepared>, LiveExecutionFailure> {
        if self.behavior == Behavior::Stall {
            std::future::pending::<()>().await;
        }
        let consumed = match self.behavior {
            Behavior::FixedFrameSize(size) => size,
            _ => 2,
        };
        if unread.len() < consumed {
            return Ok(None);
        }
        if self.behavior == Behavior::Revoke {
            self.active.store(false, Ordering::SeqCst);
        }
        let ready = identify;
        let state = if self.behavior == Behavior::Invalid {
            vec![1; 16385]
        } else if identify {
            vec![1]
        } else {
            let mut s = state.to_vec();
            s.push(unread[1]);
            s
        };
        Ok(Some(LivePrepared {
            consumed,
            identity: identify
                .then(|| DeviceIdentityClaim::new("serial".into(), "registered".into()).unwrap()),
            state,
            outputs: if self.behavior == Behavior::Mixed {
                vec![DecodedOutput::new(
                    DeviceEndpointId::new("engine").unwrap(),
                    SourceSignalId::new("speed").unwrap(),
                    DecodedMeasurement::new(
                        DecodedValue::Integer(42),
                        None,
                        ObservationQuality::Good,
                    )
                    .unwrap(),
                    Some(UnixTimeMillis::new(8)),
                )]
            } else {
                vec![]
            },
            replies: if self.behavior == Behavior::Mixed {
                vec![
                    ProposedReply::new(b"A".as_slice(), ReplyRelease::AfterDurableAcceptance)
                        .unwrap(),
                    ProposedReply::new(b"P".as_slice(), ReplyRelease::AfterProcessing).unwrap(),
                ]
            } else {
                vec![
                    ProposedReply::new(
                        if ready { vec![b'P'] } else { vec![b'A'] },
                        if ready {
                            ReplyRelease::AfterProcessing
                        } else {
                            ReplyRelease::AfterDurableAcceptance
                        },
                    )
                    .unwrap(),
                ]
            },
        }))
    }
}
impl LiveReplySink for Repository {
    fn send(&mut self, bytes: &[u8]) -> impl std::future::Future<Output = io::Result<()>> + Send {
        let result = {
            let mut s = self.0.lock().unwrap();
            s.events.push(if bytes == b"P" {
                "processing-reply"
            } else {
                "durable-reply"
            });
            s.replies.push(bytes.to_vec());
            Ok(())
        };
        std::future::ready(result)
    }
}
fn setup() -> (
    LiveSession<Routing, Repository, Executor>,
    Repository,
    Routing,
    RegisteredIdentityChannel,
) {
    setup_with_behavior(Behavior::Normal)
}
fn setup_with_behavior(
    behavior: Behavior,
) -> (
    LiveSession<Routing, Repository, Executor>,
    Repository,
    Routing,
    RegisteredIdentityChannel,
) {
    let tenant = TenantId::new("tenant-a").unwrap();
    let artifact = ProtocolArtifact::new(vec![1]).unwrap();
    let package = ProtocolPackageRef::new(
        ProtocolPackageId::new("custom").unwrap(),
        ProtocolPackageVersion::new("1").unwrap(),
    );
    let selection = ProtocolRouteSelection {
        package: package.clone(),
        world: ProtocolAdmissionWorld::Identity,
    };
    let channel = RegisteredIdentityChannel {
        tenant_id: tenant.clone(),
        channel_id: ProtocolChannelId::new("tcp").unwrap(),
        authority: None,
        selection: selection.clone(),
    };
    let routing = Routing {
        active: Arc::new(AtomicBool::new(true)),
        snapshot: ProtocolSessionRoute {
            release: ProtocolPackageRelease::new(
                tenant.clone(),
                package,
                artifact.digest(),
                artifact.size_bytes(),
            ),
            route: ProtocolDeviceRoute {
                tenant_id: tenant,
                device_asset_id: AssetId::new("device-a").unwrap(),
                channel_id: channel.channel_id.clone(),
                revision: NonZeroU32::new(1).unwrap(),
                selection: Some(selection),
                policy_version: Some(PROTOCOL_ADMISSION_POLICY),
                actor_id: ActorId::new("operator").unwrap(),
                recorded_at: UnixTimeMillis::new(1),
            },
        },
    };
    let repo = Repository::default();
    let executor = Executor {
        active: routing.active.clone(),
        behavior,
    };
    (
        LiveSession::new(
            [1; 16],
            channel.clone(),
            routing.clone(),
            repo.clone(),
            executor,
        ),
        repo,
        routing,
        channel,
    )
}
#[tokio::test]
async fn fragments_and_coalesced_frames_preserve_gates_prestate_and_sequence() {
    let (mut session, mut repo, _, _) = setup();
    let now = UnixTimeMillis::new(10);
    session.push(b"H").unwrap();
    assert_eq!(
        session.step(now, &mut repo).await.unwrap(),
        LiveStep::NeedMore
    );
    assert_eq!(repo.0.lock().unwrap().events.len(), 0);
    session.push(&[0, b'D', 7]).unwrap();
    assert_eq!(
        session.step(now, &mut repo).await.unwrap(),
        LiveStep::Committed
    );
    assert_eq!(
        session.step(now, &mut repo).await.unwrap(),
        LiveStep::Committed
    );
    assert!(!session.has_input());
    let s = repo.0.lock().unwrap();
    assert_eq!(
        s.events,
        [
            "processing-reply",
            "accept",
            "claim",
            "complete",
            "accept",
            "durable-reply",
            "claim",
            "complete"
        ]
    );
    assert_eq!(s.completed, 2);
    assert_eq!(s.work[0].context().pre_state.len(), 0);
    assert_eq!(s.work[1].context().pre_state, [1]);
    assert_eq!(s.work[1].context().sequence, 2);
    assert_eq!(s.work[0].message().payload().as_bytes(), b"H\0");
}
#[tokio::test]
async fn live_batch_reuses_accepted_frame_bytes() {
    for frame_len in [128, REPLAY_FRAME_LIMIT] {
        let (mut session, mut repo, _, _) =
            setup_with_behavior(Behavior::FixedFrameSize(frame_len));
        let frame = vec![0xA5; frame_len];
        session.push(&frame).unwrap();
        assert_eq!(
            session
                .step(UnixTimeMillis::new(1), &mut repo)
                .await
                .unwrap(),
            LiveStep::Committed
        );
        let stored = repo.0.lock().unwrap();
        let batch = stored.completed_batch.as_ref().unwrap();
        assert_eq!(
            batch.message().payload().as_bytes(),
            frame,
            "frame length {frame_len}"
        );
        assert_eq!(
            stored.live_batch_reused_frame_buffer,
            Some(true),
            "expected the accepted buffer to be reused for frame length {frame_len}"
        );
    }
}

#[tokio::test]
async fn ambiguous_acceptance_never_releases_durable_reply_or_reconstructs_retry() {
    let (mut session, mut repo, _, _) = setup();
    let now = UnixTimeMillis::new(10);
    session.push(b"H0").unwrap();
    session.step(now, &mut repo).await.unwrap();
    {
        let mut s = repo.0.lock().unwrap();
        s.enqueue_outcome = EnqueueOutcome::Ambiguous;
        s.replies.clear();
    }
    session.push(b"D1").unwrap();
    let error = session.step(now, &mut repo).await.unwrap_err();
    assert!(matches!(error, LiveSessionError::Storage(_)));
    assert!(!format!("{error:?} {error}").contains("private"));
    assert_eq!(repo.0.lock().unwrap().replies.len(), 0);
    assert!(matches!(
        session.step(now, &mut repo).await,
        Err(LiveSessionError::Rejected)
    ));
    assert_eq!(repo.0.lock().unwrap().work.len(), 2);
}
#[tokio::test]
async fn mismatched_acceptance_evidence_cannot_release_held_replies() {
    for mismatch in AcceptanceMismatch::ALL {
        let (mut session, mut repo, _, _) = setup_with_behavior(Behavior::Mixed);
        repo.0.lock().unwrap().mismatch_enqueue = Some(mismatch);
        session.push(b"H0").unwrap();

        assert!(matches!(
            session.step(UnixTimeMillis::new(10), &mut repo).await,
            Err(LiveSessionError::Rejected)
        ));

        assert!(session.has_input());
        let stored = repo.0.lock().unwrap();
        assert_eq!(stored.events, ["accept"]);
        assert_eq!(stored.replies, [] as [Vec<u8>; 0]);
        assert_eq!(stored.completed, 0);
    }
}

#[tokio::test]
async fn completion_loss_closes_live_owner_without_rewinding_or_skipping_work() {
    let (mut session, mut repo, _, _) = setup();
    let now = UnixTimeMillis::new(10);
    session.push(b"H0").unwrap();
    session.step(now, &mut repo).await.unwrap();
    repo.0.lock().unwrap().fail_complete = true;
    session.push(b"D1").unwrap();
    assert!(matches!(
        session.step(now, &mut repo).await,
        Err(LiveSessionError::LostLease)
    ));
    assert_eq!(repo.0.lock().unwrap().completed, 1);
    assert_eq!(repo.0.lock().unwrap().replies.last().unwrap(), b"A");
    assert!(session.step(now, &mut repo).await.is_err());
}
#[tokio::test]
async fn revocation_and_invalid_effects_expose_no_partial_reply_or_persistence() {
    for revoke in [true, false] {
        let (mut session, mut repo, _, _) = setup();
        session.executor.behavior = if revoke {
            Behavior::Revoke
        } else {
            Behavior::Invalid
        };
        session.push(b"H0").unwrap();
        assert!(
            session
                .step(UnixTimeMillis::new(1), &mut repo)
                .await
                .is_err()
        );
        assert_eq!(repo.0.lock().unwrap().events.len(), 0);
    }
}
#[test]
fn oversized_buffer_latches_terminal_failure_without_allocating_it() {
    let (mut session, _, _, _) = setup();
    assert!(session.push(&vec![0; 65537]).is_err());
    assert_eq!(session.available(), 65536);
    assert!(session.push(b"x").is_err());
}

#[tokio::test]
async fn exact_acceptance_binds_outputs_and_releases_held_replies_in_order() {
    let (mut session, mut repo, _, _) = setup();
    session.executor.behavior = Behavior::Mixed;
    session.push(b"H0").unwrap();
    session
        .step(UnixTimeMillis::new(1), &mut repo)
        .await
        .unwrap();
    let stored = repo.0.lock().unwrap();
    assert_eq!(
        stored.events,
        [
            "accept",
            "durable-reply",
            "processing-reply",
            "claim",
            "complete"
        ]
    );
    assert_eq!(stored.replies, [b"A".to_vec(), b"P".to_vec()]);
    let batch = stored.completed_batch.as_ref().unwrap();
    assert_eq!(batch.message(), stored.work[0].message());
    let [observation] = batch.observations() else {
        panic!("one staged output should be completed");
    };
    assert_eq!(observation.id(), &batch.message().decoded_observation_id(0));
    assert_eq!(observation.tenant_id().as_str(), "tenant-a");
    assert_eq!(observation.source().device_asset_id().as_str(), "device-a");
    assert_eq!(observation.source().endpoint_id().as_str(), "engine");
    assert_eq!(observation.source().signal_id().as_str(), "speed");
    assert_eq!(observation.value(), &DecodedValue::Integer(42));
    assert_eq!(
        observation.device_recorded_at(),
        Some(UnixTimeMillis::new(8))
    );
    assert_eq!(observation.received_at(), UnixTimeMillis::new(1));
}
#[tokio::test]
async fn dropping_an_inflight_turn_permanently_invalidates_its_connection_owner() {
    let (mut session, mut repo, _, _) = setup();
    session.executor.behavior = Behavior::Stall;
    session.push(b"H0").unwrap();
    {
        let mut future = std::pin::pin!(session.step(UnixTimeMillis::new(1), &mut repo));
        std::future::poll_fn(|cx| {
            assert!(future.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
    }
    assert!(session.push(b"D1").is_err());
    assert_eq!(repo.0.lock().unwrap().events, [] as [&str; 0]);
}

#[derive(Default)]
struct StalledReply {
    attempted: Vec<Vec<u8>>,
}

impl LiveReplySink for StalledReply {
    async fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.attempted.push(bytes.to_vec());
        std::future::pending().await
    }
}

#[tokio::test]
async fn dropping_a_turn_during_a_durable_reply_leaves_exact_work_for_recovery() {
    let (mut session, mut repo, _, _) = setup_with_behavior(Behavior::Mixed);
    let now = UnixTimeMillis::new(10);
    session.push(b"H0D1D2").unwrap();
    assert_eq!(
        session.step(now, &mut repo).await.unwrap(),
        LiveStep::Committed
    );
    let available_before = session.available();
    let mut sink = StalledReply::default();
    {
        let mut future = std::pin::pin!(session.step(now, &mut sink));
        std::future::poll_fn(|cx| {
            assert!(future.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
    }

    let (state, sequence) = session.retained_checkpoint();
    assert_eq!(state, [1]);
    assert_eq!(sequence, 1);
    assert!(matches!(
        session.step(now, &mut repo).await,
        Err(LiveSessionError::Rejected)
    ));
    assert!(matches!(
        session.push(b"D3"),
        Err(LiveSessionError::Rejected)
    ));
    assert!(session.has_input());
    assert_eq!(session.available(), available_before);
    assert_eq!(sink.attempted, [b"A".to_vec()]);
    {
        let mut stored = repo.0.lock().unwrap();
        assert_eq!(
            stored.events,
            [
                "accept",
                "durable-reply",
                "processing-reply",
                "claim",
                "complete",
                "accept"
            ]
        );
        assert_eq!(stored.replies, [b"A".to_vec(), b"P".to_vec()]);
        assert_eq!(stored.completed, 1);
        stored.claim_scope = ClaimScope::Recovery;
    }
    let accepted = repo.claim().await.unwrap().unwrap().work;
    assert_eq!(accepted.context().sequence, 2);
    assert_eq!(accepted.context().pre_state, [1]);
    assert_eq!(accepted.message().payload().as_bytes(), b"D1");
    assert_eq!(
        accepted.message().id().as_str(),
        "tcp.01010101010101010101010101010101.2"
    );
}

#[tokio::test]
async fn rolled_back_enqueue_withholds_the_entire_held_suffix() {
    let (mut session, mut repo, _, _) = setup_with_behavior(Behavior::Mixed);
    repo.0.lock().unwrap().enqueue_outcome = EnqueueOutcome::Rollback;
    session.push(b"H0").unwrap();
    assert!(matches!(
        session.step(UnixTimeMillis::new(1), &mut repo).await,
        Err(LiveSessionError::Storage(_))
    ));
    assert!(session.has_input());
    assert!(session.push(b"D1").is_err());
    let stored = repo.0.lock().unwrap();
    assert_eq!(stored.events, ["accept"]);
    assert_eq!(stored.work, [] as [ReplayWork; 0]);
    assert_eq!(stored.replies, [] as [Vec<u8>; 0]);
}

struct BrokenSink;

impl LiveReplySink for BrokenSink {
    fn send(&mut self, bytes: &[u8]) -> impl Future<Output = io::Result<()>> + Send {
        assert_eq!(bytes, b"A");
        std::future::ready(Err(io::Error::other("private write diagnostic")))
    }
}

#[tokio::test]
async fn failed_held_write_leaves_the_exact_frame_for_recovery() {
    let (mut session, repo, _, _) = setup_with_behavior(Behavior::Mixed);
    session.push(b"H0D1").unwrap();
    let error = session
        .step(UnixTimeMillis::new(1), &mut BrokenSink)
        .await
        .unwrap_err();
    assert!(matches!(error, LiveSessionError::Transport(_)));
    assert!(!format!("{error:?} {error}").contains("private"));
    assert_eq!(session.available(), REPLAY_FRAME_LIMIT - 4);
    assert_eq!(session.retained_checkpoint(), (&[][..], 0));
    assert!(session.push(b"D2").is_err());
    let stored = repo.0.lock().unwrap();
    assert_eq!(stored.events, ["accept"]);
    assert_eq!(stored.work.len(), 1);
    assert_eq!(stored.work[0].message().payload().as_bytes(), b"H0");
}

struct ReceiptOnly {
    repo: Repository,
}

impl LiveFrameDelivery for ReceiptOnly {
    type Error = io::Error;

    fn send_leading(&mut self, _: &[u8]) -> impl Future<Output = io::Result<()>> + Send {
        std::future::ready(Err(io::Error::other("unexpected processing reply")))
    }

    fn on_confirmed(
        self,
        message: &AcceptedMessage,
        held: Vec<ReleasedFrameReply>,
    ) -> impl Future<Output = io::Result<()>> + Send {
        assert_eq!(held, [] as [ReleasedFrameReply; 0]);
        let mut stored = self.repo.0.lock().unwrap();
        assert_eq!(stored.events, ["accept"]);
        assert_eq!(stored.work[0].message(), message);
        assert_eq!(message.id().as_str(), "host.42");
        assert_eq!(message.tenant_id().as_str(), "tenant-a");
        stored.events.push("callback");
        std::future::ready(Err(io::Error::other("private delivery failure")))
    }
}

fn pending_live_frame() -> PendingReplayWork {
    let (_, _, routing, channel) = setup();
    PendingReplayWork {
        message: PendingAcceptedMessage::new(
            fleetiq_telemetry::AcceptedMessageId::new("host.42").unwrap(),
            channel.tenant_id,
            routing.snapshot.route.device_asset_id,
            channel.selection.package,
            UnixTimeMillis::new(1),
            AcceptedPayload::new(*b"sample"),
        ),
        context: ReplayContext {
            session: "host".into(),
            sequence: 1,
            digest: routing.snapshot.release.artifact_digest(),
            world: channel.selection.world,
            execution: fleetiq_protocol_sdk::replay_wire::replay_fingerprint(),
            pre_state: vec![],
        },
    }
}

struct FailSecondWrite {
    repo: Repository,
}

impl LiveFrameDelivery for FailSecondWrite {
    type Error = io::Error;

    fn send_leading(&mut self, bytes: &[u8]) -> impl Future<Output = io::Result<()>> + Send {
        let mut stored = self.repo.0.lock().unwrap();
        stored.events.push("write");
        if stored.replies.is_empty() {
            stored.replies.push(bytes.to_vec());
            std::future::ready(Ok(()))
        } else {
            assert_eq!(bytes, b"second");
            std::future::ready(Err(io::Error::other("second write failed")))
        }
    }

    fn on_confirmed(
        self,
        _: &AcceptedMessage,
        _: Vec<ReleasedFrameReply>,
    ) -> impl Future<Output = io::Result<()>> + Send {
        self.repo.0.lock().unwrap().events.push("callback");
        std::future::ready(Ok(()))
    }
}

#[tokio::test]
async fn failed_second_leading_write_stops_before_enqueue_and_confirmation() {
    let repo = Repository::default();
    let result = accept_live_frame(
        &repo,
        pending_live_frame(),
        ReplayEffects {
            outputs: vec![],
            state: vec![],
        },
        vec![
            ProposedReply::new(b"first".as_slice(), ReplyRelease::AfterProcessing).unwrap(),
            ProposedReply::new(b"second".as_slice(), ReplyRelease::AfterProcessing).unwrap(),
            ProposedReply::new(b"held".as_slice(), ReplyRelease::AfterDurableAcceptance).unwrap(),
        ],
        FailSecondWrite { repo: repo.clone() },
    )
    .await;
    assert!(matches!(
        result,
        Err(LiveAcceptanceError::LeadingDelivery(_))
    ));
    let stored = repo.0.lock().unwrap();
    assert_eq!(stored.events, ["write", "write"]);
    assert_eq!(stored.replies, [b"first"]);
    assert_eq!(stored.work, [] as [ReplayWork; 0]);
}

async fn accept_reply_free(
    repo: &Repository,
) -> Result<AcceptedLiveFrame, LiveAcceptanceError<io::Error, io::Error>> {
    accept_live_frame(
        repo,
        pending_live_frame(),
        ReplayEffects {
            outputs: vec![],
            state: vec![],
        },
        vec![],
        ReceiptOnly { repo: repo.clone() },
    )
    .await
}

#[tokio::test]
async fn reply_free_delivery_failure_is_distinct_from_uncertain_enqueue() {
    let repo = Repository::default();
    let result = accept_reply_free(&repo).await;
    assert!(!format!("{result:?}").contains("private"));
    assert!(matches!(
        result,
        Err(LiveAcceptanceError::CommittedDelivery(_))
    ));
    assert_eq!(repo.0.lock().unwrap().events, ["accept", "callback"]);

    let uncertain = Repository::default();
    uncertain.0.lock().unwrap().enqueue_outcome = EnqueueOutcome::Ambiguous;
    assert!(matches!(
        accept_reply_free(&uncertain).await,
        Err(LiveAcceptanceError::Storage(_))
    ));
    assert_eq!(uncertain.0.lock().unwrap().events, ["accept"]);
}

#[tokio::test]
async fn empty_suffix_still_requires_exact_durable_work() {
    for mismatch in AcceptanceMismatch::ALL {
        let repo = Repository::default();
        repo.0.lock().unwrap().mismatch_enqueue = Some(mismatch);
        assert!(matches!(
            accept_reply_free(&repo).await,
            Err(LiveAcceptanceError::Rejected)
        ));
        assert_eq!(repo.0.lock().unwrap().events, ["accept"]);
    }
    let repo = Repository::default();
    repo.0.lock().unwrap().enqueue_outcome = EnqueueOutcome::Conflict;
    assert!(matches!(
        accept_reply_free(&repo).await,
        Err(LiveAcceptanceError::Rejected)
    ));
    assert_eq!(repo.0.lock().unwrap().events, ["accept"]);
}

#[tokio::test]
async fn dropping_before_enqueue_returns_abandons_delivery_even_if_already_stored() {
    let (mut session, mut repo, _, _) = setup_with_behavior(Behavior::Mixed);
    repo.0.lock().unwrap().enqueue_outcome = EnqueueOutcome::Stall;
    session.push(b"H0").unwrap();
    {
        let mut future = std::pin::pin!(session.step(UnixTimeMillis::new(1), &mut repo));
        std::future::poll_fn(|cx| {
            assert!(future.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
    }
    assert!(session.push(b"D1").is_err());
    assert_eq!(session.retained_checkpoint(), (&[][..], 0));
    let stored = repo.0.lock().unwrap();
    assert_eq!(stored.events, ["accept"]);
    assert_eq!(stored.work.len(), 1);
    assert_eq!(stored.replies, [] as [Vec<u8>; 0]);
}
