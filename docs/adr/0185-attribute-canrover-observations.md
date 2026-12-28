# ADR 0185: Attribute CANRover observations

## Status

Proposed, 28 December 2026.

Supersedes: ADR 0002 (CANRover output positions and boot clock evidence only),
ADR 0034 (CANRover result key only), ADR 0006 (additional explicit time
bases only). Superseded by: none.

## Context

The [battery decoder](0180-verify-canrover-battery-samples.md) can report
several frames from a slot in one message. A replacement can fall between
frames. [Better clock evidence](0184-correct-canrover-decoded-revisions.md)
can move an acquisition to an earlier installation, even after the first
interpretation reaches Inspect. Ordering by event time alone would keep
the superseded estimate when it lies later than the anchored acquisition.

## Decision

[Commit one result](../../migrations/0074_canrover_observations.sql) per
verified battery revision in the normaliser transaction. Reuse the tenant,
communication device, message, receipt and exact package from acceptance.
Pair each non-null sample with its verified worker output in emission order.
Require matching slot, signal, frame offset, value, unit, quality and count.
Keep nulls and loss reports in the original evidence. An empty result
produces no observations. A failed handoff rolls back the turn.

Keep [device UTC and host receipt](0002-decoded-observation-contract.md)
intact. For direct UTC verify the device timestamp equals the frame
acquisition and use `device_recorded`. For boot-relative ticks keep
`device_recorded_at_ms` null. Store the revision's [resolved base](0179-resolve-canrover-acquisition-times.md)
plus the individual frame offset as a separate acquisition. Pin its
basis as `estimated` for a bounded estimate or `anchored` for a matching
boot witness. [Event time selection](0006-asset-property-change-contract.md)
requires that exact conversion for either new basis. Neither signal
quality nor host receipt provides a clock witness.

Check the immutable result marker on every history insert. For CANRover
require the original basis and the same frame acquisition for event and
binding effective time, including on a separate replay. Ordinary inputs
retain their explicit time choices and the independent lower-level
append contract in [ADR 0166](0166-align-event-time-on-semantic-history-append.md).

Extend the [result key](0034-store-decoded-message-results-as-atomic-facts.md)
with the decode revision. Only verified CANRover batteries can have
multiple revisions of one accepted input. Preserve the existing observation
key by reserving 2,048 positions per revision for this profile's at most
1,200 values. Encode the zero-based output ordinal plus
`(decoded_revision - 1) * 2048`. Only the original result contributes
to generic retry and receipt diagnostics. Corrections must reference
the exact same-tenant message and committed correction. They require
no new receipt, alarm or delivery authority.

Use the [semantic worker](../operations/semantic-worker.md) to resolve
tenant, device, endpoint and signal at acquisition with the knowledge
available at enqueue. Pin the selected binding revision. Keep unresolved
or incompatible inputs with their reason. Preserve every successful
interpretation in the existing protected history.

[Project only the newest committed decode](../../migrations/0075_canrover_current.sql)
of each message and package. Reconsider any current pointer from the
superseded revision even if the new reading cannot bind. Search processed
hot history for a replacement on that property. Fence concurrent rebuilds
on the tenant head. A late worker can append older evidence to history
but cannot promote it. Preserve ordering between independent observations
and the existing policy for metadata corrections.

## Consequences

The [rollout](../operations/protocol-route-commissioning.md#inspect-canrover-observations)
backfills retained pilot revisions. Each gets its first knowledge cutoff
at migration. The [HTTP migration](../../contracts/http/README.md#property-history-baseline)
follows [ADR 0048](0048-establish-versioned-http-api-boundary.md).
Baseline.41 adds two values to the closed time basis vocabulary only
for boot-relative CANRover readings. Update strict readers before
enabling those readings or backfilling the pilot. Preserve existing
basis names, opaque tokens and per-action authorization.

Version the unpublished `fleetiq-semantics` crate at 0.3.0 for new enum
variants. Rebuild consumers together. Upgrade archive readers before
publishing segments with the new basis names. Keep the v1 column layout.
The event and basis identify the conversion. Old segments retain their
original encoding and interpretation.

Current state converges asynchronously and can be empty until new work completes.
Reconsideration consumes queue capacity without double-counting history.
Recovery of a prior winner can scan that target's hot history. Beyond
2,097,152 revisions the unsigned output key would overflow. Reject the
revision before publishing it.

## Alternatives considered

Changing the original event time loses the initial installation.
Minting another accepted message invents custody. Expanding every source
key would also change interpretation tokens, archive identities and
consumers. Revisit that option before admitting a larger output profile.
