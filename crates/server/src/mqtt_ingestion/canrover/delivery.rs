//! Only the live delivery owns its admission, commit and receipt decision.
use super::{
    BootTurn, Committed, Connection, Delivery, Failure, Rejected, Unavailable, authorization,
};
use fleetiq_canrover::{
    BootEvent, BootEvidence, BootProfile, BootRecord, Damage as WireDamage, EventContent,
    StableBytes,
};
use fleetiq_domain::UnixTimeMillis;
use fleetiq_ingestion::mqtt::canrover::{Candidate, boot_message_id};
use fleetiq_postgres::{BootOutcome, BootPublication, Damage, DamagedEvent};
use fleetiq_protocol_sdk::live_wire::{LiveDisposition, LiveRequest, LiveResponse};
use std::time::UNIX_EPOCH;

impl<E: BootTurn, S> Connection<'_, E, S> {
    pub(super) async fn commit_event(
        &mut self,
        candidate: Candidate,
        input: Delivery<'_>,
    ) -> Result<(Committed, Option<Vec<u8>>), Failure> {
        let mapping = self.mapping;
        let release = &mapping.route.release;
        let millis = input
            .received
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Unavailable)?
            .as_millis();
        let received = UnixTimeMillis::new(i64::try_from(millis).map_err(|_| Unavailable)?);
        let profile = BootProfile {
            org: &mapping.org,
            did: &mapping.device.client_id,
            max_payload: self.max_payload,
            artifact_sha256: *release.artifact_digest().as_bytes(),
        };
        let turn = self.checked_turn(&profile, &input).await?;
        let evidence = profile
            .evidence(input.topic, input.payload)
            .map_err(|_| Rejected)?;
        let original;
        let accepted = match (&evidence, turn) {
            (BootEvidence::Identified(record), result)
                if record.content() == EventContent::Boot =>
            {
                let (request, response) = result.ok_or(Rejected)?;
                original = request;
                Some(
                    profile
                        .validate_live(input.topic, &original, response)
                        .map_err(|_| Rejected)?,
                )
            }
            (_, result) => {
                if let Some((request, response)) = result {
                    profile
                        .verify_turn(input.topic, &request, response)
                        .map_err(|_| Rejected)?;
                }
                None
            }
        };
        let event = match evidence {
            BootEvidence::Damaged {
                reason,
                boot,
                sequence,
                stable,
            } => {
                let damage = match reason {
                    WireDamage::Malformed => Damage::Malformed,
                    WireDamage::Identity => Damage::Identity,
                    WireDamage::Version => Damage::Version,
                    WireDamage::Publication => Damage::Publication,
                };
                let tx = DamagedEvent {
                    received,
                    payload: input.payload,
                    boot,
                    sequence,
                    stable: stable.as_ref().map(StableBytes::as_bytes),
                }
                .stage(&self.pool, &candidate, damage)
                .await
                .map_err(authorization)?;
                let proof = self
                    .host
                    .commit(candidate.without_receipt(), None, tx)
                    .await
                    .map_err(authorization)?;
                return Ok((proof, None));
            }
            BootEvidence::Identified(record) => record,
        };
        self.commit_record(
            candidate,
            input,
            received,
            &profile,
            &event,
            accepted.as_ref(),
        )
        .await
    }

    async fn checked_turn(
        &self,
        profile: &BootProfile<'_>,
        input: &Delivery<'_>,
    ) -> Result<Option<(LiveRequest, LiveResponse)>, Failure> {
        // A zero-byte MQTT publication cannot form a guest frame. For every
        // nonempty input, execution failure must stop both live effects.
        if input.payload.is_empty() {
            return Ok(None);
        }
        let release = &self.mapping.route.release;
        let (request, result) = self.execution.execute(release, input.payload).await?;
        if request.unread != input.payload {
            return Err(Rejected);
        }
        match result {
            LiveDisposition::Processed(response) => Ok(Some((request, response))),
            LiveDisposition::PackageRejected {
                execution,
                consumed,
                code: 1,
            } => {
                profile
                    .verify_request(input.topic, &request, execution, consumed)
                    .map_err(|_| Rejected)?;
                Ok(None)
            }
            LiveDisposition::PackageRejected { .. } => Err(Rejected),
        }
    }

    async fn commit_record(
        &mut self,
        candidate: Candidate,
        input: Delivery<'_>,
        received: UnixTimeMillis,
        profile: &BootProfile<'_>,
        event: &BootRecord<'_>,
        accepted: Option<&BootEvent<'_>>,
    ) -> Result<(Committed, Option<Vec<u8>>), Failure> {
        let route = &self.mapping.route.route;
        let key = event.identity();
        let id = boot_message_id(
            &route.tenant_id,
            &route.device_asset_id,
            key.organisation(),
            key.device_id(),
            key.boot(),
            key.sequence(),
        )
        .map_err(|_| Rejected)?;
        let record = BootPublication {
            id: &id,
            boot: key.boot(),
            sequence: key.sequence(),
            received,
            payload: input.payload,
            history: event.history(),
            stable: event.stable().as_bytes(),
        };
        let proposed = match event.content() {
            EventContent::Boot if accepted.is_some() => Some(BootOutcome::Accepted),
            EventContent::Boot => return Err(Rejected),
            EventContent::InvalidBoot => Some(BootOutcome::Quarantined),
            EventContent::Other => None,
        };
        let (tx, outcome) = record
            .stage_delivery(
                &self.pool,
                &candidate,
                proposed,
                |bytes, history, stable| {
                    let Ok(BootEvidence::Identified(first)) = profile.evidence(input.topic, bytes)
                    else {
                        return false;
                    };
                    first.identity() == key
                        && first.stable().as_bytes() == stable
                        && match history {
                            Some(h) => {
                                first.content() == EventContent::Boot && h == first.history()
                            }
                            None => first.content() == EventContent::InvalidBoot,
                        }
                },
            )
            .await
            .map_err(authorization)?;
        let committed = self
            .host
            .commit(candidate, Some(key.device_id()), tx)
            .await
            .map_err(authorization)?;
        let receipt = match outcome {
            BootOutcome::Accepted => accepted.ok_or(Rejected)?.accepted_receipt(),
            BootOutcome::Quarantined => event.quarantined_receipt(),
        };
        Ok((committed, Some(receipt)))
    }
}
