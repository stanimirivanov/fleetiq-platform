# ADR 0185: Attribute CANRover observations

## Status

Proposed, 28 December 2026.

Supersedes: none. Superseded by: none.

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

For CANRover v1, represent the recorded device acquisition in UTC using
that revision's [clock resolution](0179-resolve-canrover-acquisition-times.md).
Each frame has a device time, either direct UTC or boot-relative ticks.
Use the revision's base plus the frame's own millisecond offset for
`device_recorded_at_ms`. With ticks this may be an estimate. Preserve
the original worker timestamp (including absence), ticks, clock basis,
bounds or witness and host receipt separately. Neither `device_recorded`
nor the signal quality attests to clock accuracy.

Keep the [observation identity](0002-decoded-observation-contract.md)
and reserve 2,048 output positions per revision for this profile's at
most 1,200 values. Encode the zero-based output ordinal plus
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
at migration. The HTTP shape and permissions stay unchanged. Current
state converges asynchronously and can be empty until new work completes.
Reconsideration consumes queue capacity without double-counting history.
Recovery of a prior winner can scan that target's hot history. Beyond
2,097,152 revisions the unsigned output key would overflow. Reject the
revision before publishing it.

## Alternatives considered

Changing the original event time loses the initial installation.
Minting another accepted message invents custody. Expanding every source
key would also change interpretation tokens, archive identities and
consumers. Revisit that option before admitting a larger output profile.
