//! Verify the original clock before confirming acceptance or a retry.
use super::*;

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn boot_only_verifier_can_deny_the_first_projection_on_retry(pool: PgPool) {
    use fleetiq_ingestion::mqtt::canrover::Ring;
    use fleetiq_postgres::{BootPublication, CanroverTime};
    use std::num::NonZeroU32;

    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.subscribed(false).await.unwrap();
    let first = boot("publish_cbor_hex");
    live.commit(delivery(&first, 100)).await.unwrap();
    let candidate = live
        .host
        .resolve(
            &live.routing,
            live.session.as_ref().unwrap(),
            Publication {
                topic: EVENT,
                qos: 1,
                retained: false,
            },
        )
        .await
        .unwrap();
    let route = &mapping.route.route;
    let creating_boot = NonZeroU32::new(412).unwrap();
    let id = Ring::Event
        .message_id(
            &route.tenant_id,
            &route.device_asset_id,
            &mapping.org,
            &mapping.device.client_id,
            creating_boot,
            1129,
        )
        .unwrap();
    let time = CanroverTime {
        clock: "none",
        source_ms: 850,
        age: None,
        anchor: None,
        published_ms: Some(1_798_105_687_801),
    };
    let retry = BootPublication {
        id: &id,
        boot: creating_boot,
        sequence: 1129,
        received: UnixTimeMillis::new(200),
        payload: &journal_replay(),
        history: true,
        stable: &boot("digest_input_hex"),
        time: Some(time),
    };
    let mut checked = false;
    let result = retry
        .stage(&pool, &candidate, |bytes, history, stored| {
            assert_eq!(bytes, first);
            assert!(!history);
            assert_eq!(
                stored,
                Some(CanroverTime {
                    published_ms: Some(1_798_105_687_800),
                    ..time
                })
            );
            checked = true;
            false
        })
        .await;
    assert!(checked);
    assert!(matches!(result, Err(MqttAuthorizationError::Denied)));
    assert_winner(&pool, &first).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn substituted_valid_clock_prevents_commit_and_receipt(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION ingestion.change_clock ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            NEW.anchor_m := 19601;
            RETURN NEW;
        END
        $$;

        CREATE TRIGGER change_clock
            BEFORE INSERT ON ingestion.canrover_events
            FOR EACH ROW
            EXECUTE FUNCTION ingestion.change_clock ();
    " })
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        live.commit(delivery(&anchor(), 100)).await.unwrap_err(),
        Rejected
    );
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
    sqlx::query("DROP TRIGGER change_clock ON ingestion.canrover_events")
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        live.commit(delivery(&anchor(), 200))
            .await
            .unwrap()
            .1
            .is_some()
    );
    assert_eq!(counts(&pool).await, (1, 1, 1, 0));
}
