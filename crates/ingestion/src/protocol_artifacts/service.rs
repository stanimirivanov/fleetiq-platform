use super::{
    PROTOCOL_ADMISSION_POLICY, ProtocolAdmission, ProtocolAdmissionWorld, ProtocolArtifact,
    ProtocolArtifactStore, ProtocolCompiler, ProtocolCompilerError,
};
use crate::{ProtocolPackageCatalog, ProtocolPackageRegistrationOutcome, ProtocolPackageRelease};
use fleetiq_access::{AuthorizedTenant, ManageProtocols};
use fleetiq_domain::{TenantId, UnixTimeMillis};
use fleetiq_telemetry::{ProtocolArtifactDigest, ProtocolPackageRef};
use std::{error::Error, fmt};

/// Coordinates catalogue, immutable artifact storage and isolated compilation.
/// Catalogue writes may precede failed artifact storage; an exact retry repairs
/// that state. A catalogue-only release is never reported as stored or admitted.
pub struct ProtocolPackageService<C, S, V> {
    catalog: C,
    store: S,
    compiler: V,
}

impl<C, S, V> fmt::Debug for ProtocolPackageService<C, S, V> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProtocolPackageService")
            .finish_non_exhaustive()
    }
}
impl<C: ProtocolPackageCatalog, S: ProtocolArtifactStore, V: ProtocolCompiler>
    ProtocolPackageService<C, S, V>
{
    /// Composes narrow ports without granting storage or compiler activation authority.
    pub const fn new(catalog: C, store: S, compiler: V) -> Self {
        Self {
            catalog,
            store,
            compiler,
        }
    }
    /// Registers and stores host-verified bytes. Exact retries repair interrupted storage.
    /// # Errors
    /// Rejects a digest mismatch before side effects or reports catalogue/storage failure.
    pub async fn register(
        &self,
        authorization: AuthorizedTenant<ManageProtocols>,
        package: ProtocolPackageRef,
        expected: ProtocolArtifactDigest,
        artifact: &ProtocolArtifact,
    ) -> Result<
        (ProtocolPackageRelease, ProtocolPackageRegistrationOutcome),
        ProtocolPackageServiceError<C::Error, S::Error>,
    > {
        if artifact.digest() != expected {
            return Err(ProtocolPackageServiceError::ContentMismatch);
        }
        let release = ProtocolPackageRelease::new(
            authorization.tenant_id().clone(),
            package,
            artifact.digest(),
            artifact.size_bytes(),
        );
        let outcome = self
            .catalog
            .register(&release)
            .await
            .map_err(ProtocolPackageServiceError::Catalog)?;
        self.store
            .put(&release, artifact)
            .await
            .map_err(ProtocolPackageServiceError::Store)?;
        Ok((release, outcome))
    }
    /// Finds only a fully stored release; catalogue registration alone is insufficient.
    /// # Errors
    /// Reports catalogue/storage failure and rejects mismatched release keys or bytes.
    pub async fn find(
        &self,
        authorization: AuthorizedTenant<ManageProtocols>,
        package: &ProtocolPackageRef,
    ) -> Result<Option<ProtocolPackageRelease>, ProtocolPackageServiceError<C::Error, S::Error>>
    {
        let Some(release) = self
            .find_release(authorization.tenant_id(), package)
            .await?
        else {
            return Ok(None);
        };
        let Some(artifact) = self
            .store
            .find(&release)
            .await
            .map_err(ProtocolPackageServiceError::Store)?
        else {
            return Ok(None);
        };
        if !artifact.matches(&release) {
            return Err(ProtocolPackageServiceError::ContentMismatch);
        }
        Ok(Some(release))
    }
    /// Explicitly admits one stored release/world and preserves first-receipt evidence.
    /// # Errors
    /// Reports absence, inconsistent release keys, bytes or receipts, compiler
    /// failure, or storage failure.
    pub async fn admit(
        &self,
        authorization: AuthorizedTenant<ManageProtocols>,
        package: &ProtocolPackageRef,
        world: ProtocolAdmissionWorld,
        now: UnixTimeMillis,
    ) -> Result<ProtocolAdmission, ProtocolPackageServiceError<C::Error, S::Error>> {
        let release = self
            .find_release(authorization.tenant_id(), package)
            .await?
            .ok_or(ProtocolPackageServiceError::NotFound)?;
        let artifact = self
            .store
            .find(&release)
            .await
            .map_err(ProtocolPackageServiceError::Store)?
            .ok_or(ProtocolPackageServiceError::NotFound)?;
        if !artifact.matches(&release) {
            return Err(ProtocolPackageServiceError::ContentMismatch);
        }
        if let Some(receipt) = self
            .store
            .admission(&release, world)
            .await
            .map_err(ProtocolPackageServiceError::Store)?
        {
            return Self::validate_receipt(receipt, &release, world);
        }
        self.compiler
            .validate(&artifact, world)
            .await
            .map_err(ProtocolPackageServiceError::Compiler)?;
        let candidate = ProtocolAdmission {
            release,
            world,
            policy_version: PROTOCOL_ADMISSION_POLICY,
            actor_id: authorization.actor_id().clone(),
            admitted_at: now,
        };
        let recorded = self
            .store
            .record(&candidate)
            .await
            .map_err(ProtocolPackageServiceError::Store)?;
        Self::validate_receipt(recorded, &candidate.release, world)
    }

    fn validate_receipt(
        receipt: ProtocolAdmission,
        release: &ProtocolPackageRelease,
        world: ProtocolAdmissionWorld,
    ) -> Result<ProtocolAdmission, ProtocolPackageServiceError<C::Error, S::Error>> {
        if &receipt.release != release
            || receipt.world != world
            || receipt.policy_version != PROTOCOL_ADMISSION_POLICY
        {
            return Err(ProtocolPackageServiceError::AdapterContractViolation);
        }
        // An exact receipt may come from an earlier or concurrent admission.
        Ok(receipt)
    }

    async fn find_release(
        &self,
        tenant: &TenantId,
        package: &ProtocolPackageRef,
    ) -> Result<Option<ProtocolPackageRelease>, ProtocolPackageServiceError<C::Error, S::Error>>
    {
        let release = self
            .catalog
            .find(tenant, package)
            .await
            .map_err(ProtocolPackageServiceError::Catalog)?;
        if release
            .as_ref()
            .is_some_and(|release| release.tenant_id() != tenant || release.package() != package)
        {
            return Err(ProtocolPackageServiceError::AdapterContractViolation);
        }
        Ok(release)
    }
}
/// Redacted workflow outcomes. Error sources retain boundary-specific diagnostics.
pub enum ProtocolPackageServiceError<C, S> {
    /// Requested release or its bytes do not exist in the authorized tenant.
    NotFound,
    /// An adapter returned a result outside the requested release or admission scope.
    AdapterContractViolation,
    /// Artifact digest/length does not match its declared immutable identity.
    ContentMismatch,
    /// Release catalogue operation failed, possibly after a durable commit.
    Catalog(C),
    /// Artifact or evidence persistence/reconstruction failed.
    Store(S),
    /// Isolated compilation did not succeed; no evidence was recorded.
    Compiler(ProtocolCompilerError),
}
impl<C, S> fmt::Debug for ProtocolPackageServiceError<C, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotFound => "NotFound",
            Self::AdapterContractViolation => "AdapterContractViolation",
            Self::ContentMismatch => "ContentMismatch",
            Self::Catalog(_) => "Catalog",
            Self::Store(_) => "Store",
            Self::Compiler(error) => return f.debug_tuple("Compiler").field(error).finish(),
        })
    }
}
impl<C, S> fmt::Display for ProtocolPackageServiceError<C, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("protocol package operation failed")
    }
}
impl<C: Error + 'static, S: Error + 'static> Error for ProtocolPackageServiceError<C, S> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Catalog(e) => Some(e),
            Self::Store(e) => Some(e),
            Self::Compiler(e) => Some(e),
            Self::NotFound | Self::ContentMismatch | Self::AdapterContractViolation => None,
        }
    }
}
