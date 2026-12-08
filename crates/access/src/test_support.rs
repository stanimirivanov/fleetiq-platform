use std::{
    convert::Infallible,
    future::{Future, ready},
};

use fleetiq_access::{
    ActorIdentityResolver, AuthenticatedActor, CallerAuthenticationError,
    CallerAuthenticationService, ExternalIdentityAuthenticator,
};
use fleetiq_domain::{ActorId, ExternalIdentity, ExternalIdentitySubject, IdentityAuthorityId};

struct InMemoryAuthenticator;

impl ExternalIdentityAuthenticator for InMemoryAuthenticator {
    type Credential = &'static str;
    type Error = Infallible;

    fn authenticate<'a>(
        &'a self,
        credential: &'a Self::Credential,
    ) -> impl Future<Output = Result<Option<ExternalIdentity>, Self::Error>> + Send + 'a {
        let subject = match *credential {
            "credential-a" => Some("subject-a"),
            "credential-b" => Some("subject-b"),
            "credential-unregistered" => Some("subject-unregistered"),
            _ => None,
        };
        ready(Ok(subject.map(external_identity)))
    }
}

struct InMemoryActorDirectory;

impl ActorIdentityResolver for InMemoryActorDirectory {
    type Error = Infallible;

    fn resolve<'a>(
        &'a self,
        identity: &'a ExternalIdentity,
    ) -> impl Future<Output = Result<Option<ActorId>, Self::Error>> + Send + 'a {
        let actor = [("subject-a", "actor-a"), ("subject-b", "actor-b")]
            .into_iter()
            .find_map(|(subject, actor)| {
                (identity == &external_identity(subject))
                    .then(|| ActorId::new(actor).expect("valid actor ID"))
            });
        ready(Ok(actor))
    }
}

fn external_identity(subject: &str) -> ExternalIdentity {
    ExternalIdentity::new(
        IdentityAuthorityId::new("test-authority").expect("valid authority ID"),
        ExternalIdentitySubject::new(subject).expect("valid external identity subject"),
    )
}

pub(crate) async fn authenticate(
    credential: &'static str,
) -> Result<AuthenticatedActor, CallerAuthenticationError<Infallible, Infallible>> {
    CallerAuthenticationService::new(InMemoryAuthenticator, InMemoryActorDirectory)
        .authenticate(&credential)
        .await
}
