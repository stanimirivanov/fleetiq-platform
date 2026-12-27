//! One synthetic FMS route with independent broker and PostgreSQL evidence.
use super::*;
use fleetiq_domain::ExternalIdentifierAuthority;
use fleetiq_ingestion::mqtt::MqttAuthorizationError::{Denied, Unavailable};
use fleetiq_ingestion::{
    ProtocolChannelId, ProtocolRouteCommand, ProtocolRouteSelection, ProtocolRouteWrite,
    ProtocolRoutingRepository, ProtocolRoutingService, ProtocolSessionRoute,
    mqtt::canrover::{
        Access, BrokerPolicy, Commissioning, Effect, Grant, Mapping, Norm, Peer, Publication,
        Session, Subscriber,
    },
};
use fleetiq_postgres::{PostgresCanroverCommit, PostgresProtocolRoutingRepository};

const EVENT: &str = "fms/v1/demo/dev/CR1-000017/evt";
const ACK: &str = "fms/v1/demo/dev/CR1-000017/ack";
type Routing = ProtocolRoutingService<PostgresProtocolRoutingRepository>;

fn device() -> Peer {
    Peer {
        principal: "device-cert".into(),
        client_id: "CR1-000017".into(),
    }
}

fn normaliser() -> Peer {
    Peer {
        principal: "host-cert".into(),
        client_id: "normaliser".into(),
    }
}

// Effective ACL from the broker administrator, independent of host mapping.
fn policy() -> BrokerPolicy {
    let mut grants = vec![
        Grant {
            peer: normaliser(),
            access: Access::Publish,
            topic: ACK.into(),
        },
        Grant {
            peer: device(),
            access: Access::Receive,
            topic: ACK.into(),
        },
    ];
    for suffix in [
        "status", "meta", "tlm/live", "tlm/hist", "evt", "alm", "diag", "recover",
    ] {
        let topic = format!("fms/v1/demo/dev/CR1-000017/{suffix}");
        grants.push(Grant {
            peer: device(),
            access: Access::Publish,
            topic: topic.clone(),
        });
        grants.push(Grant {
            peer: normaliser(),
            access: Access::Receive,
            topic,
        });
    }
    BrokerPolicy {
        broker: "broker-a".into(),
        grants,
    }
}

async fn provision(pool: &PgPool) -> (Routing, Mapping) {
    let work = seed(pool).await;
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
            'canrover',
            'lab',
            'CR1-000017')
        " })
    .execute(pool)
    .await
    .unwrap();
    let routes = PostgresProtocolRoutingRepository::new(pool.clone());
    let command = ProtocolRouteCommand {
        tenant_id: work.message.tenant_id().clone(),
        device_asset_id: work.message.device_asset_id().clone(),
        channel_id: ProtocolChannelId::new("fms-lab").unwrap(),
        expected_revision: 0,
        selection: Some(ProtocolRouteSelection {
            package: work.message.protocol_package().clone(),
            world: work.context.world,
        }),
        actor_id: ActorId::new("operator-a").unwrap(),
        recorded_at: UnixTimeMillis::new(100),
    };
    let ProtocolRouteWrite::Committed(route) = routes.change(&command).await.unwrap() else {
        panic!("failed to provision test route")
    };
    let release = PostgresProtocolPackageCatalog::new(pool.clone())
        .find(&route.tenant_id, work.message.protocol_package())
        .await
        .unwrap()
        .unwrap();
    let mapping = Mapping {
        org: "demo".into(),
        device: device(),
        normaliser: normaliser(),
        authority: ExternalIdentifierAuthority::new("lab").unwrap(),
        route: ProtocolSessionRoute { route, release },
        norm: std::collections::BTreeSet::new(),
    };
    (Routing::new(routes), mapping)
}

fn subscriber(mapping: &Mapping) -> Subscriber<'_> {
    Subscriber {
        broker: "broker-a",
        peer: &mapping.normaliser,
        tenant: &mapping.route.route.tenant_id,
        channel: &mapping.route.route.channel_id,
    }
}

