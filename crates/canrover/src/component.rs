#[allow(
    unsafe_code,
    clippy::same_length_and_capacity,
    clippy::mem_forget,
    reason = "Generated canonical ABI exports use unsafe, allocate buffers with capacity equal to length, and transfer ownership with mem::forget"
)]
mod bindings;
use bindings::exports::fleetiq::protocol_package::{
    identification,
    runtime::{
        FrameBoundary, FrameProcessingOutput, Guest, InvocationInput, PackageError,
        SessionStateAction,
    },
};

struct Package;

const INVALID: PackageError = PackageError { code: 1 };

impl Guest for Package {
    fn locate_frame(input: InvocationInput) -> Result<FrameBoundary, PackageError> {
        if !input.session_state.is_empty()
            || !(1..=crate::cbor::MAX_BYTES).contains(&input.payload.len())
        {
            return Err(INVALID);
        }
        u32::try_from(input.payload.len())
            .map(FrameBoundary::Frame)
            .map_err(|_| INVALID)
    }

    fn process_frame(input: InvocationInput) -> Result<FrameProcessingOutput, PackageError> {
        if !input.session_state.is_empty() {
            return Err(INVALID);
        }
        let map = crate::cbor::Map::publication(&input.payload).ok_or(INVALID)?;
        #[cfg(feature = "battery-catalogue")]
        if map.text("mt") == Some("tlm") {
            return battery_outputs(&map);
        }
        if matches!(map.text("mt"), Some("meta" | "status")) {
            crate::state::validate(&map).ok_or(INVALID)?;
        } else {
            #[cfg(feature = "application-records")]
            crate::application::validate(&map).ok_or(INVALID)?;
            #[cfg(not(feature = "application-records"))]
            crate::boot::validate(&map).ok_or(INVALID)?;
        }
        Ok(FrameProcessingOutput {
            decoded_outputs: vec![],
            session_state: SessionStateAction::Keep,
            replies: vec![],
        })
    }
}

impl identification::Guest for Package {
    fn identify(_: InvocationInput) -> Result<identification::IdentityClaim, PackageError> {
        // Device identity comes from the commissioned topic alone.
        Err(INVALID)
    }
}

#[cfg(feature = "battery-catalogue")]
fn battery_outputs(map: &crate::cbor::Map<'_>) -> Result<FrameProcessingOutput, PackageError> {
    use crate::battery::{self, Reading, Value};
    use bindings::exports::fleetiq::protocol_package::runtime::{
        DecodedOutput, DecodedValue, ObservationQuality,
    };
    let batch = battery::decode(map).ok_or(INVALID)?;
    let mut decoded_outputs = Vec::new();
    for sample in batch.samples {
        let (quality, value) = match sample.reading {
            Reading::Good(value) => (ObservationQuality::Good, value),
            Reading::OutOfRange(value) => (ObservationQuality::Uncertain, value),
            Reading::NotAvailable | Reading::SourceError => continue,
        };
        decoded_outputs.push(DecodedOutput {
            endpoint_id: battery::SLOT.into(),
            signal_id: sample.signal.key.into(),
            value: match value {
                Value::Integer(n) => DecodedValue::Integer(n),
                Value::Decimal(text) => DecodedValue::Decimal(text),
            },
            source_unit: Some(sample.signal.unit.into()),
            device_recorded_at_ms: batch
                .frames
                .get(sample.frame)
                .ok_or(INVALID)?
                .recorded_at_ms,
            quality,
        });
    }
    Ok(FrameProcessingOutput {
        decoded_outputs,
        session_state: SessionStateAction::Keep,
        replies: vec![],
    })
}
