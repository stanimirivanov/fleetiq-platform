use super::{counts, packet, proposal, seed_device};
use fleetiq_domain::{AssetId, TenantId};
use fleetiq_ingestion::tcp_custody::{Claim, Disposition, Reason, RecordCopy, RecordCustody};
use fleetiq_postgres::PostgresRecordCustody;
use sqlx::PgPool;

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn changed_copy_has_its_own_stable_alert(pool: PgPool) {
    seed_device(&pool).await.unwrap();
    let tenant = TenantId::new("tenant-a").unwrap();
    let device = AssetId::new("device-a").unwrap();
    let data = packet("t800");
    let copy = RecordCopy::new(&tenant, &device, &data[14..64]).unwrap();
    let mut bytes = copy.body().to_vec();
    bytes[49] ^= 1;
    let rival = RecordCopy::new(&tenant, &device, &bytes).unwrap();
    let store = PostgresRecordCustody::new(pool.clone());
    let first = store.accept(copy, &proposal(1)).await.unwrap();
    let pin = proposal(2);
    let claim = Claim::valid(rival, &pin);
    let alert = store.settle(&[claim], 0).await.unwrap();
    assert!(
        matches!(alert, Disposition::Quarantined { reason: Reason::ChangedBody, digest, .. } if digest == rival.digest())
    );
    assert_eq!(store.settle(&[claim], 0).await.unwrap(), alert);
    assert_eq!(store.outcome(rival).await.unwrap(), Some(alert));
    assert_eq!(store.lookup(copy).await.unwrap(), Some(first));
    assert_eq!(counts(&pool).await, (2, 1));
}

