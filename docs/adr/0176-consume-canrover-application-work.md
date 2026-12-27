# ADR 0176: Consume CANRover application work

## Status

Proposed, 27 December 2026.

Supersedes: none. Superseded by: none.

## Context

The [pinned profile](../../contracts/mqtt/canrover/v1/README.md#proposed-fleetiq-processing-boundary)
allows the sender to release its last copy on a receipt. The application
can be offline then. The [boot ledger](0172-commit-canrover-boot-events.md)
requires one immutable pending handoff even when confirming a later retry.
Ring sequences can arrive out of order. An event and a diagnostic can have
the same boot and sequence.

## Decision

Keep the original boot-only assignment available. Commission a separate
`application-records` build of the import-free identity guest for the
expanded pilot. Use the same host checks on the exact publication and
the verified inner bytes of [normal recovery](0174-settle-canrover-recovery.md).
Allow generic device events on E and diagnostics on T. Retain the original
source slot and event key, even for an unknown minor addition. Treat
device-reported quarantine and drop counts as separate cumulative facts.
Keep missing counts absent. Reserve `data.*` for the normaliser. Validate
the ring, range, count and stuck subset before accepting a final drop report
because acceptance closes that range at the device. Leave key-specific business processing and
clock corrections to their owning capabilities.

[Migration 0066](../../migrations/0066_canrover_application_records.sql)
extends the existing record and quarantine transactions. Keep the stored
first payload, publication fields and acquisition evidence. Require the
same committed handoff for a live retry even after application completion.
No application worker or second subscription participates in confirmation.

[Migration 0067](../../migrations/0067_canrover_application_progress.sql)
adds a platform-owned input view and per-record progress for one logical
FleetIQ consumer. Initialize progress with each handoff and backfill existing
boots. Bind claims to a trusted tenant, original message and increasing
generation. Serialize against tenant suspension on claim and completion.
Use the database clock and a thirty-second lease. Skip locked work. Order
claims by eligibility only. Do not infer event order or contiguous receipt
from completion order.

Apply the trusted host decoder to the lease's private input. Only this
decoder projects the stable bytes. Write the local application projection and retire the exact lease in one
transaction. Recheck expiry after the effect. Reciprocal references require
both result and completion for the same tenant, record and generation.
Retain the stable input by reference, including unknown details and original
clock evidence. Consumption has no live effect authority.

## Consequences

The [operating procedure](../operations/protocol-route-commissioning.md#application-catch-up)
requires a migration window and a separately admitted artifact. An abandoned
claim delays that record until expiry. An uncertain commit can be reconciled
by polling again. Durable results, progress and input continue to consume
storage. This protects local database effects only. A second consumer or
an external receiver would need a separate delivery contract.

## Alternatives considered

A second MQTT subscription could miss a record the device has released.
A high-water mark could skip a late commit or an independent ring. Deleting
completed handoffs would break first-outcome checks on journal replay.
