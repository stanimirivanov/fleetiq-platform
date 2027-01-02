//! PostgreSQL adapters for the ingestion capability.

mod tcp_custody;
mod tcp_owner;
pub use tcp_custody::{BenchPlan, PostgresRecordCustody};
pub use tcp_owner::PostgresTcpOwner;
mod accepted_message_log;
mod canrover_application;
pub use canrover_application::{CanroverClaim, CanroverEffect, CanroverInput, CanroverResult};
mod canrover_boot;
mod canrover_correction;
pub use canrover_correction::{CanroverBatch, CanroverInterpretation};
mod canrover_quarantine;
mod canrover_state;
mod canrover_telemetry;
pub use canrover_boot::{BootOutcome, BootPublication, CanroverTime, RecordDisposition};
pub use canrover_quarantine::{Damage, DamagedEvent, PermanentFailure};
pub use canrover_state::{
    CanroverAlarmReport, CanroverSnapshots, CanroverWindow, RetainedReport, StateUpdate,
};
pub use canrover_telemetry::{BatchTime, CanroverContext, CanroverPlan, CanroverTurn, PriorTurn};
mod decoded_observation_log;
mod protocol_package_catalog;

pub use accepted_message_log::{PostgresAcceptedMessageLog, PostgresAcceptedMessageLogError};
pub use decoded_observation_log::{
    PostgresDecodedObservationLog, PostgresDecodedObservationLogError,
};
pub use protocol_package_catalog::{
    PostgresProtocolPackageCatalog, PostgresProtocolPackageCatalogError,
};

mod protocol_artifact_store;
pub use protocol_artifact_store::PostgresProtocolArtifactStore;

mod protocol_routing;
pub use protocol_routing::{PostgresCanroverCommit, PostgresProtocolRoutingRepository};

mod replay;
pub use replay::{MqttAcceptance, PostgresReplayError, PostgresReplayRepository};

mod diagnostics;
mod mqtt_evidence;
pub use diagnostics::PostgresIngestionDiagnostics;
pub use mqtt_evidence::{
    CanroverConnection, CanroverPublication, CanroverReceiptAttempt, MqttConnection,
};