async fn evidence(pool: &PgPool) -> (i64, i64) {
    let alerts = sqlx::query_scalar("SELECT count(*) FROM ingestion.tcp_quarantine_alerts")
        .fetch_one(pool)
        .await
        .unwrap();
    let claims = sqlx::query_scalar("SELECT count(*) FROM ingestion.tcp_disputed_claims")
        .fetch_one(pool)
        .await
        .unwrap();
    (alerts, claims)
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn joint_dispute_survives_partial_failure_and_isolated_replay(pool: PgPool) {
    super::seed_scopes(&pool).await;
    let tenant = TenantId::new("tenant-a").unwrap();
    let device = AssetId::new("device-a").unwrap();
    let data = packet("t800");
    let copy = RecordCopy::new(&tenant, &device, &data[14..64]).unwrap();
    let mut bytes = copy.body().to_vec();
    bytes[4..8].copy_from_slice(&43u32.to_be_bytes());
    let rival = RecordCopy::new(&tenant, &device, &bytes).unwrap();
    let store = PostgresRecordCustody::new(pool.clone());
    let pin = proposal(1);
    let claims = [Claim::valid(copy, &pin), Claim::valid(rival, &pin)];
    assert!(store.settle(&[claims[0], claims[0]], 0).await.is_err());
    assert_eq!(counts(&pool).await, (0, 0));
    let first = store.settle(&claims, 0).await.unwrap();
    assert!(matches!(
        first,
        Disposition::Quarantined {
            reason: Reason::SequenceCollision,
            ..
        }
    ));
    assert_eq!(evidence(&pool).await, (1, 2));
    sqlx::raw_sql(include_str!("fail_alert.sql"))
        .execute(&pool)
        .await
        .unwrap();
    assert!(store.settle(&claims, 1).await.is_err());
    assert_eq!(store.outcome(rival).await.unwrap(), None);
    assert_eq!(store.outcome(copy).await.unwrap(), Some(first));
    assert_eq!(counts(&pool).await, (1, 0));
    assert_eq!(evidence(&pool).await, (1, 2));
    sqlx::raw_sql(indoc::indoc! { r"
        DROP TRIGGER fail_alert ON ingestion.tcp_quarantine_alerts;
        " })
    .execute(&pool)
    .await
    .unwrap();
    let mut reset = proposal(2);
    reset.period = Some(43);
    assert!(
        store
            .settle(&[Claim::valid(rival, &reset)], 0)
            .await
            .is_err()
    );
    let second = store.settle(&[claims[1]], 0).await.unwrap();
    assert!(matches!(
        second,
        Disposition::Quarantined {
            reason: Reason::SequenceCollision,
            ..
        }
    ));
    assert_eq!(evidence(&pool).await, (2, 2));
    let other = TenantId::new("tenant-b").unwrap();
    let independent = RecordCopy::new(&other, &device, &bytes).unwrap();
    store.accept(independent, &pin).await.unwrap();
    let mut later = bytes.clone();
    later[4..8].copy_from_slice(&44u32.to_be_bytes());
    let fresh = RecordCopy::new(&tenant, &device, &later).unwrap();
    reset.period = Some(44);
    store.accept(fresh, &reset).await.unwrap();
    assert_eq!(
        store
            .settle(&[Claim::valid(rival, &reset)], 0)
            .await
            .unwrap(),
        second
    );
    assert_eq!(counts(&pool).await, (4, 2));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn racing_bodies_have_one_winner_and_one_alert(pool: PgPool) {
    seed_device(&pool).await.unwrap();
    let tenant = TenantId::new("tenant-a").unwrap();
    let device = AssetId::new("device-a").unwrap();
    let data = packet("t800");
    let copy = RecordCopy::new(&tenant, &device, &data[14..64]).unwrap();
    let mut bytes = copy.body().to_vec();
    bytes[49] ^= 1;
    let rival = RecordCopy::new(&tenant, &device, &bytes).unwrap();
    let store = PostgresRecordCustody::new(pool.clone());
    let pin = proposal(1);
    let a = [Claim::valid(copy, &pin)];
    let b = [Claim::valid(rival, &pin)];
    let (one, two) = tokio::join!(store.settle(&a, 0), store.settle(&b, 0));
    let (one, two) = (one.unwrap(), two.unwrap());
    assert_ne!(
        matches!(one, Disposition::Accepted { .. }),
        matches!(two, Disposition::Accepted { .. })
    );
    assert_eq!(store.settle(&a, 0).await.unwrap(), one);
    assert_eq!(store.settle(&b, 0).await.unwrap(), two);
    assert_eq!(counts(&pool).await, (2, 1));
    assert_eq!(evidence(&pool).await, (1, 2));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn permanent_errors_never_gain_work_on_retry(pool: PgPool) {
    seed_device(&pool).await.unwrap();
    let tenant = TenantId::new("tenant-a").unwrap();
    let device = AssetId::new("device-a").unwrap();
    let data = packet("t800");
    let copy = RecordCopy::new(&tenant, &device, &data[14..64]).unwrap();
    let store = PostgresRecordCustody::new(pool.clone());
    let pin = proposal(1);
    let bad = store
        .settle(&[Claim::invalid(copy, &pin)], 0)
        .await
        .unwrap();
    assert!(matches!(
        bad,
        Disposition::Quarantined {
            reason: Reason::InvalidContent,
            ..
        }
    ));
    assert_eq!(
        store.settle(&[Claim::valid(copy, &pin)], 0).await.unwrap(),
        bad
    );
    assert!(store.accept(copy, &pin).await.is_err());
    let mut short = data[14..26].to_vec();
    short[8..12].copy_from_slice(&801u32.to_be_bytes());
    let short = RecordCopy::new(&tenant, &device, &short).unwrap();
    let isolated = store.settle(&[Claim::valid(short, &pin)], 0).await.unwrap();
    assert!(
        matches!(isolated,Disposition::Quarantined{reason:Reason::InvalidContent,digest,..} if digest==short.digest())
    );
    assert_eq!(counts(&pool).await, (2, 0));
    assert_eq!(evidence(&pool).await, (2, 0));
}
