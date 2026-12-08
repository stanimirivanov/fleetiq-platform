# Durable replay lease fencing

This model checks one pending turn in one replay session for one tenant.
Worker B reclaims the turn after worker A's lease expires. The model requires
B's completion to persist the checkpoint, exact output and receipt atomically
and rejects A's stale completion without changing durable state.
[Replay decision record](../../../docs/adr/0115-persist-fenced-stateful-protocol-replay.md).

The bounds are five actions, one concurrent action, atomic claims and
completions, and no crash injection. Two witnesses cover stale rejection
before and after B commits the same candidate output and successor state.

Run the same check as the pull-request job from the repository root.
See [prerequisites and offline setup](../../../docs/development/verification.md#fizzbee-prerequisites-and-offline-setup).

```bash
cargo xtask verify --group fizzbee
```

On failure, check the named model and checker output for the failed safety
assertion or the missing or unreachable witness.

The pilot retains the [original checker procedure](https://github.com/stanimirivanov/fleetiq-platform/blob/1d891fb26bb909629049eefda710a76bd179367a/examples/model-based-testing/durable-replay-lease-fencing/README.md#fizzbee-model)
and the [one-time PostgreSQL control](https://github.com/stanimirivanov/fleetiq-platform/blob/1d891fb26bb909629049eefda710a76bd179367a/examples/model-based-testing/durable-replay-lease-fencing/README.md#one-time-negative-control).
