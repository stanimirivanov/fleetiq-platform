# ADR 0184: Correct CANRover decoded revisions

## Status

Proposed, 28 December 2026.

Supersedes: none. Superseded by: none.

## Context

The [normaliser agreement](https://github.com/dannypm/CANRover/blob/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/docs/decision/protocol-design/0022-decoded-stream-for-the-fms.md)
requires higher revisions for better [boot evidence](0179-resolve-canrover-acquisition-times.md)
or a corrected catalogue. The [first turn](0182-commit-canrover-telemetry.md)
also determines equipment alarms and delivery obligations. Replaying a
live turn could repeat an alarm or release a device record.

## Decision

Use an explicit [historical operation](../../crates/server/src/mqtt_ingestion/canrover/normaliser/correction.rs)
on the original commissioned tenant, device, org, DID, boot and T sequence.
Verify the route and exact telemetry output grant before loading the
accepted bytes. Revalidate the complete publication and stable input.
Normal recovery uses the inner map of the original wrapper.

Reinvoke the admitted artifact without holding a database transaction.
Use the unchanged WIT world and package-owned initial state. Empty state
selects example-battery v1. Only a historical invocation can select
[example-battery v2](../../contracts/mqtt/canrover/v1/battery/example-battery-v2.catalogue.json)
using the ASCII hash16 `b5a1faa0f7f14870`. It changes the temperature
offset from −40 to −42 °C. Both versions use the same source, indices,
units and quality codes. Verify the selector, execution, artifact, raw
bytes, consumption and each sample in order. Require unchanged state,
no identity and no replies. The historical result exposes only frames
and readings. Keep the live gate restricted to empty state.

Lock the device, then recheck the original assignment. Read the highest
revision and current clock with a fresh READ COMMITTED statement. For
[clock corrections](https://github.com/dannypm/CANRover/blob/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/docs/server/05-time.md)
accept a matching boot anchor or a strictly narrower estimate. Keep
original offsets and use the original receipt and first lower bound as
the fallback. Never replace direct or anchored time. Retry if the
catalogue changed during execution. For an explicit v2 selection keep
the most recent clock. Preserve the first history flag, position, loss
samples, matched template and all previous interpretations.

Before appending an anchored revision, including a catalogue change,
resolve the exact commissioned witness with the sender's lookup. An
accepted `clock.anchor` can carry a valid correspondence while the event
itself has only monotonic time. Require one matching GNSS or NTP event
with a valid age in seconds. Reject an unsupported witness without
changing the original acceptance, revision or publication queue.

[Migration 0073](../../migrations/0073_canrover_corrections.sql) binds
each new revision to one immutable telemetry message and one
[publication cursor](0183-deliver-canrover-normaliser-messages.md) in
the same commit. A retry already at the requested interpretation
returns the current revision. Select the greatest committed revision
for each accepted batch regardless of publication progress. FMS
consumers also keep the greatest revision under the authorized key.

## Consequences

The [private lab procedure](../operations/protocol-route-commissioning.md#decoded-corrections)
revisits estimated batches between connections. The pass can stop and
restart after any batch. Storage grows with every improvement. A former
artifact that lacks the selector cannot produce v2. Retain its exact
bytes and evidence. No automatic guest replacement, semantic binding,
device support or deployment follows.

## Alternatives considered

A route switch would change live decoding for later batches. Editing the
outbox would make retries of an old message carry different content.
Selecting by broker arrival could undo an already delivered correction.
