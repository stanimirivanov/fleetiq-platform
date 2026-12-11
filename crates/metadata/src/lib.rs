//! Tenant-owned asset graph use cases and consumer-owned persistence ports.
//!
//! Definitions, assets, communication devices, relationships, and signal
//! bindings share the metadata authorization boundary. PostgreSQL adapts these
//! ports without entering the application policy. Definition publication resolves
//! immutable content on retry; bounded catalogues retain exact version scope.

use fleetiq_access::{AuthorizedTenant, ManageMetadata, ReadMetadata};

#[cfg(test)]
use fleetiq_access::{
    AccessDecision, ActorIdentityResolver, AuthenticatedActor, CallerAuthenticationService,
    ExternalIdentityAuthenticator, TenantAccessPolicy, TenantAccessRequest, TenantActionMarker,
    TenantAuthorizationService,
};

mod asset_service;
mod definition_catalogue;
mod definition_publication;
mod definition_repository;
mod definition_service;
mod device_repository;
mod device_service;
mod pagination;
mod registration;
mod relationship_repository;
mod relationship_service;
mod repository;
mod semantic_definition;
mod signal_binding_repository;
mod signal_binding_service;

#[cfg(test)]
mod test_support;

pub use asset_service::{AssetApplicationError, AssetApplicationService};
pub use definition_repository::DefinitionRepository;
pub use definition_service::{DefinitionApplicationError, DefinitionApplicationService};
pub use device_repository::DeviceRepository;
pub use device_service::{DeviceApplicationError, DeviceApplicationService};
pub use pagination::{InvalidMetadataPage, LookaheadRow, LookaheadRows};
pub use relationship_repository::{
    InvalidRelationshipPageLimit, RelationshipRepository, RelationshipSnapshotPage,
    RelationshipSnapshotPageQuery, RelationshipSnapshotQuery,
};
pub use relationship_service::{RelationshipApplicationError, RelationshipApplicationService};
pub use repository::{
    AssetCatalogueEntry, AssetPage, AssetPageQuery, AssetRepository, InvalidAssetPageLimit,
};
pub use signal_binding_repository::{
    InvalidSignalBindingPageLimit, SignalBindingRepository, SignalBindingSnapshotPage,
    SignalBindingSnapshotPageQuery, SignalBindingSnapshotQuery,
};
pub use signal_binding_service::{SignalBindingApplicationError, SignalBindingApplicationService};

pub use definition_catalogue::{
    DefinitionCatalogueError, DefinitionCataloguePage, DefinitionCatalogueQuery,
    DefinitionCatalogueRepository, DefinitionCatalogueService, DefinitionSummary,
    InvalidDefinitionCatalogueQuery,
};
pub use definition_publication::{
    DefinitionPublicationError, DefinitionPublicationOutcome, DefinitionPublicationRepository,
    DefinitionPublicationService,
};
pub use semantic_definition::{
    DefinitionIdentity, DefinitionKind, DefinitionPosition, SemanticDefinition,
};

pub use registration::{
    MetadataRegistration, RegistrationError, RegistrationOutcome, RegistrationReceipt,
    RegistrationRepository, RegistrationService,
};

mod revision_command;
pub use revision_command::{
    MetadataRevision, RevisionCommandError, RevisionCommandRepository, RevisionCommandService,
    RevisionOutcome, RevisionReceipt,
};

mod semantic_graph;
pub use semantic_graph::{
    GraphBudget, GraphExplorationError, GraphTruncation, InvalidGraphBudget, SemanticGraph,
    SemanticGraphQuery, SemanticGraphRead, SemanticGraphRepository, SemanticGraphService,
};
