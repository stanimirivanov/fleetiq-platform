# Durable replay lease fencing

This model checks one pending turn in one replay session for one tenant.
Worker A claims the turn, its lease explicitly expires and worker B reclaims
at the next generation. A stale completion must be rejected and leave the
checkpoint, result marker, ordered observations and receipt unchanged. B's
completion must advance the checkpoint and persist the exact output and receipt
together. [Replay decision record](../../../docs/adr/0115-persist-fenced-stateful-protocol-replay.md).

The checker explores up to five actions with one concurrent action and crash
injection disabled. Claims and completions are atomic. Two witnesses cover
stale rejection before and after B commits the same candidate observations and
successor state that A submits.

Run the shared pull-request check from the repository root on Linux x86-64 with
Node.js 24 and `tar`.

```bash
node scripts/check-fizzbee.mjs
```

The command downloads and verifies FizzBee v0.5.4 and checks both models.
Set `FIZZBEE_ARCHIVE` to use a local copy of the same archive with checksum
verification. Check the named model and checker output on failure. A safety
failure shows the assertion or trace. A missing declaration or unreachable
witness names the affected assertion. A zero checker exit alone can accompany
an unreachable witness.

The pilot retains the [original checker procedure](https://github.com/stanimirivanov/fleetiq-platform/blob/1d891fb26bb909629049eefda710a76bd179367a/examples/model-based-testing/durable-replay-lease-fencing/README.md#fizzbee-model)
and the [one-time PostgreSQL control](https://github.com/stanimirivanov/fleetiq-platform/blob/1d891fb26bb909629049eefda710a76bd179367a/examples/model-based-testing/durable-replay-lease-fencing/README.md#one-time-negative-control).
