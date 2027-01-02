use super::*;
use fleetiq_access::{AuthorizedTenant, ManageProtocols, TenantAuthorizationService};
use fleetiq_ingestion::{
    ProtocolCompilerError,
    record_routes::{RecordCommissioning, RecordCompiler, RecordRoute},
    tcp_custody::{Proposal, RecordCopy, RecordCustody},
};
use fleetiq_postgres::{PostgresRecordCustody, PostgresTenantAccessPolicy};

struct Fixture;
impl RecordCompiler for Fixture {
    fn validate_record(
        &self,
        artifact: &ProtocolArtifact,
    ) -> impl Future<Output = Result<(), ProtocolCompilerError>> + Send {
        std::future::ready(if artifact.bytes() == b"synthetic-record-only" {
            Ok(())
        } else {
            Err(ProtocolCompilerError::Rejected)
        })
    }
}

async fn manager(pool: &PgPool, tenant: &TenantId) -> AuthorizedTenant<ManageProtocols> {
    TenantAuthorizationService::new(PostgresTenantAccessPolicy::new(pool.clone()))
        .authorize::<ManageProtocols>(
            auth::authenticated_actor("operator-a").await,
            tenant.clone(),
        )
        .await
        .unwrap()
}

async fn setup(pool: &PgPool) -> (RecordRoute, ProtocolPackageRef) {
    seed(pool).await;
    sqlx::raw_sql(include_str!("record_grants.sql"))
        .execute(pool)
        .await
        .unwrap();
    let route = RecordRoute {
        device: AssetId::new("device-a").unwrap(),
        channel: ProtocolChannelId::new("tcp-a").unwrap(),
    };
    let package = ProtocolPackageRef::new(
        ProtocolPackageId::new("test.record").unwrap(),
        ProtocolPackageVersion::new("1").unwrap(),
    );
    let artifact = ProtocolArtifact::new(b"synthetic-record-only".to_vec()).unwrap();
    let release = ProtocolPackageRelease::new(
        TenantId::new("tenant-a").unwrap(),
        package.clone(),
        artifact.digest(),
        artifact.size_bytes(),
    );
    PostgresProtocolPackageCatalog::new(pool.clone())
        .register(&release)
        .await
        .unwrap();
    PostgresProtocolArtifactStore::new(pool.clone())
        .put(&release, &artifact)
        .await
        .unwrap();
    (route, package)
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn commissioning_requires_each_independent_step(pool: PgPool) {
    let (route, package) = setup(&pool).await;
    let tenant = TenantId::new("tenant-a").unwrap();
    let store = PostgresProtocolRoutingRepository::new(pool.clone());
    let service = RecordCommissioning::new(store.clone(), Fixture);
    let at = UnixTimeMillis::new(42);
    let auth = || manager(&pool, &tenant);
    let pins = service.load(auth().await, &package).await.unwrap();
    assert!(
        service
            .change(auth().await, &route, 0, Some(&pins), at)
            .await
            .is_err()
    );
    assert_eq!(
        service.admit(auth().await, &package, at).await.unwrap(),
        pins
    );
    assert!(service.authorize(&tenant, &route, b"DEV-01").await.is_err());
    let rev = service
        .change(auth().await, &route, 0, Some(&pins), at)
        .await
        .unwrap();
    assert!(service.authorize(&tenant, &route, b"DEV-01").await.is_err());
    service
        .grant(auth().await, &route, rev, "DEV-01", at)
        .await
        .unwrap();
    service
        .grant(auth().await, &route, rev, "DEV-01", at)
        .await
        .unwrap();
    assert!(
        service
            .grant(auth().await, &route, rev, "DEV-02", at)
            .await
            .is_err()
    );
    let pin = service.authorize(&tenant, &route, b"DEV-01").await.unwrap();
    assert_eq!(&pin.reader, pins.pins());
    assert_eq!(pin.revision, rev);
    assert!(service.authorize(&tenant, &route, b"dev-01").await.is_err());
    assert!(service.authorize(&tenant, &route, b"DEV-02").await.is_err());
    assert_eq!(
        store
            .find(&tenant, &route.device, &route.channel)
            .await
            .unwrap(),
        None
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn disable_preserves_work_and_the_legacy_route(pool: PgPool) {
    let (route, package) = setup(&pool).await;
    let tenant = TenantId::new("tenant-a").unwrap();
    let store = PostgresProtocolRoutingRepository::new(pool.clone());
    let legacy = ProtocolRouteSelection {
        package: ProtocolPackageRef::new(
            ProtocolPackageId::new("custom.binary").unwrap(),
            ProtocolPackageVersion::new("1").unwrap(),
        ),
        world: ProtocolAdmissionWorld::Identity,
    };
    let original = committed(
        store
            .change(&command(0, Some(legacy.clone())))
            .await
            .unwrap(),
    );
    let service = RecordCommissioning::new(store.clone(), Fixture);
    let at = UnixTimeMillis::new(42);
    let auth = || manager(&pool, &tenant);
    assert!(
        service
            .admit(auth().await, &legacy.package, at)
            .await
            .is_err()
    );
    let old = service.load(auth().await, &legacy.package).await.unwrap();
    assert!(
        service
            .change(auth().await, &route, 0, Some(&old), at)
            .await
            .is_err()
    );
    let release = service.admit(auth().await, &package, at).await.unwrap();
    let rev = service
        .change(auth().await, &route, 0, Some(&release), at)
        .await
        .unwrap();
    service
        .grant(auth().await, &route, rev, "DEV-01", at)
        .await
        .unwrap();
    let pin = service.authorize(&tenant, &route, b"DEV-01").await.unwrap();
    let custody = PostgresRecordCustody::new(pool.clone());
    let packet = telemetry();
    let copy = RecordCopy::new(&tenant, &route.device, &packet[14..64]).unwrap();
    let work = custody
        .accept(
            copy,
            &Proposal {
                period: Some(0),
                received_at: at,
                pin,
            },
        )
        .await
        .unwrap();
    let disabled = service
        .change(auth().await, &route, rev.get(), None, at)
        .await
        .unwrap();
    assert!(service.authorize(&tenant, &route, b"DEV-01").await.is_err());
    assert!(
        service
            .grant(auth().await, &route, rev, "DEV-01", at)
            .await
            .is_err()
    );
    assert_eq!(
        service.current(auth().await, &route).await.unwrap(),
        disabled.get()
    );
    assert_eq!(custody.lookup(copy).await.unwrap(), Some(work));
    let next = service
        .change(auth().await, &route, disabled.get(), Some(&release), at)
        .await
        .unwrap();
    assert!(service.authorize(&tenant, &route, b"DEV-01").await.is_err());
    service
        .grant(auth().await, &route, next, "DEV-01", at)
        .await
        .unwrap();
    assert_eq!(
        store
            .find(&tenant, &route.device, &route.channel)
            .await
            .unwrap(),
        Some(original)
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn selection_serializes_and_rechecks_registration_and_authority(pool: PgPool) {
    let (route, package) = setup(&pool).await;
    let tenant = TenantId::new("tenant-a").unwrap();
    let other = TenantId::new("tenant-b").unwrap();
    let service = RecordCommissioning::new(
        PostgresProtocolRoutingRepository::new(pool.clone()),
        Fixture,
    );
    let at = UnixTimeMillis::new(42);
    let auth = || manager(&pool, &tenant);
    let release = service.admit(auth().await, &package, at).await.unwrap();
    assert!(
        service
            .change(manager(&pool, &other).await, &route, 0, Some(&release), at)
            .await
            .is_err()
    );
    let plain = RecordRoute {
        device: AssetId::new("plain-asset").unwrap(),
        ..route.clone()
    };
    assert!(
        service
            .change(auth().await, &plain, 0, Some(&release), at)
            .await
            .is_err()
    );
    let left = auth().await;
    let right = auth().await;
    let (a, b) = tokio::join!(
        service.change(left, &route, 0, Some(&release), at),
        service.change(right, &route, 0, Some(&release), at)
    );
    assert_ne!(a.is_ok(), b.is_ok());
    let rev = a.or(b).unwrap();
    assert_eq!(rev.get(), 1);
    service
        .grant(auth().await, &route, rev, "DEV-01", at)
        .await
        .unwrap();
    let second = RecordRoute {
        device: AssetId::new("device-b").unwrap(),
        ..route.clone()
    };
    let second_rev = service
        .change(auth().await, &second, 0, Some(&release), at)
        .await
        .unwrap();
    assert!(
        service
            .grant(auth().await, &second, second_rev, "DEV-01", at)
            .await
            .is_err()
    );
    assert!(service.authorize(&other, &route, b"DEV-01").await.is_err());
    let stale = auth().await;
    sqlx::query!("UPDATE identity.actors SET is_active = FALSE WHERE actor_id = 'operator-a'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        service
            .change(stale, &route, rev.get(), None, at)
            .await
            .is_err()
    );
    sqlx::query!("UPDATE metadata.tenants SET is_active = FALSE WHERE tenant_id = 'tenant-a'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(service.authorize(&tenant, &route, b"DEV-01").await.is_err());
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn socket_generation_orders_retries_cleanup_and_revocation(pool: PgPool) {
    use fleetiq_postgres::PostgresTcpOwner;
    let (route, package) = setup(&pool).await;
    let tenant = TenantId::new("tenant-a").unwrap();
    let service = RecordCommissioning::new(
        PostgresProtocolRoutingRepository::new(pool.clone()),
        Fixture,
    );
    let at = UnixTimeMillis::new(42);
    let auth = || manager(&pool, &tenant);
    let release = service.admit(auth().await, &package, at).await.unwrap();
    let rev = service
        .change(auth().await, &route, 0, Some(&release), at)
        .await
        .unwrap();
    service
        .grant(auth().await, &route, rev, "DEV-01", at)
        .await
        .unwrap();
    let pin = service.authorize(&tenant, &route, b"DEV-01").await.unwrap();
    let claim = || PostgresTcpOwner::claim(&pool, &tenant, &route, b"DEV-01", &pin);
    let (a, b) = tokio::join!(claim(), claim());
    let (a, b) = (a.unwrap(), b.unwrap());
    let (old, new) = if a.generation() < b.generation() {
        (a, b)
    } else {
        (b, a)
    };
    assert!(old.guard().await.is_err());
    old.release().await.unwrap();
    assert!(
        PostgresTcpOwner::claim(&pool, &tenant, &route, b"DEV-02", &pin)
            .await
            .is_err()
    );
    assert!(
        PostgresTcpOwner::claim(
            &pool,
            &TenantId::new("tenant-b").unwrap(),
            &route,
            b"DEV-01",
            &pin
        )
        .await
        .is_err()
    );
    new.guard().await.unwrap().commit().await.unwrap();
    let body = telemetry();
    let copy = RecordCopy::new(&tenant, &route.device, &body[14..64]).unwrap();
    let proposal = Proposal {
        period: Some(0),
        received_at: at,
        pin: pin.clone(),
    };
    assert!(old.custody().accept(copy, &proposal).await.is_err());
    assert!(
        PostgresRecordCustody::new(pool.clone())
            .accept(copy, &proposal)
            .await
            .is_err()
    );
    let committed = new.custody().accept(copy, &proposal).await.unwrap();
    // Lost reply: only a fresh owner can retry the exact committed outcome.
    let next = claim().await.unwrap();
    assert!(new.guard().await.is_err());
    assert_eq!(
        next.custody().accept(copy, &proposal).await.unwrap(),
        committed
    );
    next.release().await.unwrap();
    let last = claim().await.unwrap();
    assert!(last.generation() > next.generation());
    assert!(next.guard().await.is_err());
    revoke_during_settlement(&pool, &last.custody(), copy, &proposal).await;
    assert!(last.guard().await.is_err());
    assert!(last.custody().accept(copy, &proposal).await.is_err());
    assert!(claim().await.is_err());
    assert_eq!(last.custody().lookup(copy).await.unwrap(), Some(committed));
}

fn telemetry() -> Vec<u8> {
    let suite: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../contracts/fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3/vectors/delivery.json"
    ))
    .unwrap();
    suite["packets"]["t800"]["hex"]
        .as_str()
        .unwrap()
        .split_whitespace()
        .map(|b| u8::from_str_radix(b, 16).unwrap())
        .collect()
}

async fn revoke_during_settlement(
    pool: &PgPool,
    store: &PostgresRecordCustody,
    copy: RecordCopy<'_>,
    proposal: &Proposal,
) {
    let mut tx = pool.begin().await.unwrap();
    sqlx::raw_sql(include_str!("revoke.sql"))
        .execute(&mut *tx)
        .await
        .unwrap();
    let revoke = async {
        loop {
            let waiting: bool = sqlx::query_scalar(include_str!("blocked.sql"))
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            if waiting {
                break;
            }
            tokio::task::yield_now().await;
        }
        tx.commit().await.unwrap();
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let (decision, ()) = tokio::join!(store.accept(copy, proposal), revoke);
        assert!(decision.is_err());
    })
    .await
    .unwrap();
}
