use std::num::NonZeroUsize;

use fleetiq_protocol_sdk::{
    FrameProcessingOutput, ProposedReply, ProposedReplyError, ReplyRelease, SessionStateAction,
};

use crate::{
    AppliedFrameProcessingOutput, FrameProcessingGate, FrameProcessingLimits,
    FrameProcessingValidationError, SessionState, StagedReply,
};

fn apply(
    proposal: ProposedReply,
    max_reply_bytes: usize,
) -> Result<AppliedFrameProcessingOutput, FrameProcessingValidationError> {
    let count = NonZeroUsize::MIN;
    let limit = NonZeroUsize::new(max_reply_bytes).unwrap();
    FrameProcessingGate::new(FrameProcessingLimits::new(count, count, limit, limit)).apply(
        &mut SessionState::new(count),
        FrameProcessingOutput::new(Vec::new(), SessionStateAction::Keep, vec![proposal]),
    )
}

#[test]
fn empty_replies_are_rejected_at_the_package_contract() {
    assert_eq!(
        ProposedReply::new(Vec::new(), ReplyRelease::AfterProcessing),
        Err(ProposedReplyError::Empty)
    );
}

#[test]
fn processing_gated_reply_at_the_limit_is_ready() {
    let proposal = ProposedReply::new(b"hello".as_slice(), ReplyRelease::AfterProcessing).unwrap();
    let applied = apply(proposal, 5).unwrap();

    let [StagedReply::Ready(ready)] = applied.staged_replies() else {
        panic!("the processing-gated reply must be ready");
    };
    assert_eq!(ready.as_bytes(), b"hello");
    assert_eq!(ready.durable_acceptance(), None);
}

#[test]
fn debug_output_does_not_expose_reply_bytes() {
    for release in [
        ReplyRelease::AfterProcessing,
        ReplyRelease::AfterDurableAcceptance,
    ] {
        let proposal = ProposedReply::new(b"secret".as_slice(), release).unwrap();
        let proposal_debug = format!("{proposal:?}");
        let applied = apply(proposal, 16).unwrap();
        let staged_debug = format!("{:?}", applied.staged_replies());

        assert!(proposal_debug.contains("length: 6"));
        assert!(!proposal_debug.contains("secret"));
        assert!(staged_debug.contains("length: 6"));
        assert!(!staged_debug.contains("secret"));
    }
}

#[test]
fn ipc_reproposal_keeps_the_durable_release_condition_after_restaging() {
    let proposal =
        ProposedReply::new(b"ack".as_slice(), ReplyRelease::AfterDurableAcceptance).unwrap();
    let applied = apply(proposal.clone(), 8).unwrap();
    let [StagedReply::AwaitingDurableAcceptance(deferred)] = applied.staged_replies() else {
        panic!("the reply must await durable acceptance");
    };

    let recovered = deferred.clone().into_proposal();
    assert_eq!(recovered, proposal);
    let restaged = apply(recovered, 8).unwrap();
    assert_eq!(restaged.staged_replies(), applied.staged_replies());
}
