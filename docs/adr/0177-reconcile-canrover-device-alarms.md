# ADR 0177: Reconcile CANRover device alarms

## Status

Proposed, 27 December 2026.

Supersedes: none. Superseded by: none.

## Context

The [pinned FMS specification](https://github.com/dannypm/CANRover/blob/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/docs/protocol/04-protocol-spec.md)
§§4.3.2, 4.3.5–6 and 4.5.3 give an alarm two identities. A queued
transition has its own E sequence. The condition has the activation's
sequence (`aid`) within the creating boot. A status can reach FleetIQ
before either transition. A Will carries no list.

## Decision

Use the [application handoff](0176-consume-canrover-application-work.md)
for device alarms. Require the device topic or a verified normal recovery,
device authority, device slot, timing and an effect-free isolated turn.
Enforce registry severity for the four pinned alarm keys and require a
bus for every `can.*` key. Preserve compatible additions generically,
including a missing bus. The activation has
`sq = aid`. The clear has a later sequence. Compare the entire stable
record against the original E winner, including across event and alarm
topics. Keep the existing custody and lease transactions.

[Migration 0068](../../migrations/0068_canrover_device_alarms.sql)
records whether the host verified a device alarm, including on recovery.
A result must agree with this input kind. PostgreSQL rejects reserved
non-alarm keys and activation IDs beyond the input E sequence. Project
immutable results as device alarm history. Within the tenant,
registered device and commissioned org and DID, pair by boot and aid.
Require matching key and bus so a contradictory clear cannot dismiss a
different condition. Device input never creates an equipment alarm.

Append the active set with unique activation IDs and the exclusive E
boundary in the same row as the [ordered status](0175-reconcile-canrover-state.md).
Within one uptime second prefer comparable publication times. Advancing
E can distinguish otherwise unordered updates. A Will, metadata or loss of
contact supplies no replacement. Use the highest E boundary of the
newest applicable reporting boot, breaking ties by serialized status
order. A later boot can reset E. Read that set together with completed
transitions at or beyond the boundary in a single database snapshot.
The last matching E transition wins, regardless of worker order,
arrival time, UTC correction or the backlog flag. Until a new boot
reports its set, keep unrefuted evidence from earlier boots separate.
Never generate a historical transition from a status omission.

## Consequences

The application can remain offline through receipt and resynchronization.
Current evidence reflects the last authoritative report and completed
work. Monitor outstanding leases. History, reports and view evaluation
cost grow with use. Use the [isolated rollout](../operations/protocol-route-commissioning.md#device-alarm-reconciliation)
with a fresh assignment. Legacy snapshots have no projected E boundary.
No equipment alarm processing, public read endpoint or field support follows.

## Alternatives considered

Maintaining a mutable active flag in consumer completion order would let
a late activation reopen a clear. Replaying all raw device bytes would
give the application unnecessary access to private publications.
