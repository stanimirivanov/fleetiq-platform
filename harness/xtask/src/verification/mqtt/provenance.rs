//! Check scope and retrievability against independently supplied custody pins.

use super::{EVIDENCE_LIMIT, JSON_LIMIT, Plan, file, parse, valid_digest, valid_id};
use crate::verification::download::verify;
use serde::Deserialize;
use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Scope {
    SyntheticFixture,
    IsolatedDevice,
    SanitizedReplay,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub(super) enum Source {
    Synthetic {
        fixture_sha256: String,
    },
    Original {
        custody: String,
    },
    Derivative {
        custody: String,
        fixture_sha256: String,
        parent_sha256: String,
        transformation_sha256: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CaptureGrant {
    authorization_id: String,
    plan_sha256: String,
    scope: Scope,
    custody: String,
    issued_at: u64,
    expires_at: u64,
    max_bytes: u64,
}

impl<T, S, C> Plan<T, S, C> {
    fn authorized_limit(
        &self,
        root: &Path,
        plan_pin: &str,
        pin: Option<&str>,
        custody: &str,
        evidence: &Evidence,
    ) -> Result<u64, String> {
        let expected = pin.ok_or("independent MQTT authorization pin required")?;
        let bytes = file(root, "authorization.json", JSON_LIMIT)?;
        verify(&bytes, expected).map_err(|_| "MQTT authorization pin mismatch")?;
        let auth: CaptureGrant =
            parse(&bytes).map_err(|error| error.diagnostic("authorization.json"))?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "cannot establish MQTT review time")?
            .as_secs();
        if !valid_id(&auth.authorization_id)
            || auth.plan_sha256 != plan_pin
            || auth.scope != self.scope
            || !valid_id(custody)
            || auth.custody != custody
            || auth.issued_at < self.frozen_at
            || auth.issued_at >= self.window_start
            || auth.expires_at <= self.window_end
            || auth.expires_at <= now
            || self.window_start > now
            || matches!(evidence, Evidence::Captured {ended_at, ..} if *ended_at > now)
            || !(1..=EVIDENCE_LIMIT).contains(&auth.max_bytes)
        {
            return Err("MQTT authorization expired or outside approved scope".into());
        }
        Ok(auth.max_bytes)
    }

    pub(super) fn check_source(
        &self,
        root: &Path,
        plan_pin: &str,
        authorization: Option<&str>,
        evidence: &Evidence,
    ) -> Result<&'static str, String> {
        let (class, limit, expected) = match (&self.scope, &self.source) {
            (Scope::SyntheticFixture, Source::Synthetic { fixture_sha256 })
                if authorization.is_none() && valid_digest(fixture_sha256) =>
            {
                ("synthetic", EVIDENCE_LIMIT, Some(fixture_sha256))
            }
            (Scope::IsolatedDevice, Source::Original { custody }) => {
                let limit =
                    self.authorized_limit(root, plan_pin, authorization, custody, evidence)?;
                ("original", limit, None)
            }
            (
                Scope::SanitizedReplay,
                Source::Derivative {
                    custody,
                    fixture_sha256,
                    parent_sha256,
                    transformation_sha256,
                },
            ) if valid_digest(fixture_sha256)
                && valid_digest(parent_sha256)
                && valid_digest(transformation_sha256)
                && fixture_sha256 != parent_sha256 =>
            {
                let limit =
                    self.authorized_limit(root, plan_pin, authorization, custody, evidence)?;
                verify(&file(root, "parent.bin", limit)?, parent_sha256)
                    .map_err(|_| "MQTT parent digest mismatch")?;
                verify(
                    &file(root, "transformation.txt", JSON_LIMIT)?,
                    transformation_sha256,
                )
                .map_err(|_| "MQTT transformation digest mismatch")?;
                ("derivative", limit, Some(fixture_sha256))
            }
            _ => return Err("invalid MQTT provenance or capture scope".into()),
        };
        if let Evidence::Captured {
            started_at,
            ended_at,
            sha256,
        } = evidence
        {
            if *started_at < self.window_start
                || started_at > ended_at
                || *ended_at > self.window_end
            {
                return Err("MQTT capture outside frozen window".into());
            }
            if expected.is_some_and(|pin| pin != sha256)
                || verify(&file(root, "evidence.bin", limit)?, sha256).is_err()
            {
                return Err("MQTT evidence digest mismatch".into());
            }
        }
        Ok(class)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub(super) enum Evidence {
    Captured {
        started_at: u64,
        ended_at: u64,
        sha256: String,
    },
    NotRun,
}
