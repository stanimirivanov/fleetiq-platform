//! Only the live delivery owns its admission, commit and receipt decision.
use super::{
    BootTurn, Committed, Connection, Delivery, Failure, Rejected, Unavailable, authorization,
};
use fleetiq_canrover::{
    BootEvent, BootEvidence, BootProfile, BootRecord, Damage as WireDamage, EventContent,
    StableBytes,
};
use fleetiq_domain::UnixTimeMillis;
use fleetiq_ingestion::mqtt::canrover::{Candidate, Ring};
use fleetiq_postgres::{
    BootOutcome, BootPublication, Damage, DamagedEvent, PermanentFailure, RecordDisposition,
};
use fleetiq_protocol_sdk::live_wire::{LiveDisposition, LiveRequest, LiveResponse};
use std::time::UNIX_EPOCH;

fn original_ring(tag: &str) -> Result<Ring, Failure> {
    match tag {
        "e" => Ok(Ring::Event),
        "t" => Ok(Ring::Telemetry),
        _ => Err(Rejected),
    }
}

fn disposition(content: EventContent) -> Option<RecordDisposition> {
    let failure = match content {
        EventContent::Boot => return Some(RecordDisposition::Accepted),
        EventContent::Other => return None,
        EventContent::Stored => PermanentFailure::Stored,
        EventContent::Unreadable => PermanentFailure::Unreadable,
        EventContent::InvalidBoot => PermanentFailure::InvalidBoot,
    };
    Some(RecordDisposition::Quarantined(failure))
}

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
        let evidence = profile
            .evidence(input.topic, input.payload)
            .map_err(|_| Rejected)?;
        // Run the admitted boot component on the exact normal preimage.
        // Never feed stored bytes to a decoder. Keep the opaque byte string
        // inside its wrapper for the classified whole-frame rejection.
        let frame = match &evidence {
            BootEvidence::Identified(record)
                if input.topic.ends_with("/recover")
                    && record.content() != EventContent::Stored =>
            {
                record.stable().as_bytes()
            }
            _ => input.payload,
        };
        let turn = self.checked_turn(&profile, input.topic, frame).await?;
        let original;
        let accepted = match (&evidence, turn) {
            (BootEvidence::Identified(record), result)
                if record.content() == EventContent::Boot =>
            {
                let (request, response) = result.ok_or(Rejected)?;
                original = request;
                let event = if input.topic.ends_with("/recover") {
                    profile.validate_recovered(input.topic, input.payload, &original, response)
                } else {
                    profile.validate_live(input.topic, &original, response)
                };
                Some(event.map_err(|_| Rejected)?)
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
                ring,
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
                .stage_damage(
                    &self.pool,
                    &candidate,
                    damage,
                    ring.map(original_ring).transpose()?,
                )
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
        topic: &str,
        frame: &[u8],
    ) -> Result<Option<(LiveRequest, LiveResponse)>, Failure> {
        // A zero-byte MQTT publication cannot form a guest frame. For every
        // nonempty input, execution failure must stop both live effects.
        if frame.is_empty() {
            return Ok(None);
        }
        let release = &self.mapping.route.release;
        let (request, result) = self.execution.execute(release, frame).await?;
        if request.unread != frame {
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
                    .verify_request(topic, &request, execution, consumed)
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
        let ring = original_ring(key.ring())?;
        let id = ring
            .message_id(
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
        let proposed = disposition(event.content());
        if proposed == Some(RecordDisposition::Accepted) && accepted.is_none() {
            return Err(Rejected);
        }
        let (tx, outcome) = record
            .stage_record(
                &self.pool,
                &candidate,
                ring,
                proposed,
                |topic, bytes, history, stable| {
                    let BootEvidence::Identified(first) = profile.evidence(topic, bytes).ok()?
                    else {
                        return None;
                    };
                    if first.identity() != key
                        || first.stable().as_bytes() != stable
                        || history.is_some_and(|h| h != first.history())
                    {
                        return None;
                    }
                    disposition(first.content())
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
