use super::*;
use fleetiq_postgres::CanroverBatch;
use serde_json::Value;

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn anchor_quality_requires_an_explicit_grant(pool: PgPool) {
    let public: bool =
        sqlx::query_scalar("SELECT has_function_privilege('public', $1::text, 'EXECUTE')")
            .bind("ingestion.canrover_anchor_quality(ingestion.canrover_events, jsonb)")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!public);
}

async fn first_turn(pool: &PgPool) -> (Mapping, BrokerPolicy) {
    let (mapping, policy) = provision_sender(pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &Unsynced,
    );
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    live.commit(input(&estimated(), LIVE, 0, 50)).await.unwrap();
    drop(live);
    (mapping, policy)
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn estimated_batches_are_confined_to_the_original_assignment(pool: PgPool) {
    use fleetiq_ingestion::{ProtocolRouteCommand, ProtocolRouteWrite};
    let (mut mapping, policy) = first_turn(&pool).await;
    let route = mapping.route.route;
    let ProtocolRouteWrite::Committed(route) = PostgresProtocolRoutingRepository::new(pool.clone())
        .change(&ProtocolRouteCommand {
            tenant_id: route.tenant_id,
            device_asset_id: route.device_asset_id,
            channel_id: ProtocolChannelId::new("another-channel").unwrap(),
            expected_revision: 0,
            selection: route.selection,
            actor_id: route.actor_id,
            recorded_at: route.recorded_at,
        })
        .await
        .unwrap()
    else {
        panic!("second channel was not committed")
    };
    mapping.route.route = route;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut other = connection(&pool, &mut host, &mapping, &policy);
    other.subscribed(false).await.unwrap();
    let permit = other
        .host
        .adapter_permit(other.session.as_ref().unwrap())
        .unwrap();
    assert_eq!(
        CanroverBatch::load(&pool, &permit, BOOT, 2)
            .await
            .unwrap_err(),
        MqttAuthorizationError::Denied
    );
    assert_eq!(CanroverBatch::estimated(&pool, &permit).await.unwrap(), []);
}

async fn append(pool: &PgPool, context: &Value, body: &Value) -> Result<(), sqlx::Error> {
    sqlx::query(indoc::indoc! {r"
        INSERT INTO ingestion.canrover_corrections (
            tenant_id,
            message_id,
            rev,
            context,
            body)
        SELECT tenant_id,
            message_id,
            ($2::jsonb ->> 'rev')::integer,
            $1,
            $2
        FROM ingestion.canrover_normalisations
        "})
    .bind(context)
    .bind(body)
    .execute(pool)
    .await?;
    Ok(())
}

async fn reject(pool: &PgPool, context: &Value, body: &Value) {
    let error = append(pool, context, body).await.unwrap_err();
    assert_eq!(
        error.as_database_error().unwrap().code().as_deref(),
        Some("23514")
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn revision_and_cursor_inserts_require_one_real_forward_step(pool: PgPool) {
    first_turn(&pool).await;
    let (mut context, mut body): (Value, Value) = sqlx::query_as(indoc::indoc! {r"
        SELECT context,
            body
        FROM ingestion.canrover_latest_decoded
        "})
    .fetch_one(&pool)
    .await
    .unwrap();
    body["rev"] = json!(2);
    let mut equivalent = context.clone();
    equivalent["resolution"]["basis"]["extension"] = json!(1);
    reject(&pool, &equivalent, &body).await;

    let upper = body["tq"]["hi"].as_u64().unwrap() - 1;
    context["resolution"]["basis"]["hi"] = json!(upper);
    body["tq"]["hi"] = json!(upper);
    for (field, invalid) in [
        ("/rev", json!(3)),
        ("/history", json!(true)),
        ("/frames/0/data/0", json!(3)),
        ("/samples/0/v", json!(3)),
    ] {
        let mut changed = body.clone();
        *changed.pointer_mut(field).unwrap() = invalid;
        reject(&pool, &context, &changed).await;
    }
    append(&pool, &context, &body).await.unwrap();
    for (rev, expected) in [(3, "23503"), (2, "23505")] {
        let error = sqlx::query(indoc::indoc! {r"
            INSERT INTO ingestion.canrover_publications (
                tenant_id,
                message_id,
                correction_rev)
            SELECT tenant_id,
                message_id,
                $1
            FROM ingestion.canrover_normalisations
            "})
        .bind(rev)
        .execute(&pool)
        .await
        .unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some(expected)
        );
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn committed_outputs_require_the_matching_revision_and_position(pool: PgPool) {
    first_turn(&pool).await;
    for (revision, index, expected) in [(1, 1_i64, "23514"), (1, 2048, "23514"), (2, 2048, "23503")]
    {
        let error = sqlx::query!(
            r"
            INSERT INTO ingestion.decoded_observations (
                tenant_id,
                message_id,
                protocol_package_id,
                protocol_package_version,
                decoded_revision,
                output_index,
                endpoint_id,
                signal_id,
                device_recorded_at_ms,
                value_kind,
                value_integer,
                source_unit,
                quality)
            SELECT tenant_id,
                message_id,
                protocol_package_id,
                protocol_package_version,
                $1,
                $2,
                endpoint_id,
                signal_id,
                device_recorded_at_ms,
                value_kind,
                value_integer,
                source_unit,
                quality
            FROM ingestion.decoded_observations
            ",
            revision,
            index
        )
        .execute(&pool)
        .await
        .unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some(expected)
        );
    }
    let error = sqlx::query!(
        r"
        INSERT INTO ingestion.decoded_message_results (
            tenant_id,
            message_id,
            protocol_package_id,
            protocol_package_version,
            observation_count,
            decoded_revision,
            canrover_message_id,
            correction_rev)
        SELECT tenant_id,
            message_id,
            protocol_package_id,
            protocol_package_version,
            observation_count,
            2,
            message_id,
            2
        FROM ingestion.decoded_message_results
        "
    )
    .execute(&pool)
    .await
    .unwrap_err();
    assert_eq!(
        error.as_database_error().unwrap().constraint(),
        Some("fk_decoded_result_correction")
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn projection_and_reconsideration_work_with_restricted_roles(pool: PgPool) {
    use super::super::super::inspect::{drain_semantics, inspector};
    first_turn(&pool).await;
    let _app = inspector(&pool).await;
    drain_semantics(&pool, &[fleetiq_history::SemanticTick::Completed]).await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::raw_sql(include_str!("projection_grants.sql"))
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
}
