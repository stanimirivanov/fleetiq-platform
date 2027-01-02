//! PostgreSQL persistence adapters for `FleetIQ`.
//!
//! Database row types remain private to this crate. Public operations accept and
//! return validated domain values through application and semantic-policy ports.

mod access;
mod action_codec;
mod browser_identity_repository;
mod error;
mod history;
mod identity;
mod ingestion;
pub use ingestion::PostgresTcpOwner;
pub use ingestion::{BenchPlan, PostgresRecordCustody};
mod metadata;
mod observation_times;
mod projection;
pub use projection::{PostgresCurrentStateRepository, TelemetryGroup, TelemetryResource};

pub use access::{
    PostgresActorIdentityResolver, PostgresActorIdentityResolverError, PostgresLoginRegistry,
    PostgresPlatformAccessPolicy, PostgresPlatformAccessPolicyError, PostgresTenantAccessPolicy,
    PostgresTenantAccessPolicyError, PostgresTenantDiscoveryRepository,
};
pub use browser_identity_repository::{
    BrowserEvidenceError, BrowserLoginAttempt, BrowserLoginAttemptInput, BrowserSession,
    BrowserSessionInput, PostgresBrowserIdentityRepository,
};
pub use error::PostgresRepositoryError;
pub use history::{
    PostgresAssetPropertyChangeLog, PostgresAssetPropertyChangeLogError,
    PostgresAssetPropertyChangeView, PostgresDecodedObservationView,
};
pub use identity::{
    PostgresActorCatalogRepository, PostgresActorCatalogRepositoryError,
    PostgresActorLifecycleAdministration, PostgresActorLifecycleAdministrationError,
    PostgresActorLifecycleAuditRepository, PostgresActorLifecycleAuditRepositoryError,
    PostgresActorProvisioning, PostgresActorProvisioningError,
    PostgresExternalIdentityAdministration, PostgresExternalIdentityAdministrationError,
    PostgresExternalIdentityAuditRepository, PostgresExternalIdentityAuditRepositoryError,
    PostgresExternalIdentityCatalogRepository, PostgresExternalIdentityCatalogRepositoryError,
    PostgresPlatformAccessAdministration, PostgresPlatformAccessAdministrationError,
    PostgresPlatformAccessAuditRepository, PostgresPlatformAccessAuditRepositoryError,
    PostgresPlatformBootstrap, PostgresPlatformBootstrapError,
    PostgresPlatformGrantCatalogRepository, PostgresPlatformGrantCatalogRepositoryError,
    PostgresTenantAccessAdministration, PostgresTenantAccessAdministrationError,
    PostgresTenantAccessAuditRepository, PostgresTenantAccessAuditRepositoryError,
    PostgresTenantCatalogRepository, PostgresTenantCatalogRepositoryError,
    PostgresTenantGrantCatalogRepository, PostgresTenantGrantCatalogRepositoryError,
    PostgresTenantLifecycleAdministration, PostgresTenantLifecycleAdministrationError,
    PostgresTenantLifecycleAuditRepository, PostgresTenantLifecycleAuditRepositoryError,
    PostgresTenantProvisioning, PostgresTenantProvisioningError,
};
pub use ingestion::{
    PostgresAcceptedMessageLog, PostgresAcceptedMessageLogError, PostgresDecodedObservationLog,
    PostgresDecodedObservationLogError, PostgresProtocolPackageCatalog,
    PostgresProtocolPackageCatalogError,
};
pub use metadata::{
    PostgresAssetRepository, PostgresDefinitionRepository, PostgresDeviceRepository,
    PostgresRegistrationRepository, PostgresRelationshipRepository,
    PostgresRevisionCommandRepository, PostgresSemanticGraphRead, PostgresSemanticGraphRepository,
    PostgresSignalBindingRepository,
};
mod schema;
pub use schema::{SchemaCompatibilityError, apply_migrations, check_schema};

use sqlx::migrate::Migrator;

/// Error returned by PostgreSQL asset repository operations.
pub type PostgresAssetRepositoryError = PostgresRepositoryError;

/// Error returned by PostgreSQL semantic-definition repository operations.
pub type PostgresDefinitionRepositoryError = PostgresRepositoryError;

