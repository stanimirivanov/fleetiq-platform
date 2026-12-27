//! Check the exact wrapper before trusting any of its original record claims.
use super::{
    BootEvidence, BootProfile, BootRecord, Damage, EventContent, EventIdentity, Map, NonZeroU32,
    QueueRing, Rejection, StableBytes,
};

use crate::BootEvent;
use fleetiq_protocol_sdk::live_wire::{LiveRequest, LiveResponse};

impl BootProfile<'_> {
    /// Bind an isolated ordinary application turn to a validated normal recovery.
    /// The original publication remains the entire recovery envelope.
    /// # Errors
    /// Denies a different topic, invalid wrapper, stored content, substituted
    /// worker input, invalid record or incompatible worker result.
    pub fn validate_recovered<'a>(
        &'a self,
        topic: &str,
        wrapper: &'a [u8],
        request: &LiveRequest,
        response: LiveResponse,
    ) -> Result<BootEvent<'a>, Rejection> {
        self.verify_turn(topic, request, response)?;
        let BootEvidence::Identified(record) = self.evidence(topic, wrapper)? else {
            return Err(Rejection::Format);
        };
        if !topic.ends_with("/recover")
            || !matches!(
                record.content,
                EventContent::Boot | EventContent::Application | EventContent::DeviceAlarm
            )
            || request.unread != record.stable.as_bytes()
        {
            return Err(Rejection::Mismatch);
        }
        Ok(BootEvent {
            identity: record.identity,
            history: false,
            publication: wrapper,
            stable: record.stable,
        })
    }

    pub(super) fn recovery(
        &self,
        map: &Map<'_>,
        len: usize,
        boot: Option<NonZeroU32>,
        sequence: Option<u32>,
    ) -> BootEvidence<'_> {
        let raw = map.binary("raw").filter(|raw| !raw.is_empty());
        let damaged = |reason| BootEvidence::Damaged {
            reason,
            ring: ring(map),
            boot,
            sequence,
            stable: raw.map(|bytes| StableBytes(bytes.to_vec())),
        };
        if map.version().is_none() {
            return damaged(Damage::Version);
        }
        let (Some(boot), Some(sequence), Some(ring)) = (boot, sequence, ring(map)) else {
            return damaged(Damage::Identity);
        };
        let identity = EventIdentity {
            org: self.org,
            did: self.did,
            ring,
            boot,
            sequence,
        };
        let Some(raw) = raw else {
            return damaged(Damage::Malformed);
        };
        let stable = StableBytes(raw.to_vec());
        let content = match identity.recovered_content(map, len, &stable) {
            Ok(content) => content,
            Err(reason) => return damaged(reason),
        };
        BootEvidence::Identified(BootRecord {
            identity,
            history: false,
            published_ms: None,
            stable,
            content,
        })
    }
}

impl BootEvent<'_> {
    pub(in crate::host) fn matches_recovery(&self, map: &Map<'_>, len: usize) -> bool {
        map.version().is_some()
            && map.number("b") == Some(self.identity.boot.get())
            && map.number("sq") == Some(self.identity.sequence)
            && ring(map) == Some(self.identity.ring)
            && map.get("stored").is_none()
            && map.binary("raw") == Some(self.stable.as_bytes())
            && matches!(
                self.identity.recovered_content(map, len, &self.stable),
                Ok(EventContent::Boot | EventContent::Application | EventContent::DeviceAlarm)
            )
    }
}

fn ring(map: &Map<'_>) -> Option<QueueRing> {
    match map.text("ring")? {
        "e" => Some(QueueRing::Event),
        "t" => Some(QueueRing::Telemetry),
        _ => None,
    }
}

