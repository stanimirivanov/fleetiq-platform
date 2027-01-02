//! Delegated credentials use a dedicated trust profile and a live, independent login.
#![cfg(test)]
use fleetiq_access::delegation::{Claims, Profile, Status};
use fleetiq_domain::{ExternalIdentity, ExternalIdentitySubject, IdentityAuthorityId};

fn fixture() -> (Profile, Claims, Status) {
    let identity = ExternalIdentity::new(
        IdentityAuthorityId::new("specialists").expect("valid synthetic identity"),
        ExternalIdentitySubject::new("Alpha").expect("valid synthetic identity"),
    );
    let profile = Profile {
        issuer: "https://issuer.invalid".into(),
        authority: identity.authority_id().clone(),
        trust: [7; 32],
    };
    let claims = Claims {
        issuer: profile.issuer.clone(),
        client: "fleetiq-grafana-broker-pilot-01".into(),
        audiences: vec!["urn:fleetiq:delegated-history:pilot-01".into()],
        scope: "fleetiq.history.read".into(),
        identity: identity.clone(),
        session: [1; 32],
        issuance: [2; 32],
        issued_ms: 1000,
        expires_ms: 301_000,
    };
    let status = Status {
        identity,
        session: claims.session,
        issuance: claims.issuance,
        eligible: true,
        revision: 1,
        authority_instance: [3; 32],
        observed_ms: 1000,
    };
    (profile, claims, status)
}

#[test]
fn only_live_evidence_for_this_exact_issuance_can_be_bound() {
    let (profile, c, s) = fixture();
    assert!(profile.verify(&c, Some(&s), 1000).is_some());
    assert!(profile.verify(&c, None, 1000).is_none());
    assert!(profile.verify(&c, Some(&s), 31000).is_none());
    let mut bad = c;
    bad.audiences.push("userinfo".into());
    assert!(profile.verify(&bad, Some(&s), 1000).is_none());
}

#[test]
fn no_fallback_on_issuer_client_scope_time_or_session_mismatch() {
    let (p, c, s) = fixture();
    for invalid in [
        Claims {
            issuer: "https://other.invalid".into(),
            ..c.clone()
        },
        Claims {
            client: "browser".into(),
            ..c.clone()
        },
        Claims {
            scope: "telemetry.read".into(),
            ..c.clone()
        },
        Claims {
            session: [6; 32],
            ..c.clone()
        },
        Claims {
            issuance: [5; 32],
            ..c.clone()
        },
        Claims {
            expires_ms: 301_001,
            ..c.clone()
        },
        Claims {
            issued_ms: 1001,
            ..c.clone()
        },
    ] {
        assert!(p.verify(&invalid, Some(&s), 1000).is_none());
    }
    assert!(
        p.verify(
            &c,
            Some(&Status {
                eligible: false,
                ..s.clone()
            }),
            1000
        )
        .is_none()
    );
    let current = Status {
        observed_ms: 300_999,
        ..s
    };
    assert!(p.verify(&c, Some(&current), 300_999).is_some());
    assert!(p.verify(&c, Some(&current), 301_000).is_none());
}
