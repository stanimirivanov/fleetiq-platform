# ADR 0168: Preserve MQTT first receipt

## Status

Proposed, 22 December 2026.

Supersedes: none. Superseded by: none.

## Context

A network retry has a new arrival time and may reach a different runtime.
Both time and execution context matter to immutable work. A deterministic
message ID alone cannot distinguish an exact retry from conflicting input.

## Decision

Use the [v1 event identity](../../contracts/mqtt/v1/README.md) across MQTT
channels for each tenant and communication asset. Commit immutable origin,
accepted frame and replay input together. Preserve
[all accepted-message arbiters](0045-handle-all-accepted-message-unique-arbiters.md).
Resolve concurrent winners under a fresh snapshot. Only after present-day
authorization and exact source comparison may a retry recover the winning
time and pinned context. Fail closed on divergence or missing evidence.

Use one stateless replay session per event. Keep live confirmation private
to the operation comparing the complete durable work. Historical workers
fence completion independently and never emit [live receipts](0167-authorize-mqtt-delivery-and-receipts.md).

## Consequences

This requires a future tenant-scoped migration and compatible replay workers.
One session per event increases storage and permits out-of-order completion.
Measure recovery and retention costs before expanding the pilot. Existing
append callers, TCP sequencing and guest worlds keep their contracts.

## Alternatives considered

A body digest merges distinct identical samples. Including route or clock in
the key hides conflicts. Separate frame and queue commits strand accepted
input on failure. A stateful stream would require a durable producer epoch,
ordered predecessors, bounded gap recovery and separate review.
