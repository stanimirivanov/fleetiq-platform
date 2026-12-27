# ADR 0179: Resolve CANRover acquisition times

## Status

Proposed, 27 December 2026.

Supersedes: none. Superseded by: none.

## Context

The [pinned FMS contract](https://github.com/dannypm/CANRover/blob/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/docs/protocol/04-protocol-spec.md)
§§4.7 and 4.9.4 distinguish acquisition, publication and host receipt.
An offline [application](0176-consume-canrover-application-work.md)
can process a boot long after the normaliser needs its clock. A later
anchor can also clarify an event the application has already processed.

## Decision

[Migration 0070](../../migrations/0070_canrover_acquisition_times.sql)
stores the first source value, clock, age, publication time and any
device anchor pair with the accepted record. Require the existing isolated
turn and verify the host projection against the original stable bytes,
including for normal recovery. Recovery has no publication time. Keep
the first publication and host receipt immutable across retries. Rebuild
all Rust hosts with the new `BootPublication` timing field and verifier
argument. Verify any projected clock against the winner's own bytes,
including through the boot-only staging helpers.
A slot event or event without correspondence supplies no device anchor.

Resolve at read time under one snapshot. Match tenant, communication
device, org, DID and creating boot across rings. A device anchor describes
UTC at monotonic zero as `d.t - d.m`. Reissues with the same origin
agree. Identify the lowest E sequence as witness. When origins disagree,
keep the conflict visible and withhold conversion. Always preserve
direct UTC. For monotonic events, alarms and diagnostics, add the source
milliseconds to the origin using signed bigint. Missing or out-of-range
results stay unknown. Follow acquisition time then boot and sequence,
with ring as a final tie-breaker. Order unknown times by boot, sequence
and ring. Keep alarm lifecycle and sequence decisions independent.

For an already validated telemetry batch, resolve the base and every
unsigned frame offset together. Preserve offsets and source order.
Use the proposed estimate only for an unanchored monotonic batch. Set
`lo` to the last known time of the nearest earlier known boot or the
provisioning instant. Use the earlier of receipt and the first known
time of the nearest later known boot for `hi`. A known boot origin
counts as its start, as in the pinned
[estimated example](https://github.com/dannypm/CANRover/blob/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/docs/protocol/examples/tlm-battery-decoded-estimated.json).
Cap `lo + m0` at `hi - max(dt)` so the final frame also fits. Preserve
monotonic order by original `m0 + dt` within an estimated boot, even
when clipping gives equal base times. Reject impossible windows,
contradictory anchors and any conversion outside the pinned UTC range.
No publication, acceptance, catalogue, equipment alarm or revision
write follows from evaluating a batch.

Use the proposed strict five-minute skew comparison only with independent
evidence of a good connection at publication. Broker delivery, progress
and subscriber health cannot establish this. Undetermined skew stays
unknown. A warning never changes source evidence or conversion.

## Consequences

The [rollout](../operations/protocol-route-commissioning.md#boot-clock-evidence)
requires a fresh synthetic assignment. Archived rows can still confirm
their original outcomes but lack this projection. Current reads can
change as evidence arrives. Preserve selected evidence and bounds with
each future decoded revision. Neighbor inspection can grow with the
assignment history. Keep it private and time bounded.

## Alternatives considered

Mutating completed work would lose the basis of earlier decisions.
Using a previous boot's offset, retry time or broker arrival as precise
time could attribute a frame to the wrong installation. Selecting the
last arriving anchor would make conflicting evidence order dependent.
