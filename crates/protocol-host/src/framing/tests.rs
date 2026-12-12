use std::{convert::Infallible, error::Error, fmt, num::NonZeroUsize};

use fleetiq_protocol_sdk::FrameBoundary;

use super::{FramePoll, FramePollError, InputBufferError, SessionInputBuffer};

fn limit(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).expect("test limits are nonzero")
}

fn binary_boundary(input: &[u8]) -> FrameBoundary {
    if input.len() < 2 {
        return FrameBoundary::NeedMoreData;
    }

    let payload_length = usize::from(u16::from_be_bytes([input[0], input[1]]));
    let frame_length = payload_length + 2;
    if input.len() < frame_length {
        return FrameBoundary::NeedMoreData;
    }

    FrameBoundary::Frame {
        length: NonZeroUsize::new(frame_length).expect("the header makes the frame nonzero"),
    }
}

fn newline_boundary(input: &[u8]) -> FrameBoundary {
    let Some(terminator) = input.iter().position(|byte| *byte == b'\n') else {
        return FrameBoundary::NeedMoreData;
    };

    FrameBoundary::Frame {
        length: NonZeroUsize::new(terminator + 1).expect("the terminator is part of the frame"),
    }
}

#[track_caller]
fn assert_next_newline_frame(buffer: &mut SessionInputBuffer, expected: &[u8]) {
    let FramePoll::Frame(frame) = buffer
        .poll_frame(|input| Ok::<_, Infallible>(newline_boundary(input)))
        .expect("the setup frame is valid")
    else {
        panic!("expected a complete newline-terminated frame in test setup");
    };
    assert_eq!(frame.as_bytes(), expected);
}

#[test]
fn fragmented_binary_input_is_retained_until_the_frame_is_complete() {
    let mut buffer = SessionInputBuffer::new(limit(32));

    buffer.push(&[0]).expect("first fragment fits");
    assert_eq!(
        buffer.poll_frame(|input| Ok::<_, Infallible>(binary_boundary(input))),
        Ok(FramePoll::NeedMoreData)
    );
    assert_eq!(buffer.as_bytes(), &[0]);

    buffer.push(&[3, b'a']).expect("second fragment fits");
    assert_eq!(
        buffer.poll_frame(|input| Ok::<_, Infallible>(binary_boundary(input))),
        Ok(FramePoll::NeedMoreData)
    );

    buffer.push(b"bc").expect("final fragment fits");
    let FramePoll::Frame(frame) = buffer
        .poll_frame(|input| Ok::<_, Infallible>(binary_boundary(input)))
        .expect("the complete frame is valid")
    else {
        panic!("the package should locate the completed binary frame");
    };

    assert_eq!(frame.as_bytes(), &[0, 3, b'a', b'b', b'c']);
    assert!(buffer.is_empty());
}

#[test]
fn coalesced_structured_frames_are_extracted_one_at_a_time() {
    let mut buffer = SessionInputBuffer::new(limit(64));

    buffer.push(br#"{"value":1"#).expect("fragment fits");
    assert_eq!(
        buffer.poll_frame(|input| Ok::<_, Infallible>(newline_boundary(input))),
        Ok(FramePoll::NeedMoreData)
    );

    buffer
        .push(b"}\n{\"value\":2")
        .expect("coalesced input fits");

    let FramePoll::Frame(first) = buffer
        .poll_frame(|input| Ok::<_, Infallible>(newline_boundary(input)))
        .expect("the first frame is valid")
    else {
        panic!("the first structured frame should be complete");
    };
    assert_eq!(first.as_bytes(), b"{\"value\":1}\n");
    assert_eq!(buffer.as_bytes(), b"{\"value\":2");
    assert_eq!(
        buffer.poll_frame(|input| Ok::<_, Infallible>(newline_boundary(input))),
        Ok(FramePoll::NeedMoreData)
    );
    assert_eq!(buffer.as_bytes(), b"{\"value\":2");
    buffer.push(b"}\n").expect("second frame remainder fits");

    let FramePoll::Frame(second) = buffer
        .poll_frame(|input| Ok::<_, Infallible>(newline_boundary(input)))
        .expect("the second frame is valid")
    else {
        panic!("the coalesced structured frame should remain available");
    };
    assert_eq!(second.as_bytes(), b"{\"value\":2}\n");
    assert!(buffer.is_empty());
}

#[test]
fn input_that_crosses_the_unread_limit_after_consumption_is_rejected_atomically() {
    let mut buffer = SessionInputBuffer::new(limit(5));
    buffer.push(b"x\nabc").expect("coalesced input fits");
    assert_next_newline_frame(&mut buffer, b"x\n");

    buffer.push(b"de").expect("five unread bytes fit exactly");
    assert_eq!(buffer.len(), 5);
    assert_eq!(
        buffer.push(b"f"),
        Err(InputBufferError::LimitExceeded {
            limit: 5,
            attempted: 6,
        })
    );
    assert_eq!(buffer.as_bytes(), b"abcde");
}

#[test]
fn a_package_cannot_consume_bytes_that_are_not_available() {
    let mut buffer = SessionInputBuffer::new(limit(8));
    buffer.push(b"x\nabc").expect("coalesced input fits");
    assert_next_newline_frame(&mut buffer, b"x\n");

    let result = buffer.poll_frame::<Infallible>(|_| Ok(FrameBoundary::Frame { length: limit(4) }));

    assert_eq!(
        result,
        Err(FramePollError::FrameLengthExceedsBuffer {
            requested: 4,
            available: 3,
        })
    );
    assert_eq!(buffer.as_bytes(), b"abc");
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TestPackageError;

impl fmt::Display for TestPackageError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("invalid test prefix")
    }
}

