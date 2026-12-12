use std::num::NonZeroUsize;

use fleetiq_protocol_sdk::{FrameBoundary as SdkFrameBoundary, FrameProcessingInput, FramingInput};

use super::{
    PROTOCOL_PACKAGE_ABI_VERSION, PROTOCOL_PACKAGE_WIT, PROTOCOL_PACKAGE_WORLD,
    bindings::exports::fleetiq::protocol_package::runtime as wit, conversion::ComponentOutputError,
};

#[test]
fn public_identity_matches_the_versioned_wit_package() {
    assert_eq!(PROTOCOL_PACKAGE_ABI_VERSION, "0.1.0");
    assert_eq!(
        PROTOCOL_PACKAGE_WORLD,
        "fleetiq:protocol-package/protocol-package@0.1.0"
    );
    assert!(PROTOCOL_PACKAGE_WIT.contains("package fleetiq:protocol-package@0.1.0;"));
    assert!(PROTOCOL_PACKAGE_WIT.contains("world protocol-package"));
}

#[test]
fn semantic_inputs_are_copied_into_component_owned_values() {
    let framing: wit::InvocationInput = FramingInput::new(b"unread", b"framing-state").into();
    let processing: wit::InvocationInput =
        FrameProcessingInput::new(b"frame", b"processing-state").into();

    assert_eq!(framing.payload, b"unread");
    assert_eq!(framing.session_state, b"framing-state");
    assert_eq!(processing.payload, b"frame");
    assert_eq!(processing.session_state, b"processing-state");
}

#[test]
fn valid_frame_decisions_cross_the_component_boundary() {
    assert_eq!(
        SdkFrameBoundary::try_from(wit::FrameBoundary::NeedMoreData),
        Ok(SdkFrameBoundary::NeedMoreData)
    );
    assert_eq!(
        SdkFrameBoundary::try_from(wit::FrameBoundary::Frame(5)),
        Ok(SdkFrameBoundary::Frame {
            length: NonZeroUsize::new(5).unwrap()
        })
    );
}

#[test]
fn a_zero_component_frame_length_is_rejected() {
    assert_eq!(
        SdkFrameBoundary::try_from(wit::FrameBoundary::Frame(0)),
        Err(ComponentOutputError::ZeroFrameLength)
    );
}
