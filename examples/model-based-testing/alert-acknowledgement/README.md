# Exact-version alert acknowledgement

This model checks exact-version acknowledgement across three observation windows
for one rule revision in each of two tenants. The rule and version identifiers
are shared across tenants. The windows advance the alert through pending,
firing and resolution. Acknowledgement receipts must identify an observed
open version, stay immutable and remain available in history. The model also
checks retries, competing authors, revoked grants and tenant isolation.
[Alert acknowledgement decision record](../../../docs/adr/0133-acknowledge-exact-alert-versions.md).

The checker explores up to six actions with one concurrent action. Turns are
atomic, crash injection is disabled, and receipt times are tenant-local symbols.
The model has ten reachability witnesses.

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

The pilot retains the [separate FizzBee runner experiments](https://github.com/stanimirivanov/fleetiq-platform/blob/d76034c9be4d8415a6055ee1bd2bf7e5e19a23dc/examples/model-based-testing/alert-acknowledgement/README.md#separate-fizzbee-rust-runner)
and the [one-time PostgreSQL defect replay](https://github.com/stanimirivanov/fleetiq-platform/blob/d76034c9be4d8415a6055ee1bd2bf7e5e19a23dc/examples/model-based-testing/alert-acknowledgement/README.md#representative-defect-replay).
