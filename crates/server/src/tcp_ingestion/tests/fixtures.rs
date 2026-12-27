use super::*;
use fleetiq_domain::{ActorId, DeviceEndpointId, SourceSignalId, TenantId, UnixTimeMillis};
use fleetiq_ingestion::{
    DecodedObservationBatch, LiveExecutionFailure, PendingReplayWork, ProtocolAdmission,
    ProtocolAdmissionWorld, ProtocolArtifact, ProtocolArtifactStore, ProtocolChannelId,
    ProtocolPackageCatalog, ProtocolPackageRelease, ProtocolRouteCommand, ProtocolRouteSelection,
    ProtocolRoutingRepository, ReplayEffects, ReplayExecutor, ReplayFailure, ReplayLease,
    ReplayRepository, ReplayWork,
};
use fleetiq_postgres::{
    PostgresProtocolArtifactStore, PostgresProtocolPackageCatalog, PostgresReplayError,
    PostgresRepositoryError,
};
use fleetiq_protocol_sdk::{
    DecodedMeasurement, DecodedOutput, DecodedValue, ObservationQuality,
    live_wire::{LiveReply, LiveResponse, LiveTurn},
    replay_wire::{ReplayOutput, replay_fingerprint},
};
use fleetiq_telemetry::{
    AcceptedMessage, ProtocolPackageId, ProtocolPackageRef, ProtocolPackageVersion,
};
use tokio::sync::mpsc;
pub(super) fn channel() -> RegisteredIdentityChannel {
    RegisteredIdentityChannel {
        tenant_id: TenantId::new("tenant-a").unwrap(),
        channel_id: ProtocolChannelId::new("tcp").unwrap(),
        authority: None,
        selection: ProtocolRouteSelection {
            world: ProtocolAdmissionWorld::Identity,
            package: ProtocolPackageRef::new(
                ProtocolPackageId::new("fixture.tcp").unwrap(),
                ProtocolPackageVersion::new("1").unwrap(),
            ),
        },
    }
}
pub(super) async fn seed(pool: &sqlx::PgPool) -> RegisteredIdentityChannel {
    let channel = channel();
    let artifact = ProtocolArtifact::new(b"synthetic-live-fixture".to_vec()).unwrap();
    seed_guest(pool, &channel, &artifact, "serial", "registered").await;
    channel
}
pub(crate) async fn seed_guest(
    pool: &sqlx::PgPool,
    channel: &RegisteredIdentityChannel,
    artifact: &ProtocolArtifact,
    identity_kind: &str,
    identity_value: &str,
) {
    sqlx::raw_sql(indoc::indoc! { r"
        INSERT INTO metadata.tenants (
            tenant_id)
        VALUES
            (
                'tenant-a'),
            (
                'tenant-b');

        INSERT INTO identity.actors (
            actor_id)
        VALUES (
            'operator-a');

        INSERT INTO metadata.asset_type_definitions (
            tenant_id,
            type_id,
            version,
            display_name,
            property_count)
        VALUES (
            'tenant-a',
            'equipment',
            1,
            'Equipment',
            0);

        INSERT INTO metadata.assets (
            tenant_id,
            asset_id,
            type_id,
            type_version,
            display_name)
        VALUES (
            'tenant-a',
            'device-a',
            'equipment',
            1,
            'Device');

        INSERT INTO metadata.communication_devices (
            tenant_id,
            device_asset_id)
        VALUES (
            'tenant-a',
            'device-a');
        " })
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(indoc::indoc! { r"
        INSERT INTO metadata.asset_external_identifiers (
            tenant_id,
            asset_id,
            identifier_kind,
            authority,
            identifier_value)
        VALUES (
            'tenant-a',
            'device-a',
            $1,
            $2,
            $3)
        " })
    .bind(identity_kind)
    .bind(
        channel
            .authority
            .as_ref()
            .map(fleetiq_domain::ExternalIdentifierAuthority::as_str),
    )
    .bind(identity_value)
    .execute(pool)
    .await
    .unwrap();
    register_guest(pool, channel, artifact).await;
}

pub(crate) async fn register_guest(
    pool: &sqlx::PgPool,
    channel: &RegisteredIdentityChannel,
    artifact: &ProtocolArtifact,
) {
    let release = ProtocolPackageRelease::new(
        channel.tenant_id.clone(),
        channel.selection.package.clone(),
        artifact.digest(),
        artifact.size_bytes(),
    );
    PostgresProtocolPackageCatalog::new(pool.clone())
        .register(&release)
        .await
        .unwrap();
    let store = PostgresProtocolArtifactStore::new(pool.clone());
    store.put(&release, artifact).await.unwrap();
    store
        .record(&ProtocolAdmission {
            release,
            world: channel.selection.world,
            policy_version: 1,
            actor_id: ActorId::new("operator-a").unwrap(),
            admitted_at: UnixTimeMillis::new(1),
        })
        .await
        .unwrap();
    PostgresProtocolRoutingRepository::new(pool.clone())
        .change(&ProtocolRouteCommand {
            tenant_id: channel.tenant_id.clone(),
            device_asset_id: fleetiq_domain::AssetId::new("device-a").unwrap(),
            channel_id: channel.channel_id.clone(),
            expected_revision: 0,
            selection: Some(channel.selection.clone()),
            actor_id: ActorId::new("operator-a").unwrap(),
            recorded_at: UnixTimeMillis::new(1),
        })
        .await
        .unwrap();
}
#[derive(Clone)]
pub(super) struct Execution {
    pub polls: mpsc::Sender<usize>,
}
fn outputs(value: u8) -> Vec<DecodedOutput> {
    vec![DecodedOutput::new(
        DeviceEndpointId::new("main").unwrap(),
        SourceSignalId::new("value").unwrap(),
        DecodedMeasurement::new(
            DecodedValue::Integer(i64::from(value)),
            None,
            ObservationQuality::Good,
        )
        .unwrap(),
        None,
    )]
}
impl LiveExecutor for Execution {
    async fn prepare(
        &self,
        _: &ProtocolPackageRelease,
        unread: &[u8],
        _: &[u8],
        identify: bool,
    ) -> Result<Option<fleetiq_ingestion::LivePrepared>, LiveExecutionFailure> {
        self.polls.send(unread.len()).await.unwrap();
        if unread.len() < 2 {
            return Ok(None);
        }
        let execution = replay_fingerprint();
        let response = LiveResponse {
            execution,
            turn: Some(LiveTurn {
                consumed: 2,
                identity: identify.then(|| {
                    (
                        "serial".into(),
                        if unread[0] == b'X' {
                            "missing"
                        } else {
                            "registered"
                        }
                        .into(),
                    )
                }),
                state: vec![1],
                outputs: if identify {
                    vec![]
                } else {
                    outputs(unread[1])
                        .iter()
                        .map(ReplayOutput::try_from_output)
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|_| LiveExecutionFailure::Rejected)?
                },
                replies: vec![LiveReply {
                    bytes: if identify { vec![b'P'] } else { vec![b'A'] },
                    durable: !identify,
                }],
            }),
        };
        executor::validate_response(response, execution, unread.len(), identify)
    }
}
impl ReplayExecutor for Execution {
    fn execute(
        &self,
        work: &ReplayWork,
    ) -> impl std::future::Future<Output = Result<ReplayEffects, ReplayFailure>> + Send {
        let result = {
            Ok(ReplayEffects {
                outputs: outputs(work.message().payload().as_bytes()[1]),
                state: vec![1],
            })
        };
        std::future::ready(result)
    }
}
#[derive(Clone)]
pub(super) struct Observed {
    pub inner: PostgresReplayRepository,
    pub completed: mpsc::Sender<u32>,
    pub rejected: Option<mpsc::Sender<u32>>,
}
impl ReplayRepository for Observed {
    type Error = PostgresReplayError;
    async fn enqueue(&self, w: &PendingReplayWork) -> Result<Option<ReplayWork>, Self::Error> {
        let result = self.inner.enqueue(w).await;
        if let Some(rejected) = &self.rejected
            && let Err(PostgresReplayError::Repository(PostgresRepositoryError::Database(error))) =
                &result
            && error
                .as_database_error()
                .is_some_and(|error| error.message() == "synthetic accepted frame failure")
        {
            rejected.send(w.context.sequence).await.unwrap();
        }
        result
    }
    async fn claim(&self) -> Result<Option<ReplayLease>, Self::Error> {
        self.inner.claim().await
    }
    async fn complete(
        &self,
        l: &ReplayLease,
        b: &DecodedObservationBatch,
        s: &[u8],
    ) -> Result<bool, Self::Error> {
        let result = self.inner.complete(l, b, s).await?;
        if result {
            self.completed
                .send(l.work.context().sequence)
                .await
                .unwrap();
        }
        Ok(result)
    }
    async fn poison(&self, l: &ReplayLease) -> Result<bool, Self::Error> {
        self.inner.poison(l).await
    }
}
impl LiveReplayRepository for Observed {
    async fn claim_exact(&self, m: &AcceptedMessage) -> Result<Option<ReplayLease>, Self::Error> {
        self.inner.claim_exact(m).await
    }
}
pub(super) async fn reply(client: &mut tokio::net::TcpStream, expected: u8) {
    let byte = tokio::time::timeout(Duration::from_secs(10), client.read_u8())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(byte, expected);
}
pub(super) async fn closed(client: &mut tokio::net::TcpStream) {
    let mut byte = [0];
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), client.read(&mut byte))
            .await
            .unwrap()
            .unwrap(),
        0
    );
}
pub(super) async fn completed(receiver: &mut mpsc::Receiver<u32>, sequence: u32) {
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), receiver.recv())
            .await
            .unwrap()
            .unwrap(),
        sequence
    );
}

pub(super) async fn reject_accepted_frames(pool: &sqlx::PgPool) {
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION ingestion.reject_test_accepted_frame ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            RAISE EXCEPTION 'synthetic accepted frame failure';
        END
        $$;

        CREATE TRIGGER reject_test_accepted_frame
            BEFORE INSERT ON ingestion.accepted_messages
            FOR EACH ROW
            EXECUTE FUNCTION ingestion.reject_test_accepted_frame ();
        " })
    .execute(pool)
    .await
    .unwrap();
}
