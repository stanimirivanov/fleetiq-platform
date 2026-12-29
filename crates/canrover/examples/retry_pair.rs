//! Offline comparison of two FMS observations. No device or broker effects.
use fleetiq_canrover::{BootEvidence, BootProfile, BootRecord, EventContent};
use std::{
    io::{self, Read},
    process::ExitCode,
};

// Two hex-encoded 16 KiB payloads plus bounded topics, envelope and scope.
const INPUT_LIMIT: u64 = 2 * (2 * 16_384 + 128) + 64;

fn observation<'a>(profile: &'a BootProfile<'_>, line: &str) -> Option<BootRecord<'a>> {
    let mut fields = line.split(' ');
    let ("1", "0") = (fields.next()?, fields.next()?) else {
        return None;
    };
    let topic = fields.next()?;
    let hex = fields.next()?;
    if fields.next().is_some()
        || !hex.bytes().all(|byte| byte.is_ascii_hexdigit())
        || !hex.len().is_multiple_of(2)
        || hex.len() > 2 * profile.max_payload
    {
        return None;
    }
    let bytes = hex
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(str::from_utf8(pair).ok()?, 16).ok())
        .collect::<Option<Vec<_>>>()?;
    let BootEvidence::Identified(record) = profile.normaliser_evidence(topic, &bytes).ok()? else {
        return None;
    };
    match record.content() {
        EventContent::Stored | EventContent::Unreadable => None,
        _ => Some(record),
    }
}

enum Comparison {
    DifferentKey,
    ChangedContent,
    SameRecord,
}

fn compare(input: &str) -> Option<Comparison> {
    let mut lines = input.lines();
    let mut scope = lines.next()?.split(' ');
    let profile = BootProfile {
        org: scope.next()?,
        did: scope.next()?,
        max_payload: scope.next()?.parse().ok()?,
        // Host evidence never loads or admits a guest.
        artifact_sha256: [0; 32],
    };
    if scope.next().is_some() || !(512..=16_384).contains(&profile.max_payload) {
        return None;
    }
    let first = observation(&profile, lines.next()?)?;
    let second = observation(&profile, lines.next()?)?;
    if lines.next().is_some() {
        return None;
    }
    Some(if first.identity() != second.identity() {
        Comparison::DifferentKey
    } else if first.stable() != second.stable() {
        Comparison::ChangedContent
    } else {
        Comparison::SameRecord
    })
}

fn main() -> ExitCode {
    let mut input = String::new();
    let result = io::stdin()
        .take(INPUT_LIMIT + 1)
        .read_to_string(&mut input)
        .ok()
        .filter(|&size| size as u64 <= INPUT_LIMIT)
        .and_then(|_| compare(&input));
    let (label, code) = match result {
        Some(Comparison::SameRecord) => ("same-record", ExitCode::SUCCESS),
        Some(Comparison::DifferentKey) => ("different-key", ExitCode::FAILURE),
        Some(Comparison::ChangedContent) => ("changed-content", ExitCode::FAILURE),
        None => ("incomplete", ExitCode::from(2)),
    };
    println!("{label}");
    code
}
