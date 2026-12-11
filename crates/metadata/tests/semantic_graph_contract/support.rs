use fleetiq_access::{
    AccessDecision, ActorIdentityResolver, CallerAuthenticationService,
    ExternalIdentityAuthenticator, TenantAccessPolicy, TenantAccessRequest,
    TenantAuthorizationService,
};
use fleetiq_domain::{
    ActorId, AssetId, AssetName, AssetRelationship, AssetRelationshipId, AssetTypeId, AssetTypeRef,
    DefinitionVersion, DeviceEndpointId, EffectiveInterval, ExternalIdentity,
    ExternalIdentitySubject, IdentityAuthorityId, PropertyDefinitionId, PropertyDefinitionRef,
    RecordRevision, RecordedRevision, RelationshipEndpoints, RelationshipTypeId,
    RelationshipTypeRef, SignalBinding, SignalBindingId, SignalSource, SignalTarget,
    SourceSignalId, TenantId, UnixTimeMillis,
};
use fleetiq_metadata::{
    AssetCatalogueEntry, GraphBudget, GraphExplorationError, SemanticGraph, SemanticGraphQuery,
    SemanticGraphRead, SemanticGraphRepository, SemanticGraphService,
};
use std::{
    collections::VecDeque,
    convert::Infallible,
    error::Error,
    fmt,
    future::{Future, ready},
    io,
    sync::Mutex,
};

struct AllowedOperator;

impl ExternalIdentityAuthenticator for AllowedOperator {
    type Credential = ();
    type Error = Infallible;

    fn authenticate(
        &self,
        &(): &(),
    ) -> impl Future<Output = Result<Option<ExternalIdentity>, Self::Error>> + Send {
        ready(Ok(Some(ExternalIdentity::new(
            IdentityAuthorityId::new("graph-operators").unwrap(),
            ExternalIdentitySubject::new("operator-a").unwrap(),
        ))))
    }
}

impl ActorIdentityResolver for AllowedOperator {
    type Error = Infallible;

    fn resolve(
        &self,
        _: &ExternalIdentity,
    ) -> impl Future<Output = Result<Option<ActorId>, Self::Error>> + Send {
        ready(Ok(Some(ActorId::new("operator-a").unwrap())))
    }
}

impl TenantAccessPolicy for AllowedOperator {
    type Error = Infallible;

    fn evaluate(
        &self,
        _: &TenantAccessRequest,
    ) -> impl Future<Output = Result<AccessDecision, Self::Error>> + Send {
        ready(Ok(AccessDecision::Allow))
    }
}

pub(super) enum Rows {
    Assets(Vec<AssetCatalogueEntry>),
    Relationships(u16, Vec<AssetRelationship>),
    Bindings(u16, Vec<SignalBinding>),
    Failure(ReadStage),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ReadStage {
    Open,
    Root,
    Relationships,
    Bindings,
    FinalAssets,
}

impl fmt::Display for ReadStage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "private storage diagnostic at {self:?}")
    }
}

impl Error for ReadStage {}

struct Repository(Mutex<Option<VecDeque<Rows>>>);
struct Read(VecDeque<Rows>);

impl SemanticGraphRepository for Repository {
    type Error = io::Error;
    type Read = Read;

    fn open(
        &self,
        _: &TenantId,
        _: &SemanticGraphQuery,
    ) -> impl Future<Output = Result<Read, Self::Error>> + Send {
        let steps = self.0.lock().unwrap().take().expect("one snapshot");
        if matches!(steps.front(), Some(Rows::Failure(ReadStage::Open))) {
            return ready(Err(io::Error::other(ReadStage::Open)));
        }
        ready(Ok(Read(steps)))
    }
}

impl SemanticGraphRead for Read {
    type Error = io::Error;

    fn assets(
        &mut self,
        _: &[AssetId],
    ) -> impl Future<Output = Result<Vec<AssetCatalogueEntry>, Self::Error>> + Send {
        ready(match self.0.pop_front() {
            Some(Rows::Assets(rows)) => Ok(rows),
            Some(Rows::Failure(stage @ (ReadStage::Root | ReadStage::FinalAssets))) => {
                Err(io::Error::other(stage))
            }
            _ => panic!("expected an asset batch read"),
        })
    }

