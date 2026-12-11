use fleetiq_domain::{
    AssetId, DefinitionVersion, PropertyDefinitionId, PropertyDefinitionRef, PropertyValue,
    PropertyValueKind, SignalTarget, TenantId,
};
use fleetiq_history::{
    StoredPropertyChange,
    archive_work::{ArchiveClaim, ArchiveObject, ArchiveWorkRepository},
    downsampling::{NumericRequest, NumericSpec, SummaryArchiveDecoder, SummaryFailure},
    lifecycle::BudgetAdmission,
    restore::{RestoreClaim, RestoreRepository, RestoreTicket, RestoredSegment},
    summary_read::NumericSummaryView,
};
use fleetiq_postgres::{
    PostgresArchiveWork, PostgresHistoryBudgets, PostgresNumericSummaries, PostgresRestore,
};
use fleetiq_telemetry::{DecodedMeasurement, DecodedObservation, ObservationTimes};
use sqlx::PgPool;

const STAGED_BYTES: &[u8] = b"bounded numeric overlap fixture";

struct SelectedArchive(Vec<StoredPropertyChange>);

impl SummaryArchiveDecoder for SelectedArchive {
    fn decode(
        &self,
        tenant: &TenantId,
        bytes: &[u8],
    ) -> Result<Vec<StoredPropertyChange>, SummaryFailure> {
        assert_eq!(tenant.as_str(), "tenant-a");
        assert_eq!(bytes, STAGED_BYTES);
        Ok(self.0.clone())
    }
}

