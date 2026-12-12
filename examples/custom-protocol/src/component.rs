//! Generated canonical ABI glue stays at the guest boundary.
// Only generated canonical ABI exports may use unsafe; the architecture sensor
// validates this out-of-line module and rejects every other unsafe allowance.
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
        ObservationQuality, PackageError, ProposedReply, ReplyRelease, SessionStateAction,
    },
};
struct Package;
fn error() -> PackageError {
    PackageError { code: 1 }
}
fn serial(frame: &[u8]) -> Result<String, PackageError> {
    let [length, 1, bytes @ ..] = frame else {
        return Err(error());
    };
    if !(1..=32).contains(&bytes.len())
        || usize::from(*length) + 1 != frame.len()
        || !bytes.iter().all(u8::is_ascii_alphanumeric)
    {
        return Err(error());
    }
    String::from_utf8(bytes.to_vec()).map_err(|_| error())
}
impl Guest for Package {
    fn locate_frame(input: InvocationInput) -> Result<FrameBoundary, PackageError> {
        let Some(&length) = input.payload.first() else {
            return Ok(FrameBoundary::NeedMoreData);
        };
        if !(2..=33).contains(&length) {
            return Err(error());
        }
        let length = u32::from(length) + 1;
        Ok(
            if input.payload.len() < usize::try_from(length).map_err(|_| error())? {
                FrameBoundary::NeedMoreData
            } else {
                FrameBoundary::Frame(length)
            },
        )
    }
    fn process_frame(input: InvocationInput) -> Result<FrameProcessingOutput, PackageError> {
        let frame = &input.payload;
        let [length, kind, payload @ ..] = frame.as_slice() else {
            return Err(error());
        };
        if payload.is_empty() || usize::from(*length) + 1 != frame.len() {
            return Err(error());
        }
        match (kind, payload) {
            (1, _) => {
                let serial = serial(frame)?;
                Ok(FrameProcessingOutput {
                    decoded_outputs: vec![],
                    session_state: SessionStateAction::Replace(serial.into_bytes()),
                    replies: vec![ProposedReply {
                        bytes: vec![1],
                        release: ReplyRelease::AfterProcessing,
                    }],
                })
            }
            (2, [high, low]) if !input.session_state.is_empty() => {
                let value = i16::from_be_bytes([*high, *low]);
                Ok(FrameProcessingOutput {
                    decoded_outputs: vec![DecodedOutput {
                        endpoint_id: "main".into(),
                        signal_id: "temperature".into(),
                        value: DecodedValue::Integer(i64::from(value)),
                        source_unit: None,
                        device_recorded_at_ms: None,
                        quality: ObservationQuality::Good,
                    }],
                    session_state: SessionStateAction::Keep,
                    replies: vec![ProposedReply {
                        bytes: vec![1],
                        release: ReplyRelease::AfterDurableAcceptance,
                    }],
                })
            }
            _ => Err(error()),
        }
    }
}
impl identification::Guest for Package {
    fn identify(input: InvocationInput) -> Result<identification::IdentityClaim, PackageError> {
        Ok(identification::IdentityClaim {
            kind: "serial".into(),
            value: serial(&input.payload)?,
        })
    }
}
