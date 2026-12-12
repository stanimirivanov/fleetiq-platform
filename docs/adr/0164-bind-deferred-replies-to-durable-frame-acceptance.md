# ADR 0164: Bind deferred replies to durable frame acceptance

## Status

Proposed, 12 December 2026.

Supersedes: ADR 0011 (reply staging and deferred release API only), ADR 0032 (deferred release API only). Superseded by: none.

## Context

[ADR 0011](0011-host-gated-protocol-replies.md) delegated frame association to
orchestration. Its `DeferredReply::release(&AcceptedMessage)` accepted any
message value, including one created without a successful durability operation.
[ADR 0032](0032-gate-processed-frame-effects-on-durable-acceptance.md) paired the
processed frame and its accepted message in ingestion, but still used the host
release method. The interface allowed callers to bypass that association.

## Decision

Stage replies through
[`FrameProcessingGate::apply`](../../crates/protocol-host/src/processing_gate.rs).
Per-reply staging is private. Validation reports the ordered reply position and
the structured staging error. The host can transfer a deferred reply's original
validated `ProposedReply` to the IPC adapter for receiving-side validation and
restaging.

Ingestion binds withheld replies to the trusted tenant and accepted-message
identity before storage. The [append flow](../../crates/ingestion/src/frame_acceptance/pending.rs)
can issue its receipt after successful append and full immutable-content
comparison. The [live TCP turn](../../crates/ingestion/src/live_session/session/turn.rs)
can issue its receipt after successful enqueue of the exact bound work. Each
operation owns the construction of its receipt. Settlement consumes the bound
batch and verifies both identities before releasing any bytes. Released
acknowledgements retain the accepted-message ID.

The release conditions, transport ownership, and remaining decisions in ADR
0011 and ADR 0032 still apply. The append flow keeps the original pending work
on append failure or mismatched content. The live TCP turn preserves the
leading processing replies, enqueue, held replies in package order, and
checkpoint completion sequence from [ADR 0116](0116-accept-bounded-durable-tcp-sessions.md).

## Consequences

Rust callers move from the former per-reply `ReplyGate` and direct deferred
release APIs to frame staging and ingestion settlement. Roll out or revert the
host and ingestion code with their callers in one workspace build. Reply bytes,
SDK release conditions, the serialized private IPC envelope, and database
schemas stay the same.

## Alternatives considered

Keep `DeferredReply::release` and add a trusted frame ID to its arguments. A
caller could still supply an uncommitted message value with matching IDs. Move
receipt issuance into shared settlement code. That would separate confirmation
from adapter-specific append or enqueue sequencing and retry ownership.
