//! Component Model conformance of the pinned Teltonika qualification guest.
use fleetiq_protocol_wasm::{
    IDENTITY_PROTOCOL_PACKAGE_WIT, IDENTITY_PROTOCOL_PACKAGE_WORLD, PROTOCOL_PACKAGE_WIT,
    ProtocolArtifactDigest,
};
use sha2::{Digest as _, Sha256};
use wit_parser::Resolve;

const FIXTURE: &[u8] = include_bytes!("fixtures/released-teltonika/qualification-1.wasm");
const RELEASE_SHA256: &str = "5d7a5e19bff58592a98f229b105a2b4215eb585b664e68d49f50583890666211";

#[test]
fn released_identity_guest_conforms_to_the_released_and_candidate_worlds() {
    let digest = ProtocolArtifactDigest::from_sha256(Sha256::digest(FIXTURE).into());
    assert_eq!(digest.to_string(), RELEASE_SHA256);
    for (name, runtime, identity) in [
        (
            "released",
            include_str!("fixtures/released-teltonika/protocol-package.wit"),
            include_str!("fixtures/released-teltonika/identity.wit"),
        ),
        (
            "candidate",
            PROTOCOL_PACKAGE_WIT,
            IDENTITY_PROTOCOL_PACKAGE_WIT,
        ),
    ] {
        let mut resolve = Resolve::default();
        let package = resolve
            .push_str("identity.wit", &format!("{runtime}\n{identity}"))
            .unwrap();
        let world = resolve
            .select_world(&[package], Some(IDENTITY_PROTOCOL_PACKAGE_WORLD))
            .unwrap();
        wit_component::targets(&resolve, world, FIXTURE, false).unwrap_or_else(|error| {
            panic!("the released component must satisfy the {name} WIT: {error:#}")
        });
    }
}
