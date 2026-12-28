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
each ring even when the host clock repeats.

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
from the committed message. Use the acquisition clock recorded for
telemetry and alarms. Identify an alarm's anchor by its original boot
and E sequence, including changes proposed in a later batch. Refuse an
ambiguous legacy anchor. For server data events, estimate the interval
from input reception to the assigned logical event time. Set publication
time on each send. Keep device receipts, subscriber settlement and
application work independent of broker progress.

## Consequences

Consumers must apply the stable FMS keys and revision rules even after
broker success. The private sender omits only its exact normaliser
exchange and repeatable subscription from automatic protocol replay.
Receipts still require reconciliation. On output assignments reconnect
before the MQTT library can reuse a publication identifier, including
one used for a receipt. A broker receive maximum of one therefore costs
one connection per publication. Keep the [broker fence and retry limits](../operations/protocol-route-commissioning.md#normaliser-delivery).
A missing grant or incompatible head blocks that device's later work.

## Alternatives considered

Marking progress before publishing could permanently lose output.
Replaying the transport checkpoint alone would bypass renewed authority.
Writing directly into application tables would create a second path for
effects and expose internal evidence.
