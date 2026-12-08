# Durable replay lease fencing

This model checks that the reclaimed lease commits one durable result
and stale completion attempts preserve the durable snapshot.
Follow the beginner guide for a source-order walkthrough and witness traces.
[Durable replay lease fencing walkthrough](../README.md#durable-replay-lease-fencing).

Run the same check as the pull-request job from the repository root.
See [prerequisites and offline setup](../../../docs/development/verification.md#fizzbee-prerequisites-and-offline-setup).

```bash
cargo xtask verify --group fizzbee
```

The pilot retains the [original checker procedure](https://github.com/stanimirivanov/fleetiq-platform/blob/1d891fb26bb909629049eefda710a76bd179367a/examples/model-based-testing/durable-replay-lease-fencing/README.md#fizzbee-model)
and the [one-time PostgreSQL control](https://github.com/stanimirivanov/fleetiq-platform/blob/1d891fb26bb909629049eefda710a76bd179367a/examples/model-based-testing/durable-replay-lease-fencing/README.md#one-time-negative-control).