impl Error for TestPackageError {}

#[test]
fn a_package_failure_preserves_unread_input() {
    let mut buffer = SessionInputBuffer::new(limit(8));
    buffer.push(b"x\nabc").expect("coalesced input fits");
    assert_next_newline_frame(&mut buffer, b"x\n");

    assert_eq!(
        buffer.poll_frame(|input| {
            assert_eq!(input, b"abc");
            Err(TestPackageError)
        }),
        Err(FramePollError::Package(TestPackageError))
    );
    assert_eq!(buffer.as_bytes(), b"abc");
}

#[test]
fn many_coalesced_frames_are_extracted_in_order() {
    let frame_count = 4096_u16;
    let input: Vec<_> = (0..frame_count).flat_map(u16::to_be_bytes).collect();
    let mut buffer = SessionInputBuffer::new(limit(input.len()));
    buffer.push(&input).expect("all frames fit in one append");

    for sequence in 0..frame_count {
        let FramePoll::Frame(frame) = buffer
            .poll_frame(|_| Ok::<_, Infallible>(FrameBoundary::Frame { length: limit(2) }))
            .expect("each frame fits")
        else {
            panic!("expected a frame");
        };
        assert_eq!(*frame.into_bytes(), sequence.to_be_bytes());
    }
    assert!(buffer.is_empty());
    assert_eq!(buffer, SessionInputBuffer::new(buffer.limit()));
}

#[test]
fn equality_and_clone_use_unread_bytes_and_limit() {
    let mut consumed = SessionInputBuffer::new(limit(8));
    consumed.push(b"x\nabc").expect("coalesced input fits");
    let FramePoll::Frame(frame) = consumed
        .poll_frame(|input| Ok::<_, Infallible>(newline_boundary(input)))
        .expect("first frame can be consumed")
    else {
        panic!("expected a frame before the unread suffix");
    };

    let mut fresh = SessionInputBuffer::new(limit(8));
    fresh.push(b"abc").expect("unread suffix fits");
    let mut different_bytes = SessionInputBuffer::new(limit(8));
    different_bytes.push(b"xyz").expect("unread suffix fits");
    let mut different_limit = SessionInputBuffer::new(limit(9));
    different_limit.push(b"abc").expect("unread suffix fits");

    let clone = consumed.clone();
    assert_eq!(consumed, fresh);
    assert_eq!(clone, fresh);
    assert_ne!(clone, different_bytes);
    assert_ne!(clone, different_limit);

    consumed.push(b"d").expect("room for one more byte");
    assert_ne!(consumed, clone);
    assert_eq!(clone.as_bytes(), b"abc");
    assert_eq!(frame.as_bytes(), b"x\n");
}

#[test]
fn wire_frame_debug_output_does_not_expose_payload_bytes() {
    let mut buffer = SessionInputBuffer::new(limit(8));
    buffer.push(b"secret\n").expect("input fits");
    let FramePoll::Frame(frame) = buffer
        .poll_frame(|input| Ok::<_, Infallible>(newline_boundary(input)))
        .expect("the frame is valid")
    else {
        panic!("the newline-terminated frame should be complete");
    };

    let debug = format!("{frame:?}");
    assert!(debug.contains("length: 7"));
    assert!(!debug.contains("secret"));
}

#[test]
fn session_input_debug_reports_only_unread_length_and_limit() {
    let sentinel = b"secret";
    let numeric_sentinel = format!("{sentinel:?}");
    let numeric_sentinel = numeric_sentinel.trim_matches(['[', ']']);
    let mut buffer = SessionInputBuffer::new(limit(16));
    buffer.push(b"x\n").expect("first frame fits");
    buffer.push(sentinel).expect("sentinel fits");

    let debug = format!("{buffer:?}");
    assert!(!debug.contains("secret"));
    assert!(!debug.contains(numeric_sentinel));
    assert_eq!(debug, "SessionInputBuffer { length: 8, limit: 16, .. }");

    assert_next_newline_frame(&mut buffer, b"x\n");

    let debug = format!("{buffer:?}");
    assert!(!debug.contains("secret"));
    assert!(!debug.contains(numeric_sentinel));
    assert_eq!(debug, "SessionInputBuffer { length: 6, limit: 16, .. }");
}
