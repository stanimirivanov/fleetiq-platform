//! Only the live delivery owns its admission, commit and receipt decision.
use super::{
    BootTurn, Confirmation, Connection, Delivery, Failure, ReceiptAttempt, Records, Rejected,
    authorization, normaliser::Accepted,
};
use fleetiq_canrover::{
    ApplicationRecord, BootEvidence, BootProfile, BootRecord, Damage as WireDamage, EventContent,
    QueueReport, QueueRing, StableBytes,
};
use fleetiq_domain::UnixTimeMillis;
use fleetiq_ingestion::mqtt::canrover::{Candidate, Ring};
use fleetiq_postgres::{
    BootOutcome, BootPublication, CanroverTime, Damage, DamagedEvent, PermanentFailure,
    RecordDisposition,
};
use fleetiq_protocol_sdk::live_wire::{LiveDisposition, LiveRequest, LiveResponse};

fn original_ring(ring: QueueRing) -> Ring {
    match ring {
        QueueRing::Event => Ring::Event,
        QueueRing::Telemetry => Ring::Telemetry,
    }
}

// Only project stable inputs eligible for acceptance. A normal recovery
// uses its inner evidence and never acquires the retry's publication clock.
fn timing<'a>(record: &'a BootRecord<'_>) -> Option<CanroverTime<'a>> {
    if let Some((clock, source_ms, age)) = record.battery_time() {
        return Some(CanroverTime {
            clock,
            source_ms,
            age,
            anchor: None,
            published_ms: record.published_ms(),
        });
    }
    let key = record.identity();
    let source = ApplicationRecord::read(
        record.stable().as_bytes(),
        key.organisation(),
        key.device_id(),
        key.queue_ring(),
        key.boot().get(),
        key.sequence(),
    )
    .ok()?;
    Some(CanroverTime {
        clock: source.clock,
        source_ms: source.source_ms,
        age: source.age,
        anchor: source.anchor,
        published_ms: record.published_ms(),
    })
}

impl Records<'_> {
    // A combined guest dispatches by payload. On a mismatched channel,
    // verify every returned sample but never apply it or issue a receipt.
    pub(super) fn verify_discard(
        self,
        profile: &BootProfile<'_>,
        topic: &str,
        request: &LiveRequest,
        response: LiveResponse,
    ) -> Result<(), Failure> {
        if matches!(self, Records::Telemetry { .. })
            && response
                .turn
                .as_ref()
                .is_some_and(|t| !t.outputs.is_empty())
        {
            profile.discard_damaged_turn(topic, request, response)
        } else {
            profile.verify_turn(topic, request, response)
        }
        .map_err(|_| Rejected)
    }

    fn evidence<'a>(
        self,
        profile: &'a BootProfile<'_>,
        topic: &str,
        payload: &[u8],
    ) -> Result<BootEvidence<'a>, Failure> {
        match self {
            Self::Telemetry { .. } => profile.normaliser_evidence(topic, payload),
            Self::Boot | Self::Application => profile.evidence(topic, payload),
        }
        .map_err(|_| Rejected)
    }
}

