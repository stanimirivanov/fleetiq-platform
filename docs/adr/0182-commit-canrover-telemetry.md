# ADR 0182: Commit CANRover telemetry

## Status

Proposed, 27 December 2026.

Supersedes: none. Superseded by: none.

## Context

The [pinned telemetry contract](../../contracts/mqtt/canrover/v1/README.md#proposed-fleetiq-processing-boundary)
permits two copies with different publication times, topics and delivery
flags. The first can arrive without receipt eligibility. The application
handoff for a diagnostic cannot prove a complete telemetry revision, alarm
continuity or a durable obligation to publish every resulting message.

## Decision

Opt in to the combined application and battery guest on a fresh synthetic
assignment. Require [isolated validation](0180-verify-canrover-battery-samples.md)
on every acceptance attempt. Normal recovery uses the verified inner map.
Keep the entire wrapper as the winning publication. The approved pin
supplies no history flag on recovery. Acquisition UTC does not prove a
valid clock at publication. Validate publication time when supplied.
Only a demonstrably broken stable envelope (such as no parts and no
position) can earn permanent application quarantine. Unsupported catalogue
forms and limit failures still stop for review. On a mismatched retained
channel verify and discard sample proposals before storing the damage
and alert. Never use such a publication as a snapshot.

Use [the existing arbiter](0173-preserve-canrover-quarantine.md) for all
T positions. Compare all stable bytes under the registered device and tenant,
even when only an unknown frame changed. Preserve the first topic, QoS,
history, arrival, route and execution. Keep the existing separate alert
for each divergent arrival. The [migration](../../migrations/0071_canrover_telemetry.sql)
requires application work for events, device alarms and diagnostics.
A battery batch requires the normalisation instead. Only the combined
assignment also evaluates diagnostic positions on the equipment timeline.

At READ COMMITTED, claim the original outcome and then take the existing
device lock before reading prior decisions, clocks and metadata. Under this
lock, identity allocation orders successful turns per device. Gaps after
rollback are harmless. A prior known boot bounds estimates through its last frame, even when
a later anchor establishes the clock. An estimate alone supplies no
known acquisition. Restore the [equipment timeline](0181-derive-canrover-equipment-alarms.md)
from first publications in that order. Recheck the saved worker proposals
with their original resolution and matched template. Require the
commissioned channel, authority, route revision, execution fingerprint
and exact component digest to match before restoring each turn. Discard historical
effects. Keep the selected [clock](0179-resolve-canrover-acquisition-times.md),
evidence, open alarms and first revision together, including exact source
values, nulls, units, frame offsets and position bytes. Stop on missing
evidence, an incompatible worker or exhausted bounds.

Append pending logical messages in the same transaction. Use tenant,
original message ID and zero-based ordinal for identity. Sort by turn
then ordinal within the device. First comes revision 1 with any sparse
losses, then alarm transitions, then unknown-ID groups. Allocate distinct
event milliseconds starting at the later of host receipt and the previous
event plus one millisecond. Never use these as acquisition times.
[Platform #767](https://github.com/stanimirivanov/fleetiq-platform/issues/767)
owns publication, wire projection and broker progress.

Require a fresh winner read, [locked authority](0170-fence-canrover-route-authority.md)
and successful outer commit before returning any result. Only the live
connection can reauthorize and attempt an eligible QoS 1 receipt followed
by subscriber settlement. QoS 0 has neither right. An uncertain commit
requires confirmation on a freshly authorized delivery.

## Consequences

The [opt-in route](../operations/protocol-route-commissioning.md#telemetry-custody)
has bounded synthetic history. Rebuilding the timeline grows more
expensive with each winner. Preserve all immutable inputs until a compatible
checkpoint strategy is separately qualified. No new WIT effects, outbox
sender, correction, asset attribution, deployment or device support follows.

## Alternatives considered

Separate commits can lose an alarm after confirming a device record.
Caching open alarms alone loses delayed corrections, known identifiers
and visibility history. Reusing the application queue would expose raw
telemetry to the independent consumer.
