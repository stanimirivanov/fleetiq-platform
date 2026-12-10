//! Observable failures when the public ports return inconsistent results.

use super::*;
use fleetiq_ingestion::PROTOCOL_ADMISSION_POLICY;
use std::error::Error;

fn wrong_package_keys(
    requested: &ProtocolPackageRef,
) -> [(&'static str, TenantId, ProtocolPackageRef); 3] {
    [
        (
            "tenant",
            TenantId::new("tenant-b").unwrap(),
            requested.clone(),
        ),
        (
            "package ID",
            TenantId::new("tenant-a").unwrap(),
            ProtocolPackageRef::new(
                ProtocolPackageId::new("other.package").unwrap(),
                requested.version().clone(),
            ),
        ),
        (
            "package version",
            TenantId::new("tenant-a").unwrap(),
            ProtocolPackageRef::new(
                requested.id().clone(),
                ProtocolPackageVersion::new("2").unwrap(),
            ),
        ),
    ]
}

#[tokio::test]
async fn wrong_catalogue_key_cannot_read_or_admit_a_package() {
    let artifact = artifact();
    let requested = package();
    for (field, tenant, package) in wrong_package_keys(&requested) {
        let memory = Memory {
            catalog_override: Some(ProtocolPackageRelease::new(
                tenant,
                package,
                artifact.digest(),
                artifact.size_bytes(),
            )),
            ..Memory::default()
        };
        *memory.bytes.lock().unwrap() = Some(artifact.clone());
        let service = service(&memory, None);

        let lookup = service.find(grant("tenant-a").await, &requested).await;
        let admission = service
            .admit(
                grant("tenant-a").await,
                &requested,
                ProtocolAdmissionWorld::Runtime,
                UnixTimeMillis::new(10),
            )
            .await;

        assert!(
            matches!(
                lookup,
                Err(ProtocolPackageServiceError::AdapterContractViolation)
            ),
            "lookup catalogue key mismatched on {field}"
        );
        assert!(
            matches!(
                admission,
                Err(ProtocolPackageServiceError::AdapterContractViolation)
            ),
            "admission catalogue key mismatched on {field}"
        );
        assert_eq!(memory.artifact_reads.load(Ordering::SeqCst), 0);
        assert_eq!(memory.calls.load(Ordering::SeqCst), 0);
    }
}

async fn registered_receipt_fixture() -> (Memory, ProtocolAdmission) {
    let memory = Memory::default();
    let artifact = artifact();
    let (release, _) = service(&memory, None)
        .register(
            grant("tenant-a").await,
            package(),
            artifact.digest(),
            &artifact,
        )
        .await
        .unwrap();
    let receipt = ProtocolAdmission {
        release,
        world: ProtocolAdmissionWorld::Runtime,
        policy_version: PROTOCOL_ADMISSION_POLICY,
        actor_id: ActorId::new("operator-a").unwrap(),
        admitted_at: UnixTimeMillis::new(10),
    };
    (memory, receipt)
}

fn mismatched_receipts(
    receipt: &ProtocolAdmission,
) -> impl Iterator<Item = (&'static str, ProtocolAdmission)> {
    let release = &receipt.release;
    let with_release = |tenant, package, digest, length| ProtocolAdmission {
        release: ProtocolPackageRelease::new(tenant, package, digest, length),
        ..receipt.clone()
    };
    let wrong_keys = wrong_package_keys(release.package()).map(|(field, tenant, package)| {
        (
            field,
            with_release(
                tenant,
                package,
                release.artifact_digest(),
                release.artifact_size_bytes(),
            ),
        )
    });
    wrong_keys.into_iter().chain([
        (
            "policy",
            ProtocolAdmission {
                policy_version: receipt.policy_version - 1,
                ..receipt.clone()
            },
        ),
        (
            "world",
            ProtocolAdmission {
                world: ProtocolAdmissionWorld::Identity,
                ..receipt.clone()
            },
        ),
        (
            "digest",
            with_release(
                release.tenant_id().clone(),
                release.package().clone(),
                ProtocolArtifactDigest::from_sha256([0; 32]),
                release.artifact_size_bytes(),
            ),
        ),
        (
            "length",
            with_release(
                release.tenant_id().clone(),
                release.package().clone(),
                release.artifact_digest(),
                NonZeroU64::MIN,
            ),
        ),
    ])
}

#[tokio::test]
async fn mismatched_cached_receipt_does_not_authorize_admission() {
    let (memory, expected) = registered_receipt_fixture().await;
    for (field, receipt) in mismatched_receipts(&expected) {
        let adapter = Memory {
            cached_override: Some(receipt),
            ..memory.clone()
        };
        let result = service(&adapter, None)
            .admit(
                grant("tenant-a").await,
                &package(),
                ProtocolAdmissionWorld::Runtime,
                UnixTimeMillis::new(99),
            )
            .await;
        assert!(
            matches!(
                result,
                Err(ProtocolPackageServiceError::AdapterContractViolation)
            ),
            "cached receipt mismatched on {field}"
        );
    }
    assert_eq!(memory.calls.load(Ordering::SeqCst), 0);
    assert!(memory.receipt.lock().unwrap().is_none());
}

#[tokio::test]
async fn exact_cached_receipt_does_not_hide_missing_stored_artifact() {
    let (memory, receipt) = registered_receipt_fixture().await;
    let adapter = Memory {
        cached_override: Some(receipt),
        ..memory
    };
    *adapter.bytes.lock().unwrap() = None;

    let error = service(&adapter, None)
        .admit(
            grant("tenant-a").await,
            &package(),
            ProtocolAdmissionWorld::Runtime,
            UnixTimeMillis::new(99),
        )
        .await
        .unwrap_err();

    assert!(matches!(error, ProtocolPackageServiceError::NotFound));
    assert_eq!(adapter.calls.load(Ordering::SeqCst), 0);
    assert!(adapter.receipt.lock().unwrap().is_none());
}

#[tokio::test]
async fn exact_cached_receipt_does_not_hide_corrupted_stored_artifact() {
    let (memory, receipt) = registered_receipt_fixture().await;
    let adapter = Memory {
        cached_override: Some(receipt),
        ..memory
    };
    *adapter.bytes.lock().unwrap() =
        Some(ProtocolArtifact::new(b"opaque-fixture-altered-bytes".to_vec()).unwrap());

    let error = service(&adapter, None)
        .admit(
            grant("tenant-a").await,
            &package(),
            ProtocolAdmissionWorld::Runtime,
            UnixTimeMillis::new(99),
        )
        .await
        .unwrap_err();

    assert!(matches!(
        error,
        ProtocolPackageServiceError::ContentMismatch
    ));
    assert_eq!(adapter.calls.load(Ordering::SeqCst), 0);
    assert!(adapter.receipt.lock().unwrap().is_none());
}

#[tokio::test]
async fn mismatched_recorded_receipt_does_not_authorize_admission() {
    let (memory, expected) = registered_receipt_fixture().await;
    for (index, (field, receipt)) in mismatched_receipts(&expected).enumerate() {
        let adapter = Memory {
            receipt: Arc::default(),
            record_override: Some(receipt),
            ..memory.clone()
        };
        let result = service(&adapter, None)
            .admit(
                grant("tenant-a").await,
                &package(),
                ProtocolAdmissionWorld::Runtime,
                UnixTimeMillis::new(99),
            )
            .await;
        assert!(
            matches!(
                result,
                Err(ProtocolPackageServiceError::AdapterContractViolation)
            ),
            "recorded receipt mismatched on {field}"
        );
        assert_eq!(memory.calls.load(Ordering::SeqCst), index + 1);
    }
}

#[tokio::test]
async fn adapter_errors_redact_debug_and_keep_the_original_source() {
    let (memory, _) = registered_receipt_fixture().await;
    let different_bytes = ProtocolArtifact::new(vec![9]).unwrap();
    let catalog_error = service(&memory, None)
        .register(
            grant("tenant-a").await,
            package(),
            different_bytes.digest(),
            &different_bytes,
        )
        .await
        .unwrap_err();

    let memory = Memory {
        fail_store: true,
        ..Memory::default()
    };
    let artifact = artifact();
    let store_error = service(&memory, None)
        .register(
            grant("tenant-a").await,
            package(),
            artifact.digest(),
            &artifact,
        )
        .await
        .unwrap_err();

    for (error, detail) in [(catalog_error, "collision"), (store_error, "interrupted")] {
        assert!(!format!("{error:?} {error:#?} {error}").contains(detail));
        let source = error
            .source()
            .unwrap()
            .downcast_ref::<std::io::Error>()
            .unwrap();
        assert_eq!(source.to_string(), detail);
    }
}

#[tokio::test]
async fn recording_an_exact_concurrent_retry_returns_the_first_evidence() {
    let (memory, first) = registered_receipt_fixture().await;
    let adapter = Memory {
        record_override: Some(first.clone()),
        ..memory.clone()
    };
    let service = service(&adapter, None);

    let receipt = service
        .admit(
            grant_for_actor("tenant-a", "operator-b").await,
            &package(),
            ProtocolAdmissionWorld::Runtime,
            UnixTimeMillis::new(99),
        )
        .await
        .unwrap();

    assert_eq!(receipt, first);
    assert_eq!(memory.calls.load(Ordering::SeqCst), 1);
}
