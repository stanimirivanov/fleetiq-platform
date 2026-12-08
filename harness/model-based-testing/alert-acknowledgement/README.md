# Exact-version alert acknowledgement

This model checks that exact-version acknowledgement receipts stay immutable
and available in history. It covers retries, competing authors, revoked grants
and tenant isolation across three observation windows for one rule revision in
each of two tenants. The windows span pending, firing and resolution.
[Alert acknowledgement decision record](../../../docs/adr/0133-acknowledge-exact-alert-versions.md).

The bounds are six actions, one concurrent action, atomic turns, no crash
injection and tenant-local receipt times. Ten witnesses check reachability.

Run the same check as the pull-request job from the repository root.
See [prerequisites and offline setup](../../../docs/development/verification.md#fizzbee-prerequisites-and-offline-setup).

```bash
cargo xtask verify --group fizzbee
```

On failure, check the named model and checker output for the failed safety
assertion or the missing or unreachable witness.

The pilot retains the [separate FizzBee runner experiments](https://github.com/stanimirivanov/fleetiq-platform/blob/d76034c9be4d8415a6055ee1bd2bf7e5e19a23dc/examples/model-based-testing/alert-acknowledgement/README.md#separate-fizzbee-rust-runner)
and the [one-time PostgreSQL defect replay](https://github.com/stanimirivanov/fleetiq-platform/blob/d76034c9be4d8415a6055ee1bd2bf7e5e19a23dc/examples/model-based-testing/alert-acknowledgement/README.md#representative-defect-replay).
