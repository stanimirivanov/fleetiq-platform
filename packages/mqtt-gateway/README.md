# Synthetic MQTT gateway v1

This guest qualifies the [provisional binary payload](../../contracts/mqtt/v1/README.md)
only. It reads one 23–54 byte frame with empty state. All 16 event-key bytes
stay opaque. The guest proposes one untrusted gateway identifier and one
signed count. It has no imports, credentials, tenant context, replies or
transport access.

## Run the synthetic suite

On Linux with the pinned Rust toolchain, run from the repository root

```sh
cargo test --locked -p fleetiq-protocol-wasm --test process_output mqtt::
cargo xtask verify --group wasm-release-workers
```

The [suite](../../crates/protocol-wasm/tests/process_output/mqtt.rs) builds and
componentizes the guest, admits it through the identity-v1 child and compares
live and replay results against the contract examples and boundary cases.
Invalid frames and state produce exit 2 with no effects. A valid foreign
identifier reaches the host and fails the mapping check.

## Trust and rollout

A future adapter must independently verify the admitted release, digest,
world, policy and current route. Send one complete payload with identification
enabled. Apply [validate_live](../../crates/protocol-host/src/mqtt_gateway.rs)
before accepting any effects. Resolve the claim through the registered
issuer and verify the mapped asset and current tenant authority. The gate
does not authenticate a publisher or authorize a receipt. Use
`validate_replay` only for pinned work previously accepted through the live
gate. Replay discards replies and cannot establish the original claim.

The [generated exports](../../docs/adr/0169-isolate-synthetic-gateway-exports.md)
require dedicated review. This workspace member changes Cargo.lock and thus
the [execution fingerprint](../../docs/operations/protocol-replay.md#upgrades-and-compatibility).
Roll out matching host and worker binaries together. Drain older work with
its original image or retain that image for its sessions, including on
rollback. Never rewrite a fingerprint.

No physical device is assigned. Before [deployment #214](https://github.com/stanimirivanov/fleetiq-deploy/issues/214),
require [reviewed evidence](../../contracts/hardware/mqtt/v1/README.md) for
the exact selected target and run every matching approved derivative through
the isolated suite with exact expected claims, observations and failure
classes. Synthetic results cannot substitute for those cases. Stop for
separate review if the actual framing needs different guarantees or an ABI change.
