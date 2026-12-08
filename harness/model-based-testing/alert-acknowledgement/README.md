# Exact-version alert acknowledgement

This model checks that acknowledgement receipts belong to exact alert
versions and stay immutable across retries and phase changes.
Follow the beginner guide for a source-order walkthrough and witness traces.
[Alert acknowledgement walkthrough](../README.md#exact-version-alert-acknowledgement).

Run the same check as the pull-request job from the repository root.
See [prerequisites and offline setup](../../../docs/development/verification.md#fizzbee-prerequisites-and-offline-setup).

```bash
cargo xtask verify --group fizzbee
```

The pilot retains the [separate FizzBee runner experiments](https://github.com/stanimirivanov/fleetiq-platform/blob/d76034c9be4d8415a6055ee1bd2bf7e5e19a23dc/examples/model-based-testing/alert-acknowledgement/README.md#separate-fizzbee-rust-runner)
and the [one-time PostgreSQL defect replay](https://github.com/stanimirivanov/fleetiq-platform/blob/d76034c9be4d8415a6055ee1bd2bf7e5e19a23dc/examples/model-based-testing/alert-acknowledgement/README.md#representative-defect-replay).
