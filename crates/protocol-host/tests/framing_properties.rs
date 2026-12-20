//! Transport reads and package decisions at the public host buffer boundary.
#![cfg(test)]

#[path = "../../domain/tests/property_support/mod.rs"]
mod property_support;

use std::{collections::VecDeque, num::NonZeroUsize};

use fleetiq_protocol_host::{FramePoll, FramePollError, InputBufferError, SessionInputBuffer};
use fleetiq_protocol_sdk::FrameBoundary;
use hegel::{TestCase, generators as gs};
use property_support::settings;

#[derive(Clone, Copy, Debug)]
enum Action {
    Read(usize),
    Poll,
    Wait,
    Oversize(usize),
    PackageFailure,
    Overflow(usize),
}

use Action::{Overflow, Oversize, PackageFailure, Poll, Read, Wait};

#[derive(Debug)]
struct Stream {
    frames: Vec<Vec<u8>>,
    // The next frame is missing its last byte.
    suffix: Vec<u8>,
}

impl Stream {
    fn bytes(&self) -> Vec<u8> {
        self.frames
            .iter()
            .flatten()
            .chain(&self.suffix)
            .copied()
            .collect()
    }

    fn next_width(&self, emitted: usize) -> usize {
        self.frames
            .get(emitted)
            .map_or(self.suffix.len() + 1, Vec::len)
    }

    fn replay(&self, limit: usize, actions: &[Action]) -> Vec<Vec<u8>> {
        let wire = self.bytes();
        let mut input = wire.as_slice();
        let mut host = SessionInputBuffer::new(NonZeroUsize::new(limit).unwrap());
        let mut queue = VecDeque::new();
        let mut emitted = Vec::new();
        for &action in actions {
            let available = queue.len();
            let width = self.next_width(emitted.len());
            let mut poll = |decision| {
                host.poll_frame(|bytes| {
                    assert_eq!(bytes, queue.make_contiguous());
                    decision
                })
            };
            match action {
                Read(n) => {
                    let (chunk, rest) = input.split_at(n);
                    input = rest;
                    host.push(chunk).unwrap();
                    queue.extend(chunk.iter().copied());
                }
                Overflow(n) => {
                    assert_eq!(
                        host.push(&vec![0xff; n]),
                        Err(InputBufferError::LimitExceeded {
                            limit,
                            attempted: queue.len() + n,
                        })
                    );
                }
                Oversize(requested) => assert_eq!(
                    poll(Ok(boundary(requested))),
                    Err(FramePollError::FrameLengthExceedsBuffer {
                        requested,
                        available
                    })
                ),
                PackageFailure => assert_eq!(
                    poll(Err("package failed")),
                    Err(FramePollError::Package("package failed"))
                ),
                Poll if available >= width => {
                    let result = poll(Ok(boundary(width))).unwrap();
                    let FramePoll::Frame(frame) = result else {
                        panic!("expected a frame, got {result:?}")
                    };
                    let prefix = queue.drain(..width).collect::<Vec<_>>();
                    assert_eq!(frame.as_bytes(), prefix);
                    assert_eq!(frame.len(), width);
                    assert!(!frame.is_empty());
                    emitted.push(frame.into_bytes().into_vec());
                }
                Wait | Poll => assert_eq!(
                    poll(Ok(FrameBoundary::NeedMoreData)),
                    Ok(FramePoll::NeedMoreData)
                ),
            }
            assert_eq!(host.limit().get(), limit);
            assert_eq!(host.as_bytes(), queue.make_contiguous());
            assert_eq!(host.len(), queue.len());
            assert_eq!(host.is_empty(), queue.is_empty());
        }
        assert_eq!(input, b"");
        assert_eq!(emitted, self.frames);
        assert_eq!(host.as_bytes(), self.suffix);
        emitted
    }

    // Poll until the next known frame is incomplete after each read.
    fn schedule(&self, mut read_size: impl FnMut(usize) -> usize, limit: usize) -> Vec<Action> {
        let mut actions = Vec::new();
        let mut left = self.bytes().len();
        let mut available = 0;
        let mut emitted = 0;
        while left > 0 {
            let count = read_size(left.min(limit - available));
            actions.push(Read(count));
            left -= count;
            available += count;
            while available >= self.next_width(emitted) {
                actions.push(Poll);
                available -= self.next_width(emitted);
                emitted += 1;
            }
            actions.push(Poll);
        }
        actions
    }
}