fn event() -> Publication<'static> {
    Publication {
        topic: EVENT,
        qos: 1,
        retained: false,
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn topic_selects_the_registered_release_without_a_payload_identifier(pool: PgPool) {
    let (routing, mapping) = provision(&pool).await;
    let mut host = Commissioning::new("broker-a".into(), vec![]).unwrap();
    let session = host
        .commission(&routing, mapping.clone(), &policy(), subscriber(&mapping))
        .await
        .unwrap();
    let delivery = host.resolve(&routing, &session, event()).await.unwrap();
    assert_eq!(delivery.mapping().route, mapping.route);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn a_fixed_did_cannot_move_to_another_principal_even_with_matching_grants(pool: PgPool) {
    let (routing, mapping) = provision(&pool).await;
    let mut host = Commissioning::new("broker-a".into(), vec![]).unwrap();
    let old = host
        .commission(&routing, mapping.clone(), &policy(), subscriber(&mapping))
        .await
        .unwrap();
    let mut replacement = mapping.clone();
    replacement.device.principal = "replacement".into();
    let mut updated = policy();
    for grant in &mut updated.grants {
        if grant.peer == device() {
            grant.peer = replacement.device.clone();
        }
    }
    assert!(
        host.commission(
            &routing,
            replacement.clone(),
            &updated,
            subscriber(&replacement)
        )
        .await
        .is_err()
    );
    assert!(host.resolve(&routing, &old, event()).await.is_err());
    assert!(
        host.commission(&routing, mapping.clone(), &policy(), subscriber(&mapping))
            .await
            .is_err()
    );
}

async fn connected(routing: &Routing, mapping: &Mapping) -> (Commissioning, Session) {
    let mut host = Commissioning::new("broker-a".into(), vec![]).unwrap();
    let session = host
        .commission(routing, mapping.clone(), &policy(), subscriber(mapping))
        .await
        .unwrap();
    (host, session)
}

async fn install_effects(pool: &PgPool) {
    sqlx::query(indoc::indoc! { r"
        CREATE TABLE lab_effects (
            id bigint)
        " })
    .execute(pool)
    .await
    .unwrap();
}

async fn staged(pool: &PgPool) -> PostgresCanroverCommit {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(indoc::indoc! { r"
        INSERT INTO lab_effects
        SELECT 1
        " })
    .execute(&mut *tx)
    .await
    .unwrap();
    PostgresCanroverCommit::new(tx)
}

async fn count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM lab_effects")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn retire(pool: &PgPool, mapping: &Mapping) {
    let route = &mapping.route.route;
    let command = ProtocolRouteCommand {
        tenant_id: route.tenant_id.clone(),
        device_asset_id: route.device_asset_id.clone(),
        channel_id: route.channel_id.clone(),
        expected_revision: route.revision.get(),
        selection: None,
        actor_id: route.actor_id.clone(),
        recorded_at: UnixTimeMillis::new(101),
    };
    let routes = PostgresProtocolRoutingRepository::new(pool.clone());
    assert!(matches!(
        routes.change(&command).await.unwrap(),
        ProtocolRouteWrite::Committed(_)
    ));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn retirement_rolls_back_pending_writes_and_blocks_queued_effects_without_changing_history(
    pool: PgPool,
) {
    install_effects(&pool).await;
    let (routing, mapping) = provision(&pool).await;
    let (mut host, session) = connected(&routing, &mapping).await;
    let first = host.resolve(&routing, &session, event()).await.unwrap();
    let committed = host.commit(first, None, staged(&pool).await).await.unwrap();
    assert_eq!(
        host.authorize(&routing, &committed, Effect::Receipt)
            .await
            .unwrap()
            .topic(),
        ACK
    );
    assert_eq!(
        host.authorize(&routing, &committed, Effect::Settle)
            .await
            .unwrap()
            .topic(),
        EVENT
    );
    let next = host.resolve(&routing, &session, event()).await.unwrap();
    let tx = staged(&pool).await;
    retire(&pool, &mapping).await;
    assert!(host.commit(next, None, tx).await.is_err());
    assert_eq!(count(&pool).await, 1);
    for effect in [Effect::Receipt, Effect::Settle] {
        assert!(host.authorize(&routing, &committed, effect).await.is_err());
    }
    assert!(host.resolve(&routing, &session, event()).await.is_err());
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn snapshots_and_live_copies_cannot_gain_receipts_and_norm_requires_its_own_grant(
    pool: PgPool,
) {
    let (routing, mut mapping) = provision(&pool).await;
    let mut host = Commissioning::new("broker-a".into(), vec![]).unwrap();
    assert!(mapping.norm.insert(Norm::Event));
    assert!(
        host.commission(&routing, mapping.clone(), &policy(), subscriber(&mapping))
            .await
            .is_err()
    );
    let mut grants = policy();
    let output = "fms/v1/demo/norm/CR1-000017/evt";
    grants.grants.push(Grant {
        peer: normaliser(),
        access: Access::Publish,
        topic: output.into(),
    });
    let session = host
        .commission(&routing, mapping.clone(), &grants, subscriber(&mapping))
        .await
        .unwrap();
    for (topic, qos, retained) in [
        ("fms/v1/demo/dev/CR1-000017/status", 1, true),
        ("fms/v1/demo/dev/CR1-000017/meta", 1, true),
        ("fms/v1/demo/dev/CR1-000017/tlm/live", 0, false),
        (EVENT, 1, false),
    ] {
        let input = Publication {
            topic,
            qos,
            retained,
        };
        let delivery = host.resolve(&routing, &session, input).await.unwrap();
        let tx = PostgresCanroverCommit::new(pool.begin().await.unwrap());
        let committed = host.commit(delivery, Some("CR1-000017"), tx).await.unwrap();
        assert_eq!(
            host.authorize(&routing, &committed, Effect::Receipt)
                .await
                .is_ok(),
            topic == EVENT
        );
        assert_eq!(
            host.authorize(&routing, &committed, Effect::Settle)
                .await
                .is_ok(),
            qos == 1
        );
        assert!(
            host.authorize(&routing, &committed, Effect::Publish(Norm::Telemetry))
                .await
                .is_err()
        );
        if topic == EVENT {
            assert_eq!(
                host.authorize(&routing, &committed, Effect::Publish(Norm::Event))
                    .await
                    .unwrap()
                    .topic(),
                output
            );
        }
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn missing_or_foreign_grants_and_mismatched_subscriber_fail_closed(pool: PgPool) {
    let (routing, m) = provision(&pool).await;
    let mut host = Commissioning::new("broker-a".into(), vec![]).unwrap();
    let mut wrong_id = normaliser();
    wrong_id.client_id = "another-host".into();
    let mut wrong_principal = normaliser();
    wrong_principal.principal = "foreign-cert".into();
    for subscriber in [
        Subscriber {
            broker: "broker-b",
            ..subscriber(&m)
        },
        Subscriber {
            peer: &wrong_id,
            ..subscriber(&m)
        },
        Subscriber {
            peer: &wrong_principal,
            ..subscriber(&m)
        },
        Subscriber {
            tenant: &TenantId::new("tenant-b").unwrap(),
            ..subscriber(&m)
        },
        Subscriber {
            channel: &ProtocolChannelId::new("foreign").unwrap(),
            ..subscriber(&m)
        },
    ] {
        assert!(
            host.commission(&routing, m.clone(), &policy(), subscriber)
                .await
                .is_err()
        );
    }
    for i in 0..policy().grants.len() {
        let mut missing = policy();
        let original = missing.grants.remove(i);
        assert!(
            host.commission(&routing, m.clone(), &missing, subscriber(&m))
                .await
                .is_err()
        );
        let mut other = original.peer.clone();
        other.client_id = "CR1-000018".into();
        for change in [
            Grant {
                peer: other,
                ..original.clone()
            },
            Grant {
                peer: if original.peer == device() {
                    normaliser()
                } else {
                    device()
                },
                ..original.clone()
            },
            Grant {
                topic: "fms/v1/demo/dev/+/ack".into(),
                ..original
            },
        ] {
            let mut changed = missing.clone();
            changed.grants.push(change);
            assert!(
                host.commission(&routing, m.clone(), &changed, subscriber(&m))
                    .await
                    .is_err()
            );
        }
    }
    let mut extra = policy();
    extra.grants.push(Grant {
        peer: device(),
        access: Access::Publish,
        topic: ACK.into(),
    });
    assert!(
        host.commission(&routing, m.clone(), &extra, subscriber(&m))
            .await
            .is_err()
    );
    let mut foreign = policy();
    foreign.broker = "broker-b".into();
    assert!(
        host.commission(&routing, m.clone(), &foreign, subscriber(&m))
            .await
            .is_err()
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn matching_broker_policy_cannot_override_registration_tenant_or_release(pool: PgPool) {
    let (routing, m) = provision(&pool).await;
    let mut tenant = m.clone();
    tenant.route.route.tenant_id = TenantId::new("tenant-b").unwrap();
    let mut device = m.clone();
    device.route.route.device_asset_id = AssetId::new("device-b").unwrap();
    let mut issuer = m.clone();
    issuer.authority = ExternalIdentifierAuthority::new("other").unwrap();
    let mut revision = m.clone();
    revision.route.route.revision = 2.try_into().unwrap();
    let mut package = m.clone();
    package.route.route.selection.as_mut().unwrap().package = ProtocolPackageRef::new(
        ProtocolPackageId::new("other").unwrap(),
        ProtocolPackageVersion::new("1").unwrap(),
    );
    let mut artifact = m.clone();
    artifact.route.release = ProtocolPackageRelease::new(
        m.route.route.tenant_id.clone(),
        m.route.release.package().clone(),
        ProtocolArtifact::new(vec![2]).unwrap().digest(),
        m.route.release.artifact_size_bytes(),
    );
    let mut world = m.clone();
    world.route.route.selection.as_mut().unwrap().world = ProtocolAdmissionWorld::Runtime;
    for changed in [tenant, device, issuer, revision, package, artifact, world] {
        let mut host = Commissioning::new("broker-a".into(), vec![]).unwrap();
        assert!(
            host.commission(&routing, changed.clone(), &policy(), subscriber(&changed))
                .await
                .is_err()
        );
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn foreign_topics_invalid_flags_and_conflicting_claims_never_select_a_route(pool: PgPool) {
    let (routing, mapping) = provision(&pool).await;
    let (mut host, session) = connected(&routing, &mapping).await;
    for topic in [
        "fms/v1/other/dev/CR1-000017/evt",
        "fms/v1/demo/dev/CR1-000018/evt",
        "fms/v1/demo/dev/CR1-000017/evt/",
        "fms/v1/demo/dev/CR1-000017/cmd",
        "fms/v1/demo/dev/CR1-000017/res",
        "fms/v1/demo/dev/CR1-000017/meta",
        "fms/v1/demo/dev/CR1-000017/#",
        "fms/v1/demo/norm/CR1-000017/evt",
        ACK,
    ] {
        assert!(
            host.resolve(&routing, &session, Publication { topic, ..event() })
                .await
                .is_err()
        );
    }
    for input in [
        Publication { qos: 0, ..event() },
        Publication { qos: 2, ..event() },
        Publication {
            retained: true,
            ..event()
        },
    ] {
        assert!(host.resolve(&routing, &session, input).await.is_err());
    }
    let candidate = host.resolve(&routing, &session, event()).await.unwrap();
    let tx = PostgresCanroverCommit::new(pool.begin().await.unwrap());
    assert!(
        host.commit(candidate, Some("CR1-000018"), tx)
            .await
            .is_err()
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn reconnect_and_broker_revocation_fence_callbacks_commits_and_queued_replies(pool: PgPool) {
    let (routing, mapping) = provision(&pool).await;
    let (mut host, mut session) = connected(&routing, &mapping).await;
    for reconnect in [true, false] {
        let pending = host.resolve(&routing, &session, event()).await.unwrap();
        let candidate = host.resolve(&routing, &session, event()).await.unwrap();
        let tx = PostgresCanroverCommit::new(pool.begin().await.unwrap());
        let queued = host.commit(candidate, None, tx).await.unwrap();
        let next = if reconnect {
            Some(
                host.commission(&routing, mapping.clone(), &policy(), subscriber(&mapping))
                    .await
                    .unwrap(),
            )
        } else {
            host.revoke();
            None
        };
        assert!(host.resolve(&routing, &session, event()).await.is_err());
        let tx = PostgresCanroverCommit::new(pool.begin().await.unwrap());
        assert_eq!(host.commit(pending, None, tx).await.unwrap_err(), Denied);
        assert!(
            host.authorize(&routing, &queued, Effect::Receipt)
                .await
                .is_err()
        );
        if let Some(next) = next {
            session = next;
        }
    }
    for mut disabled in [
        host,
        Commissioning::new("broker-a".into(), vec!["CR1-000017".into()]).unwrap(),
    ] {
        assert!(
            disabled
                .commission(&routing, mapping.clone(), &policy(), subscriber(&mapping))
                .await
                .is_err()
        );
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn suspension_and_identifier_removal_at_commit_fence_the_session(pool: PgPool) {
    let (routing, mapping) = provision(&pool).await;
    for change in [SUSPEND, UNREGISTER] {
        let (mut host, session) = connected(&routing, &mapping).await;
        let pending = host.resolve(&routing, &session, event()).await.unwrap();
        let candidate = host.resolve(&routing, &session, event()).await.unwrap();
        let tx = PostgresCanroverCommit::new(pool.begin().await.unwrap());
        let queued = host.commit(candidate, None, tx).await.unwrap();
        sqlx::query(change).execute(&pool).await.unwrap();
        let tx = PostgresCanroverCommit::new(pool.begin().await.unwrap());
        assert_eq!(host.commit(pending, None, tx).await.unwrap_err(), Denied);
        assert!(
            host.authorize(&routing, &queued, Effect::Receipt)
                .await
                .is_err()
        );
        sqlx::query("UPDATE metadata.tenants SET is_active = TRUE WHERE tenant_id = 'tenant-a'")
            .execute(&pool)
            .await
            .unwrap();
        assert!(host.resolve(&routing, &session, event()).await.is_err());
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn retirement_after_commit_is_observed_at_reply_without_another_delivery(pool: PgPool) {
    let (routing, mapping) = provision(&pool).await;
    let (mut host, session) = connected(&routing, &mapping).await;
    let candidate = host.resolve(&routing, &session, event()).await.unwrap();
    let tx = PostgresCanroverCommit::new(pool.begin().await.unwrap());
    let committed = host.commit(candidate, None, tx).await.unwrap();
    retire(&pool, &mapping).await;
    assert!(
        host.authorize(&routing, &committed, Effect::Receipt)
            .await
            .is_err()
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn failed_policy_refresh_fences_a_queued_reply_even_while_the_database_route_is_current(
    pool: PgPool,
) {
    let (routing, m) = provision(&pool).await;
    let (mut host, session) = connected(&routing, &m).await;
    let candidate = host.resolve(&routing, &session, event()).await.unwrap();
    let tx = PostgresCanroverCommit::new(pool.begin().await.unwrap());
    let committed = host.commit(candidate, None, tx).await.unwrap();
    let mut withdrawn = policy();
    withdrawn
        .grants
        .retain(|g| g.topic != ACK || g.access != Access::Publish);
    assert!(
        host.commission(&routing, m.clone(), &withdrawn, subscriber(&m))
            .await
            .is_err()
    );
    assert!(
        host.authorize(&routing, &committed, Effect::Receipt)
            .await
            .is_err()
    );
    assert!(host.resolve(&routing, &session, event()).await.is_err());
}

const SUSPEND: &str = "UPDATE metadata.tenants SET is_active = FALSE WHERE tenant_id = 'tenant-a'";
const UNREGISTER: &str =
    "DELETE FROM metadata.asset_external_identifiers WHERE tenant_id = 'tenant-a'";

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn reply_rechecks_current_tenant_and_registration_without_an_intervening_commit(
    pool: PgPool,
) {
    let (routing, mapping) = provision(&pool).await;
    for change in [SUSPEND, UNREGISTER] {
        let (mut host, session) = connected(&routing, &mapping).await;
        let candidate = host.resolve(&routing, &session, event()).await.unwrap();
        let tx = PostgresCanroverCommit::new(pool.begin().await.unwrap());
        let queued = host.commit(candidate, None, tx).await.unwrap();
        sqlx::query(change).execute(&pool).await.unwrap();
        assert_eq!(
            host.authorize(&routing, &queued, Effect::Receipt)
                .await
                .unwrap_err(),
            Denied
        );
        sqlx::query("UPDATE metadata.tenants SET is_active = TRUE WHERE tenant_id = 'tenant-a'")
            .execute(&pool)
            .await
            .unwrap();
        assert!(host.resolve(&routing, &session, event()).await.is_err());
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn commit_waits_for_each_mutable_authority_and_rolls_back_after_losing_registration(
    pool: PgPool,
) {
    install_effects(&pool).await;
    let (routing, mapping) = provision(&pool).await;
    let (mut host, session) = connected(&routing, &mapping).await;
    for change in [
        SUSPEND,
        "SELECT revision FROM ingestion.protocol_route_heads FOR UPDATE",
        UNREGISTER,
    ] {
        let candidate = host.resolve(&routing, &session, event()).await.unwrap();
        let tx = staged(&pool).await;
        let mut controller = pool.begin().await.unwrap();
        let pid = sqlx::query_scalar!("SELECT pg_backend_pid() AS \"pid!\"")
            .fetch_one(&mut *controller)
            .await
            .unwrap();
        sqlx::query(change).execute(&mut *controller).await.unwrap();
        let observe = async {
            super::mqtt::blocked_backend(&pool, pid, "transactionid").await;
            if change == UNREGISTER {
                controller.commit().await.unwrap();
            } else {
                controller.rollback().await.unwrap();
            }
        };
        let ((), result) = tokio::time::timeout(std::time::Duration::from_secs(20), async {
            tokio::join!(observe, host.commit(candidate, None, tx))
        })
        .await
        .expect("route commit did not wait for the authority writer");
        if change == UNREGISTER {
            assert_eq!(result.unwrap_err(), Denied);
        } else {
            result.unwrap();
        }
    }
    assert_eq!(count(&pool).await, 2);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn unavailable_lookup_fences_the_connection_until_a_fresh_commission(pool: PgPool) {
    let (routing, mapping) = provision(&pool).await;
    let (mut host, session) = connected(&routing, &mapping).await;
    let unavailable = PgPool::connect_lazy_with((*pool.connect_options()).clone());
    unavailable.close().await;
    let offline = Routing::new(PostgresProtocolRoutingRepository::new(unavailable));
    assert_eq!(
        host.resolve(&offline, &session, event()).await.unwrap_err(),
        Unavailable
    );
    assert_eq!(
        host.resolve(&routing, &session, event()).await.unwrap_err(),
        Denied
    );
    let next = host
        .commission(&routing, mapping.clone(), &policy(), subscriber(&mapping))
        .await
        .unwrap();
    host.resolve(&routing, &next, event()).await.unwrap();
    assert_eq!(
        host.resolve(&routing, &session, event()).await.unwrap_err(),
        Denied
    );
}