impl SelectedArchive {
    fn with_decimal(&self, event_ms: i64, decimal: &str) -> Self {
        let mut rows = self.0.clone();
        let change = rows
            .iter_mut()
            .find(|change| {
                change.event_at().get() == event_ms
                    && change.observation().value().kind() == PropertyValueKind::Decimal
            })
            .unwrap();
        let observation = change.observation();
        let replacement = DecodedObservation::new(
            observation.id().clone(),
            observation.tenant_id().clone(),
            observation.source().clone(),
            DecodedMeasurement::new(
                PropertyValue::Decimal(decimal.parse().unwrap()),
                observation.source_unit().cloned(),
                observation.quality(),
            )
            .unwrap(),
            ObservationTimes::new(observation.device_recorded_at(), observation.received_at()),
        );
        *change = StoredPropertyChange::new(
            change.id().clone(),
            replacement,
            change.target().clone(),
            change.event_at(),
            change.first_resolution(),
        )
        .unwrap();
        Self(rows)
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "Keep the setup SQL beside the assertions that exercise the fixture."
)]
async fn stage_archive(
    pool: &PgPool,
    tenant: &TenantId,
) -> Result<(RestoreTicket, SelectedArchive), Box<dyn std::error::Error>> {
    sqlx::raw_sql(include_str!("../property_history/topology.sql"))
        .execute(pool)
        .await?;
    sqlx::raw_sql(indoc::indoc! { r"
        INSERT INTO history.lifecycle_policies (
            tenant_id,
            revision,
            actor_id,
            hot_days,
            archive_days,
            max_jobs,
            max_bytes)
        VALUES (
            'tenant-a',
            1,
            'operator-a',
            7,
            30,
            3,
            8388608);

        INSERT INTO ingestion.accepted_messages (
            tenant_id,
            message_id,
            device_asset_id,
            protocol_package_id,
            protocol_package_version,
            received_at_ms,
            payload)
        VALUES (
            'tenant-a',
            'decimal-1',
            'gateway-1',
            'vendor.protocol',
            '1',
            2000,
            'wire' ::bytea);

        INSERT INTO ingestion.decoded_message_results (
            tenant_id,
            message_id,
            protocol_package_id,
            protocol_package_version,
            observation_count)
        VALUES (
            'tenant-a',
            'decimal-1',
            'vendor.protocol',
            '1',
            2);

        INSERT INTO ingestion.decoded_observations (
            tenant_id,
            message_id,
            protocol_package_id,
            protocol_package_version,
            output_index,
            endpoint_id,
            signal_id,
            device_recorded_at_ms,
            value_kind,
            value_decimal,
            quality)
        SELECT 'tenant-a',
            'decimal-1',
            'vendor.protocol',
            '1',
            n,
            'can-primary',
            'exact',
            event_ms,
            'decimal',
            value,
            'good'
        FROM (
        VALUES (0, 1000, 1.2300::numeric),
            (1, 2000, 1e260::numeric)) AS evidence (n, event_ms, value);

        INSERT INTO history.asset_property_changes (
            tenant_id,
            message_id,
            protocol_package_id,
            protocol_package_version,
            output_index,
            binding_id,
            binding_revision,
            event_time_basis,
            event_at_ms,
            resolution_effective_at_ms,
            resolution_known_at_ms)
        VALUES
            (
                'tenant-a',
                'decimal-1',
                'vendor.protocol',
                '1',
                0,
                'binding-decimal',
                1,
                'device_recorded',
                1000,
                1000,
                150),
            (
                'tenant-a',
                'decimal-1',
                'vendor.protocol',
                '1',
                1,
                'binding-decimal',
                1,
                'device_recorded',
                2000,
                2000,
                150);
        " })
    .execute(pool)
    .await?;

    let archives = PostgresArchiveWork::new(pool.clone());
    let ArchiveClaim::Claimed(selection) = archives.claim(tenant).await? else {
        panic!("archive selection expected");
    };
    let digest: Vec<u8> =
        sqlx::query_scalar!("SELECT sha256 ($1::bytea) AS \"digest!\"", STAGED_BYTES)
            .fetch_one(pool)
            .await?;
    let object = ArchiveObject::new(
        digest.try_into().unwrap(),
        i64::try_from(STAGED_BYTES.len())?,
    )?;
    assert!(archives.complete(&selection, object).await?);
    let restore = PostgresRestore::new(pool.clone());
    let ticket = restore.request(tenant, selection.job_id, 0).await?;
    let RestoreClaim::Claimed(lease) = restore.claim(tenant, ticket).await? else {
        panic!("restore claim expected");
    };
    let segment = RestoredSegment::new(STAGED_BYTES.to_vec(), selection.changes.clone())?;
    assert!(restore.complete(&lease, &segment).await?);
    Ok((ticket, SelectedArchive(selection.changes)))
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn numeric_overlap_admits_both_sides_before_comparing_or_discarding(
    pool: PgPool,
) -> Result<(), Box<dyn std::error::Error>> {
    let tenant = TenantId::new("tenant-a")?;
    let (ticket, selected) = stage_archive(&pool, &tenant).await?;
    let budgets = PostgresHistoryBudgets::new(pool.clone());
    let BudgetAdmission::Reserved(reservation) = budgets.reserve(&tenant, 2_097_152).await? else {
        panic!("numeric summary admission expected");
    };
    let target = SignalTarget::new(
        AssetId::new("asset-a")?,
        PropertyDefinitionRef::new(
            PropertyDefinitionId::new("exact.decimal")?,
            DefinitionVersion::new(1)?,
        ),
    );
    let request = |start, end| {
        NumericRequest::new(
            tenant.clone(),
            target.clone(),
            NumericSpec::new(start, end, 1000).unwrap(),
            Some(ticket),
        )
    };
    let repo = PostgresNumericSummaries::new(pool.clone());

    let valid_hot = request(1000, 2000);
    for incomplete in [
        SelectedArchive(selected.0[1..].to_vec()),
        SelectedArchive(vec![selected.0[0].clone(); selected.0.len()]),
    ] {
        assert_eq!(
            repo.publish(repo.capture(&valid_hot, reservation).await?, &incomplete)
                .await,
            Err(SummaryFailure::CoverageUnavailable),
            "a missing member fails even when a duplicate preserves the decoded count"
        );
    }
    assert!(repo.read_summary(&valid_hot, None).await?.is_none());
    let outside = selected.with_decimal(1000, &format!("1.23{}", "0".repeat(255)));
    assert_eq!(
        repo.publish(repo.capture(&valid_hot, reservation).await?, &outside)
            .await,
        Err(SummaryFailure::InputLimit),
        "an equal restored copy with scale 257 is still over the limit"
    );
    let conflict = selected.with_decimal(1000, "1.24");
    assert_eq!(
        repo.publish(repo.capture(&valid_hot, reservation).await?, &conflict)
            .await,
        Err(SummaryFailure::InvalidEvidence),
        "an admitted conflicting overlap still fails"
    );
    let receipt = repo
        .publish(repo.capture(&valid_hot, reservation).await?, &selected)
        .await?;
    let equivalent = selected.with_decimal(1000, "1.23");
    assert_eq!(
        repo.publish(repo.capture(&valid_hot, reservation).await?, &equivalent)
            .await?,
        receipt
    );
    let summary = repo.read_summary(&valid_hot, Some(receipt)).await?.unwrap();
    let bucket = &summary.buckets[0];
    assert_eq!((bucket.total, bucket.count), (1, 1));
    assert_eq!(bucket.sum.to_plain_string(), "1.23");
    let stored = sqlx::query_scalar!(
        "SELECT body FROM history.numeric_summaries WHERE series_id = $1",
        receipt.series
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        stored,
        serde_json::json!({
            "algorithm": "numeric-fixed-v1",
            "kind": "decimal",
            "unit": null,
            "coverage": {
                "scope": "hot_and_selected_manifest_snapshot",
                "manifest_id": ticket.manifest().to_string(),
                "restore_generation": ticket.generation().to_string(),
            },
            "inputs": [{
                "id": r#"["decimal-1","vendor.protocol","1",0,"binding-decimal","1","device_recorded"]"#,
                "event_at_ms": "1000",
                "value": "1.23",
                "quality": "good",
            }],
            "buckets": [{
                "start_ms": "1000",
                "end_ms": "2000",
                "total": 1,
                "count": 1,
                "excluded": 0,
                "min": "1.23",
                "max": "1.23",
                "sum": "1.23",
            }],
        })
    );

    let invalid_hot = request(2000, 3000);
    for (restored, message) in [
        ("10000e256", "numerically equal restored overlap"),
        ("1", "conflicting restored overlap"),
    ] {
        let restored = selected.with_decimal(2000, restored);
        assert_eq!(
            repo.publish(repo.capture(&invalid_hot, reservation).await?, &restored)
                .await,
            Err(SummaryFailure::InputLimit),
            "an over-limit hot sample fails before comparison with {message}"
        );
    }
    assert!(repo.read_summary(&invalid_hot, None).await?.is_none());
    budgets.release(&tenant, reservation).await?;
    Ok(())
}