impl EventIdentity<'_> {
    fn recovered_content(
        self,
        map: &Map<'_>,
        len: usize,
        raw: &StableBytes,
    ) -> Result<EventContent, Damage> {
        if map.text("mt") != Some("recover")
            || map.get("h").is_some()
            || map.get("tp").is_some()
            || len > 1133
            || map.binary("digest") != Some(raw.digest().as_slice())
        {
            return Err(Damage::Malformed);
        }
        if !self.matches_claims(map) {
            return Err(Damage::Identity);
        }
        match map.get("stored") {
            None => self.normal(raw.as_bytes()),
            Some([0xf5]) if len <= 1103 => self.stored(raw.as_bytes()),
            _ => Err(Damage::Malformed),
        }
    }

    pub(super) fn matches_claims(self, map: &Map<'_>) -> bool {
        [("org", self.org), ("did", self.did), ("ring", self.ring())]
            .iter()
            .all(|&(key, expected)| map.get(key).is_none() || map.text(key) == Some(expected))
    }

    fn stored(self, raw: &[u8]) -> Result<EventContent, Damage> {
        // NORLOG_MAX_DATA bounds every format. In particular, do not treat
        // a little-endian NOR record marker as a future FMSQ version.
        // Even a future layout needs a version and a nonempty body.
        if !(2..=1024).contains(&raw.len()) || raw.starts_with(b"RL") {
            return Err(Damage::Malformed);
        }
        if raw.first() != Some(&1) {
            return Ok(EventContent::Stored);
        }
        let (header, body) = raw.split_first_chunk::<24>().ok_or(Damage::Malformed)?;
        let [_, kind, clock, flags, b0, b1, b2, b3, s0, s1, s2, s3, ..] = *header;
        let ring = match kind {
            1 | 2 => QueueRing::Event,
            3 | 4 => QueueRing::Telemetry,
            _ => return Err(Damage::Identity),
        };
        if self.ring != ring
            || self.boot.get() != u32::from_le_bytes([b0, b1, b2, b3])
            || self.sequence != u32::from_le_bytes([s0, s1, s2, s3])
        {
            return Err(Damage::Identity);
        }
        if clock > 2
            || flags != 0
            || (clock == 0 && !header.ends_with(&[0xff; 4]))
            || !crate::cbor::single_body(body)
        {
            return Err(Damage::Malformed);
        }
        Ok(EventContent::Stored)
    }

    fn normal(self, raw: &[u8]) -> Result<EventContent, Damage> {
        let parsed = Map::parse(raw);
        let complete = parsed.is_some();
        let map = parsed
            .or_else(|| Map::readable_prefix(raw))
            .ok_or(Damage::Malformed)?;
        if map.get("pv").is_some() && map.version().is_none() {
            return Err(Damage::Version);
        }
        if map.get("tp").is_some() || map.get("h").is_some() {
            return Err(Damage::Publication);
        }
        if !self.matches_claims(&map)
            || (map.get("b").is_some() && map.number("b") != Some(self.boot.get()))
            || (map.get("sq").is_some() && map.number("sq") != Some(self.sequence))
        {
            return Err(Damage::Identity);
        }
        // Even a truncated E record can expose the normaliser's namespace.
        // Check readable authority before granting unreadable quarantine.
        if self.ring == QueueRing::Event && map.text("k").is_some_and(|k| k.starts_with("data.")) {
            return Err(Damage::Identity);
        }
        let kind = map.text("mt");
        match (self.ring, kind) {
            (QueueRing::Event, Some("evt")) => {
                if map.get("src").is_some() && !super::event_source(&map) {
                    return Err(Damage::Identity);
                }
            }
            (QueueRing::Event, Some("alm")) => check_alarm_authority(&map)?,
            (QueueRing::Event, None) if map.get("mt").is_none() => {
                // In deterministic CBOR, by precedes mt. A readable publisher
                // or known alarm key still identifies alarm authority.
                if map.get("by").is_some()
                    || map
                        .text("k")
                        .and_then(crate::state::alarm_severity)
                        .is_some()
                {
                    check_alarm_authority(&map)?;
                }
                return Ok(EventContent::Unreadable);
            }
            (QueueRing::Telemetry, Some("tlm" | "diag")) => {}
            (_, None) if map.get("mt").is_none() => return Ok(EventContent::Unreadable),
            _ => return Err(Damage::Identity),
        }
        if !complete || ["pv", "b", "sq"].iter().any(|key| map.get(key).is_none()) {
            return Ok(EventContent::Unreadable);
        }
        match kind {
            Some("evt") if super::event_source(&map) => Ok(super::event_content(&map)),
            Some("diag") => Ok(super::event_content(&map)),
            Some("alm") if crate::application::device_source(&map) => {
                Ok(super::event_content(&map))
            }
            Some("evt" | "alm") => Err(Damage::Identity),
            _ => Ok(EventContent::Other),
        }
    }
}

fn check_alarm_authority(map: &Map<'_>) -> Result<(), Damage> {
    if (map.get("src").is_some() && map.text("src") != Some("dev"))
        || (map.get("by").is_some() && map.text("by") != Some("device"))
    {
        return Err(Damage::Identity);
    }
    Ok(())
}