/// Error returned by PostgreSQL communication-device repository operations.
pub type PostgresDeviceRepositoryError = PostgresRepositoryError;

/// Error returned by PostgreSQL asset-relationship repository operations.
pub type PostgresRelationshipRepositoryError = PostgresRepositoryError;

/// Error returned by PostgreSQL signal-binding repository operations.
pub type PostgresSignalBindingRepositoryError = PostgresRepositoryError;

/// Product database migrations embedded for deployment and isolated tests.
pub static MIGRATOR: Migrator = sqlx::migrate!("../../migrations");

pub use ingestion::PostgresProtocolArtifactStore;

pub use ingestion::{
    BatchTime, BootOutcome, BootPublication, CanroverAlarmReport, CanroverBatch, CanroverClaim,
    CanroverContext, CanroverEffect, CanroverInput, CanroverInterpretation, CanroverPlan,
    CanroverResult, CanroverSnapshots, CanroverTime, CanroverTurn, CanroverWindow, Damage,
    DamagedEvent, PermanentFailure, PostgresCanroverCommit, PostgresProtocolRoutingRepository,
    PriorTurn, RecordDisposition, RetainedReport, StateUpdate,
};

pub use ingestion::{MqttAcceptance, PostgresReplayError, PostgresReplayRepository};

pub use ingestion::{
    CanroverConnection, CanroverPublication, CanroverReceiptAttempt, MqttConnection,
    PostgresIngestionDiagnostics,
};

pub use history::{PostgresSemanticWorkError, PostgresSemanticWorkRepository};

mod analytics;
pub use analytics::{CalculatorRegistryError, PostgresCalculatorRegistry};

mod calculator_evaluations;
pub use calculator_evaluations::{EvaluationStoreError, PostgresCalculatorEvaluationStore};

mod calculator_inputs;
pub use calculator_inputs::{PostgresCalculatorPreparation, PreparationError};

mod calculator_work;
pub use calculator_work::{CalculatorWorkError, PostgresCalculatorWork};

mod calculator_configuration;
pub use calculator_configuration::{
    CalculatorActivationRecord, CalculatorConfigurationError, CalculatorConfigurationRecord,
    PostgresCalculatorConfiguration,
};

mod calculator_evidence;
pub use calculator_evidence::{
    CalculatorEvidenceError, CalculatorEvidenceRow, CalculatorInputHistory, CalculatorOutputRow,
    PostgresCalculatorEvidence,
};

mod alert_rules;
mod dashboards;
pub use alert_rules::{
    AlertRuleActivationRecord, AlertRuleError, AlertRuleHead, AlertRuleRevision, PostgresAlertRules,
};
pub use dashboards::{
    DashboardError, DashboardRevision, DashboardWrite, append_dashboard, dashboard_package,
    read_dashboard,
};

mod alerts;
pub use alerts::{AlertProcessingError, PostgresAlertLifecycle};

mod alert_reads;
pub use alert_reads::{AlertRead, AlertReadError, AlertTransitionRead, PostgresAlertReads};

mod alert_acknowledgement;
pub use alert_acknowledgement::{
    AlertAcknowledgement, AlertAcknowledgementError, PostgresAlertAcknowledgement,
};

mod alert_delivery;
pub use alert_delivery::{AlertDeliveryError, PostgresAlertDelivery};
mod work_diagnostics;
pub use work_diagnostics::PostgresWorkDiagnostics;
mod work_recovery;
pub use work_recovery::{
    PostgresWorkRecovery, WorkRecoveryCandidates, WorkRecoveryError, WorkRecoveryReceipt,
};

pub use history::PostgresLifecyclePolicyRepository;

pub use history::PostgresStorageUsage;

pub use history::PostgresHistoryBudgets;

pub use history::PostgresArchiveWork;

pub use history::{PostgresRestore, RestoreRequestError};

pub use history::PostgresRetentionPreview;

pub use history::PostgresHotRetention;

pub use history::{NumericSnapshot, PostgresNumericSummaries};

/// Durable bounded export adapter.
pub use history::PostgresExports;