fn disposition(scope: Records<'_>, record: &BootRecord<'_>) -> Option<RecordDisposition> {
    let failure = match record.content() {
        EventContent::Application
        | EventContent::DeviceAlarm
        | EventContent::InvalidApplication
            if matches!(scope, Records::Boot) =>
        {
            return None;
        }
        EventContent::Battery => return Some(RecordDisposition::Batch),
        EventContent::Boot => return Some(RecordDisposition::Accepted),
        EventContent::Application => {
            return Some(match record.queue_report() {
                None => RecordDisposition::Accepted,
                Some(QueueReport::Reset(ring)) => RecordDisposition::Reset(original_ring(ring)),
                Some(QueueReport::Dropped {
                    ring,
                    first,
                    last,
                    records,
                    stuck,
                }) => RecordDisposition::Dropped {
                    ring: original_ring(ring),
                    first,
                    last,
                    records,
                    stuck,
                },
            });
        }
        EventContent::DeviceAlarm => return Some(RecordDisposition::AcceptedAlarm),
        EventContent::InvalidApplication => PermanentFailure::InvalidApplication,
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
    ) -> Result<(Confirmation, Option<Vec<u8>>), Failure> {
        let received = super::received(&input)?;
        let profile = super::profile(self.mapping, self.max_payload);
        let evidence = self
            .records
            .evidence(&profile, input.topic, input.payload)?;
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
                if disposition(self.records, record).is_some_and(RecordDisposition::accepted) =>
            {
                let (request, response) = result.ok_or(Rejected)?;
                original = request;
                let saved = if matches!(self.records, Records::Telemetry { .. })
                    && record.identity().queue_ring() == QueueRing::Telemetry
                {
                    Some(serde_json::to_value(&response).map_err(|_| Rejected)?)
                } else {
                    None
                };
                let verified = validate(&profile, &input, record.content(), &original, response)?;
                Some((verified, saved))
            }
            (_, result) => {
                if let Some((request, response)) = result {
                    self.records
                        .verify_discard(&profile, input.topic, &request, response)?;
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
                let damage = damage(reason);
                let tx = DamagedEvent {
                    received,
                    payload: input.payload,
                    boot,
                    sequence,
                    stable: stable.as_ref().map(StableBytes::as_bytes),
                }
                .stage_damage(&self.pool, &candidate, damage, ring.map(original_ring))
                .await
                .map_err(authorization)?;
                let proof = self
                    .host
                    .commit(candidate.without_receipt(), None, tx)
                    .await
                    .map_err(authorization)?;
                return Ok((Confirmation::unmeasured(proof), None));
            }
            BootEvidence::Identified(record) => record,
        };
        // Keep the transaction state out of the transport's inline future.
        // This delivery still owns and cancels all staging and commit work.
        Box::pin(self.commit_record(candidate, input, received, &profile, &event, accepted)).await
    }

    pub(super) async fn checked_turn(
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
        accepted: Option<(Accepted<'_>, Option<serde_json::Value>)>,
    ) -> Result<(Confirmation, Option<Vec<u8>>), Failure> {
        let route = &self.mapping.route.route;
        let key = event.identity();
        let ring = original_ring(key.queue_ring());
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
            time: accepted.as_ref().and_then(|_| timing(event)),
        };
        let proposed = disposition(self.records, event);
        if proposed.is_some_and(RecordDisposition::accepted) && accepted.is_none() {
            return Err(Rejected);
        }
        let offsets = match &accepted {
            Some((Accepted::Batch(batch), _)) => batch
                .frames()
                .iter()
                .map(|f| i64::from(f.offset_ms))
                .collect(),
            _ => Vec::new(),
        };
        let plan = match (&accepted, self.records) {
            (
                Some((verified, Some(worker))),
                Records::Telemetry {
                    provisioned,
                    template,
                },
            ) => Some(fleetiq_postgres::CanroverPlan {
                provisioned,
                offsets: &offsets,
                evaluate: move |context| {
                    verified.evaluate(profile, &context, worker, received, template)
                },
            }),
            _ => None,
        };
        let (tx, outcome) = record
            .stage_with_normaliser(
                &self.pool,
                &candidate,
                ring,
                proposed,
                |topic, bytes, history, stable, time| {
                    let BootEvidence::Identified(first) =
                        self.records.evidence(profile, topic, bytes).ok()?
                    else {
                        return None;
                    };
                    if first.identity() != key
                        || first.stable().as_bytes() != stable
                        || history.is_some_and(|h| h != first.history())
                        || (time.is_some() && timing(&first) != time)
                    {
                        return None;
                    }
                    disposition(self.records, &first)
                },
                plan,
            )
            .await
            .map_err(authorization)?;
        let proof = self
            .host
            .commit(candidate, Some(key.device_id()), tx)
            .await
            .map_err(authorization)?;
        if input.qos == 0 {
            return Ok((Confirmation::unmeasured(proof), None));
        }
        let receipt = match outcome {
            BootOutcome::Accepted => accepted.ok_or(Rejected)?.0.receipt(),
            BootOutcome::Quarantined => event.quarantined_receipt(),
        };
        let timing = Some(ReceiptAttempt {
            id,
            outcome,
            received,
            recovery: input.topic.ends_with("/recover"),
        });
        Ok((Confirmation { proof, timing }, Some(receipt)))
    }
}

pub(super) fn damage(reason: WireDamage) -> Damage {
    match reason {
        WireDamage::Malformed => Damage::Malformed,
        WireDamage::Identity => Damage::Identity,
        WireDamage::Version => Damage::Version,
        WireDamage::Publication => Damage::Publication,
    }
}

fn validate<'a>(
    profile: &'a BootProfile<'_>,
    input: &Delivery<'a>,
    content: EventContent,
    request: &'a LiveRequest,
    response: LiveResponse,
) -> Result<Accepted<'a>, Failure> {
    let recovery = input.topic.ends_with("/recover");
    if content == EventContent::Battery {
        let batch = if recovery {
            profile.validate_recovered_battery(input.topic, input.payload, request, response)
        } else {
            profile.validate_battery(input.topic, input.qos, input.retained, request, response)
        };
        batch.map(Accepted::Batch).map_err(|_| Rejected)
    } else {
        let event = if recovery {
            profile.validate_recovered(input.topic, input.payload, request, response)
        } else {
            profile.validate_live(input.topic, request, response)
        };
        event.map(Accepted::Application).map_err(|_| Rejected)
    }
}