    fn relationships(
        &mut self,
        _: &[AssetId],
        _: &[AssetRelationshipId],
        limit: u16,
    ) -> impl Future<Output = Result<Vec<AssetRelationship>, Self::Error>> + Send {
        ready(match self.0.pop_front() {
            Some(Rows::Relationships(expected_limit, rows)) => {
                assert_eq!(limit, expected_limit, "relationship read limit");
                Ok(rows)
            }
            Some(Rows::Failure(stage @ ReadStage::Relationships)) => Err(io::Error::other(stage)),
            _ => panic!("expected a relationship prefix read"),
        })
    }

    fn bindings(
        &mut self,
        _: &[AssetId],
        _: &[SignalBindingId],
        limit: u16,
    ) -> impl Future<Output = Result<Vec<SignalBinding>, Self::Error>> + Send {
        ready(match self.0.pop_front() {
            Some(Rows::Bindings(expected_limit, rows)) => {
                assert_eq!(limit, expected_limit, "binding read limit");
                Ok(rows)
            }
            Some(Rows::Failure(stage @ ReadStage::Bindings)) => Err(io::Error::other(stage)),
            _ => panic!("expected a binding prefix read"),
        })
    }
}

fn tenant() -> TenantId {
    TenantId::new("tenant-a").unwrap()
}

pub(super) fn asset(id: &str) -> AssetCatalogueEntry {
    tenant_asset(tenant(), id)
}

pub(super) fn tenant_asset(tenant: TenantId, id: &str) -> AssetCatalogueEntry {
    AssetCatalogueEntry::new(
        tenant,
        AssetId::new(id).unwrap(),
        AssetName::new(id).unwrap(),
        AssetTypeRef::new(
            AssetTypeId::new("equipment").unwrap(),
            DefinitionVersion::new(1).unwrap(),
        ),
    )
}

pub(super) fn relationship(id: &str, source: &str, target: &str) -> AssetRelationship {
    AssetRelationship::new(
        tenant(),
        AssetRelationshipId::new(id).unwrap(),
        RecordedRevision::new(RecordRevision::new(1).unwrap(), UnixTimeMillis::new(10)),
        RelationshipTypeRef::new(
            RelationshipTypeId::new("contains").unwrap(),
            DefinitionVersion::new(1).unwrap(),
        ),
        RelationshipEndpoints::new(AssetId::new(source).unwrap(), AssetId::new(target).unwrap()),
        EffectiveInterval::new(UnixTimeMillis::new(0), None).unwrap(),
    )
}

pub(super) fn binding(id: &str, target: &str) -> SignalBinding {
    SignalBinding::new(
        tenant(),
        SignalBindingId::new(id).unwrap(),
        RecordedRevision::new(RecordRevision::new(1).unwrap(), UnixTimeMillis::new(10)),
        SignalSource::new(
            AssetId::new("a").unwrap(),
            DeviceEndpointId::new("can").unwrap(),
            SourceSignalId::new("voltage").unwrap(),
        ),
        SignalTarget::new(
            AssetId::new(target).unwrap(),
            PropertyDefinitionRef::new(
                PropertyDefinitionId::new("voltage").unwrap(),
                DefinitionVersion::new(1).unwrap(),
            ),
        ),
        EffectiveInterval::new(UnixTimeMillis::new(0), None).unwrap(),
    )
}

pub(super) async fn explore(
    reads: impl Into<VecDeque<Rows>>,
    budget: GraphBudget,
) -> Result<Option<SemanticGraph>, GraphExplorationError<io::Error>> {
    let actor = CallerAuthenticationService::new(AllowedOperator, AllowedOperator)
        .authenticate(&())
        .await
        .unwrap();
    let grant = TenantAuthorizationService::new(AllowedOperator)
        .authorize(actor, tenant())
        .await
        .unwrap();
    let repository = Repository(Mutex::new(Some(reads.into())));
    SemanticGraphService::new(repository)
        .explore(
            grant,
            &SemanticGraphQuery::new(
                AssetId::new("a").unwrap(),
                UnixTimeMillis::new(50),
                UnixTimeMillis::new(50),
                budget,
            ),
        )
        .await
}
