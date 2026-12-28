# ADR 0186: Inspect CANRover recovery

## Status

Proposed, 28 December 2026.

Supersedes: none. Superseded by: none.

## Context

A device can retry an [accepted record](0172-commit-canrover-boot-events.md)
after losing the receipt. An interrupted or conflicting arrival can leave
[quarantine evidence](0173-preserve-canrover-quarantine.md) under the same
route. The broker, device queue, and downstream workers can each stall
independently. The existing diagnostic response schemas are closed.

## Decision

Publish an additive [device resource](../../contracts/http/openapi/paths/ingestion/canrover-diagnostics.yaml)
under the existing [protocol management authority](0117-publish-bounded-ingestion-evidence.md).
Authenticate the current actor and authorize the requested tenant before
lookup. Check the exact communication device in one read-only repeatable
database snapshot of its evidence. Keep operational work, application inputs, and
telemetry reads under their own permissions.

Expose ring, creating boot, and sequence within the single synthetic
assignment. Keep private route identifiers, digests, raw data, and failure
details out of the response. Bound each evidence stream before joining
progress. Count missing events within the raw sample without inferring
custody or hiding truncation. Read the oldest unfinished [publication](0183-deliver-canrover-normaliser-messages.md)
independently so a backlog cannot hide behind newer receipts. Correlate a
loss with its check by the device's ring and reserved event clock. Equal
arrival timestamps can accompany distinct loss decisions.

Measure elapsed time from subscriber input to the broker's successful
acknowledgement of an eligible receipt. Attempt the advisory write only
after subscriber settlement. Yield to live work and discard cancelled
observations. Recheck the assignment and adapter generation under lock
with a short statement timeout. Neither timing nor its absence grants
authority or proves delivery to the device.

## Consequences

[Migration 0076](../../migrations/0076_canrover_diagnostics.sql) adds indexed
reads, an immutable timing log, and nullable enqueue times. The reader
needs selected columns. The subscriber needs insert access. Timing storage
grows with observed successes. No backfill can recover earlier measurements.
Follow the [operator procedure](../operations/ingestion-diagnostics.md#inspect-canrover-recovery)
for sampling limits, recovery, and rollback. Existing diagnostic consumers
can retain their pinned contracts.

## Alternatives considered

Counting the time since acceptance would confuse age with receipt latency.
Waiting for evidence storage before settlement could delay or repeat a
successful exchange. Scanning every open drop or replaying private status
payloads at read time would defeat the bounded read and privilege model.
