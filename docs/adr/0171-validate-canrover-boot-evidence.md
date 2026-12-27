# ADR 0171: Validate CANRover boot evidence

## Status

Proposed, 27 December 2026.

Supersedes: none. Superseded by: none.

## Context

The [pinned FMS profile](../../contracts/mqtt/canrover/v1/README.md)
requires stable receipt bytes for an event with no measurements. WIT 0.1.0
has neither an event variant nor a lossless observation model for all FMS
values. The device topic already supplies the registered identity.

## Decision

Admit a separate, import-free [guest](../../crates/canrover/src/component.rs)
in the existing identity world. Reject identification. Validate the complete
boot publication in isolation and return a stateless success with no outputs
or replies. The [native gate](../../crates/canrover/src/host.rs) verifies
the selected artifact, exact topic, execution and entire proposal. It reruns
the same bounded wire checks against the original input, derives ring E and
constructs the comparison bytes itself. A defect in the shared checks can
affect both builds. Test the result against independent golden vectors.

Subject to dedicated review, apply the [generated ABI rule](../architecture/dependency-rules.md#generated-guest-abi-boundary)
to exactly [one additional bindings file](../../crates/canrover/src/component/bindings.rs).
Use only the pinned generator and export invocations. The workspace still
denies handwritten unsafe code. Require the exact private module attribute
and retain the architecture sensor's checks on all existing guests.

## Consequences

The [verification procedure](../../contracts/mqtt/canrover/v1/VERIFY.md#isolated-boot-event)
documents the source evidence, bounds and gap before catalogue work.
No route, time conversion, database write, acknowledgement or listener
is activated. The new workspace member changes the replay fingerprint.
Drain with the original workers or retain matching images on upgrade and
rollback. Do not rewrite existing work.

## Alternatives considered

A fabricated observation would give a boot event a measurement and quality
it never had. Encoding opaque data as a claim, reply or session state would
repurpose a privileged channel and interfere with replay. A new WIT world
would require separate compatibility review. Extending the provisional
gateway would couple independent protocols.
