# ADR 0183: Deliver CANRover normaliser messages

## Status

Proposed, 28 December 2026.

Supersedes: none. Superseded by: none.

## Context

The [telemetry outbox](0182-commit-canrover-telemetry.md) and
[confirmed losses](0178-reconcile-canrover-sequences.md) commit with the
original input. A device receipt can already have released it when the
broker or subscriber fails. MQTT and PostgreSQL cannot commit together.
A broker PUBACK can precede a crash that leaves no delivery progress.

## Decision

Use [one cursor per nonempty turn or confirmed loss](../../migrations/0072_canrover_publication.sql).
Allocate order under the existing device transaction lock. Earlier losses
and turns have no shared order. Backfill the loss stream in evidence and
ring order followed by turns in their original order. Keep the sources
immutable. Reserve a stable event millisecond per loss, increasing on
each ring even when the host clock repeats. The lower estimate is the
original reception time if within v1 UTC bounds. Otherwise use the
PostgreSQL statement time at reservation, including during backfill.
Persist both bounds. Exhaustion stops the transaction.

On a commissioned output assignment, resume the oldest unfinished
ordinal for that tenant and device after the exact SUBACK. Recheck the
subscribed generation, route, identifiers and original execution context.
Require the exact output grant. Release database locks before network
I/O. Send one non-retained QoS 1 publication. Only a matching successful
broker PUBACK permits the original owner to advance one ordinal under
fresh [locked authority](0170-fence-canrover-route-authority.md). Discard
stale confirmations. A failed or uncertain attempt starts again from
the committed cursor under fresh authority.

Project the [FMS wire fields](../../contracts/mqtt/canrover/v1/VERIFY.md#normaliser-delivery)
from the committed message. Try sparse samples first. If they exceed
16,384 bytes, group complete periodic frames with identical fields and
offsets within each frame into dense rows. Keep exceptions, on-change
and loss samples sparse. Require one bounded revision before granting
custody, reserving room for the largest possible anchor quality when
needed. Use the acquisition clock recorded for telemetry and alarms.
Identify an alarm's anchor by its original boot and E sequence,
including changes proposed in a later batch. Refuse an ambiguous
legacy anchor.

Estimate unknown-ID events from reception to the assigned logical
event time. If reception regressed before 2020 but the device already
had a valid reserved clock, use the new reserved event time for both
bounds. Set publication time on each send and check the inclusive UTC
window for publication, acquisition, event and estimated times. Keep
device receipts, subscriber settlement and application work independent
of broker progress.

## Consequences

Consumers must apply the stable FMS keys and revision rules even after
broker success. The private sender omits only its exact normaliser
exchange and repeatable subscription from automatic protocol replay.
Receipts still require reconciliation. The [transport](../../crates/mqtt/src/canrover/connection.rs)
enforces one outstanding publication across receipts and output. The
pinned library also uses the broker receive maximum for packet identifier
allocation. After real CONNACK and checkpoint reconciliation, use an idle
manual-acknowledgement tracker with 1,024 identifiers if the broker grants
a smaller window. Keep all other negotiated settings. Reconnect before
reuse. A first status after reconnect still cannot confirm a gap. Let
queued device input proceed while a missing reader delays delivery.
Keep the [broker fence and retry limits](../operations/protocol-route-commissioning.md#normaliser-delivery).
A missing grant or incompatible head blocks that device's later work.

## Alternatives considered

Reconnecting for every receipt could make every heartbeat the first
on its connection, preventing sequence reconciliation.
Marking progress before publishing could permanently lose output.
Replaying the transport checkpoint alone would bypass renewed authority.
Writing directly into application tables would create a second path for
effects and expose internal evidence.
