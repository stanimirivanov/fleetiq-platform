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
        DecodedOutput, DecodedValue, FrameBoundary, FrameProcessingOutput, Guest, InvocationInput,
        ObservationQuality, PackageError, SessionStateAction,
    },
};

struct Package;

fn parse(input: &InvocationInput) -> Result<(&str, i32), PackageError> {
    crate::decode(&input.payload, &input.session_state).ok_or(PackageError { code: 1 })
}

impl Guest for Package {
    fn locate_frame(input: InvocationInput) -> Result<FrameBoundary, PackageError> {
        parse(&input)?;
        u32::try_from(input.payload.len())
            .map(FrameBoundary::Frame)
            .map_err(|_| PackageError { code: 1 })
    }

    fn process_frame(input: InvocationInput) -> Result<FrameProcessingOutput, PackageError> {
        let (_, count) = parse(&input)?;
        Ok(FrameProcessingOutput {
            decoded_outputs: vec![DecodedOutput {
                endpoint_id: "gateway".into(),
                signal_id: "count".into(),
                value: DecodedValue::Integer(i64::from(count)),
                source_unit: None,
                device_recorded_at_ms: None,
                quality: ObservationQuality::Good,
            }],
            session_state: SessionStateAction::Keep,
            replies: vec![],
        })
    }
}

impl identification::Guest for Package {
    fn identify(input: InvocationInput) -> Result<identification::IdentityClaim, PackageError> {
        let (identifier, _) = parse(&input)?;
        Ok(identification::IdentityClaim {
            kind: "gateway".into(),
            value: identifier.into(),
        })
    }
}
