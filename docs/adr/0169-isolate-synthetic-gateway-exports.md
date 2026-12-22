# ADR 0169: Isolate synthetic gateway exports

## Status

Proposed, 22 December 2026.

Supersedes: none. Superseded by: none.

## Context

The [software gateway profile](../../contracts/mqtt/v1/README.md) needs its
own independently admitted component. The pinned WIT generator emits unsafe
canonical ABI operations for allocation, ownership transfer and export.
Workspace policy denies handwritten unsafe code.

## Decision

Subject to dedicated owner review, extend the [generated ABI boundary](../architecture/dependency-rules.md#generated-guest-abi-boundary)
to exactly [one bindings module](../../packages/mqtt-gateway/src/component/bindings.rs)
in the separate gateway guest. Permit only the existing generator and export
invocations for the 0.1.0 identity world. Keep the lint allowance private to
that out-of-line module. The architecture sensor checks the module, invocation
text and exact allowance. Handwritten parsing, WIT adaptation and host logic
remain outside that exception.

Require import-free admission and isolated execution. The [trusted gate](../../crates/protocol-host/src/mqtt_gateway.rs)
checks the original frame independently before exposing any evidence. No
transport, tenant authority or credentials cross the guest interface.

## Consequences

The [synthetic suite](../../crates/protocol-wasm/tests/process_output/mqtt.rs)
runs with the existing live and replay children. The new member changes the
locked execution fingerprint. Follow [upgrade and recovery rules](../operations/protocol-replay.md#upgrades-and-compatibility)
in either direction. No migration, automatic route or hardware approval follows.

## Alternatives considered

Extending a released device guest would couple independent wire formats.
Relaxing the workspace lint would allow unrelated handwritten code to escape
review. A new WIT world would require a separate compatibility decision.