fn boundary(width: usize) -> FrameBoundary {
    FrameBoundary::Frame {
        length: NonZeroUsize::new(width).unwrap(),
    }
}

fn draw_size(tc: &TestCase, min: usize, max: usize) -> usize {
    tc.draw(gs::integers::<usize>().min_value(min).max_value(max))
}

fn bytes(tc: &TestCase, size: usize) -> Vec<u8> {
    tc.draw(gs::binary().min_size(size).max_size(size))
}

/// A split frame can be dropped, or a coalesced read returned as one frame.
/// Draw 2–6 binary frames, a partial next frame and legal read sizes. Compare
/// one-byte and generated reads with the original frames and the FIFO after
/// every action. For AB, C and partial DE, reads A | BCDE must emit AB then C
/// and retain DE, just like A | B | C | D | E.
#[hegel::test(settings())]
fn chunk_boundaries_preserve_frames_and_the_incomplete_suffix(tc: TestCase) {
    let limit = draw_size(&tc, 3, 16);
    let count = draw_size(&tc, 2, 6);
    let stream = Stream {
        frames: (0..count)
            .map(|_| bytes(&tc, draw_size(&tc, 1, limit)))
            .collect(),
        suffix: bytes(&tc, draw_size(&tc, 1, limit - 1)),
    };
    let chunks = stream.schedule(|max| draw_size(&tc, 1, max), limit);
    let singles = stream.schedule(|_| 1, limit);
    tc.event(format!("frames = {count}"));
    tc.event(format!(
        "partial first read = {}",
        matches!(chunks[0], Read(n) if n < stream.frames[0].len())
    ));
    tc.event(format!(
        "coalesced = {}",
        chunks.windows(3).any(|w| matches!(w, [Poll, Poll, Poll]))
    ));
    tc.note(&format!(
        "limit={limit} {stream:?} reads={chunks:?} reference={singles:?}"
    ));
    assert_eq!(
        stream.replay(limit, &chunks),
        stream.replay(limit, &singles)
    );
}

/// Charging consumed bytes can reject exact refills. A failed operation or a
/// compaction can also steal suffix bytes. Fill the buffer, replace two short
/// frames at capacity, then extract up to and just beyond the midpoint of the
/// admitted stream. Compare errors, callback bytes, frames and retained FIFO
/// with a run omitting all probes. At limit 6 read ABCDEF, emit A, reject two bytes,
/// admit G, emit B and admit H. After failed polls, CD or CDE must leave EFGH
/// or FGH respectively. The next frame ends at F, leaving incomplete GH.
#[hegel::test(settings())]
fn rejected_actions_preserve_unread_bytes_and_exact_refills_across_compaction(tc: TestCase) {
    let half = draw_size(&tc, 2, 8);
    let first = draw_size(&tc, 1, half);
    let second = draw_size(&tc, 1, half);
    let prefix = first + second;
    let limit = prefix + 2 * half;
    let excess = draw_size(&tc, 1, 4);
    let probes = tc.draw(gs::permutations(&[
        Wait,
        PackageFailure,
        Oversize(limit + excess),
    ]));
    let clean = [
        Read(limit),
        Poll,
        Read(first),
        Poll,
        Read(second),
        Poll,
        Poll,
        Poll,
    ];
    tc.event(format!("wait first = {}", matches!(probes[0], Wait)));
    let mut actions = vec![
        Read(limit),
        Poll,
        Overflow(first + 1),
        Read(first),
        Poll,
        Read(second),
    ];
    actions.extend(probes);
    actions.extend([Overflow(excess), Poll, Poll, Poll]);
    tc.event(format!("excess = {excess}"));

    // Total admitted is twice (prefix + half). The first two polls
    // release less than remains, even before the second refill.
    for extra in [0, 1] {
        let stream = Stream {
            frames: [first, second, half + extra, half - extra]
                .map(|n| bytes(&tc, n))
                .to_vec(),
            suffix: bytes(&tc, prefix),
        };
        tc.note(&format!(
            "limit={limit} {stream:?} actions={actions:?} clean={clean:?}"
        ));
        assert_eq!(stream.replay(limit, &actions), stream.replay(limit, &clean));
    }
}
