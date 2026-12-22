# PostgreSQL first-receipt trace pilot

## TL;DR

Replay the append traces to check contested first receipts. The separate
[MQTT traces](#mqtt-first-receipts) also check retries with new arrival times
and independent effects for identical samples with distinct producer keys.

## Append schedules

Two Quint traces describe a first append and one same-key retry. One retry matches
all immutable fields. The other changes the payload and receipt time. The replay
runs both callers through `PostgresAcceptedMessageLog::append` in a fresh migrated
test database for each trace.

| State | PostgreSQL evidence |
| --- | --- |
| `initial` | The synthetic key has no committed receipt. |
| `first_parked` | A test-only `AFTER INSERT` trigger parks the first append on the controller's advisory lock. The synthetic key remains invisible to another connection. |
| `retry_waiting` | `pg_locks` and `pg_blocking_pids` identify the retry's transaction-ID wait on the first append. The controller releases the gate only after observing that wait and checking that the key is still invisible. |
| `committed` | The first append returns the complete original message. The exact retry returns the same message as `AlreadyPresent`. The conflicting retry returns `IdentityCollision` for the same key. Both traces read one unchanged durable receipt at synthetic time 1000 ms. |

Each lock observation has a five-second deadline. A separate 20-second deadline
bounds the full replay. The trigger exists only in the isolated test database.
The model covers these two bounded schedules and outcomes.

## Replay the frozen traces

Prepare a disposable PostgreSQL 18.6 database with the
[platform verification prerequisites](../../../docs/development/verification.md#prepare-prerequisites).
From the repository root, run all three opt-in tests:

```bash
cargo nextest run --locked -p fleetiq-postgres --test accepted_message_log \
  --run-ignored ignored-only --success-output immediate
```

Run the command again in a separate process to replay the same fixtures in fresh
databases. This replay uses the checked-in ITF and runs without Quint or Connect.
The negative control first verifies the live exact-retry trace, then substitutes
`appended` for the observed `already_present` and requires the same oracle to
reject model step 3. Output contains phases, outcomes, and synthetic time.

For this pilot, both runs passed all three tests. The positive trace bodies took
157–194 ms on the first run and independent replay. Each three-test suite took
about 1.2 seconds with fresh database migrations and a warm build. The negative
control reported `model mismatch at step 3`, with `retry_result` changing from
`already_present` to `appended`.

## Reproduce the Quint traces

Use [Quint v0.35.0](https://github.com/quint-co/quint/releases/tag/v0.35.0) and `jq`.
From this directory, regenerate the traces in temporary storage and compare them
to the fixtures under `crates/postgres/tests/accepted_message_log/fixtures`.
The PostgreSQL tests own the frozen traces so the application-only build can
compile and replay them. The projection removes Quint's timestamp and
human-readable clock description from the ITF metadata.

```bash
quint typecheck first_receipt.qnt
scratch=$(mktemp -d)
fixtures=../../../crates/postgres/tests/accepted_message_log/fixtures
for retry in exact conflict; do
  case "$retry" in exact) init=initExact ;; conflict) init=initConflict ;; esac
  quint run first_receipt.qnt --backend=typescript --init="$init" \
    --max-steps=3 --max-samples=1 --seed=623 --verbosity=0 \
    --out-itf="$scratch/$retry.itf.json" || exit 1
  jq 'del(."#meta".description, ."#meta".timestamp)' "$scratch/$retry.itf.json" \
    | cmp "$fixtures/$retry.itf.json" - || exit 1
done
rm -r "$scratch"
```

## Tooling decision

Use Quint for generating these two frozen ITF traces and the native async SQLx
integration suite for replay. A disposable Rust probe used Quint Connect 0.1.2
to compare new Quint traces against the states captured from PostgreSQL. Connect
accepted both captured traces and rejected the misclassified duplicate with
`State invariant failed`. The two successful probe runs took 1.52 s and 0.31 s,
including live Quint generation and excluding the probe's Cargo build. The probe
consumed observations that the SQLx test had already collected.

To repeat the probe, capture the replay command's combined output and save the
JSON arrays from the `first receipt trace (exact)` and
`first receipt trace (conflict)` lines as `exact.json` and `conflict.json`.
Take the arrays from the live test output so the comparison uses PostgreSQL
observations.

1. In a scratch Cargo project outside this workspace, depend on
   `quint-connect = "=0.1.2"`, `serde` with `derive`, and `serde_json`.
   Use the pinned [Connect driver example][connect-driver] for the trait setup.
2. Deserialize the array into states with the five string fields `phase`,
   `retry`, `receipt`, `first_result`, and `retry_result`. Configure
   `Driver::config` with `state: &["state"]`. In `Driver::step`, advance the
   captured-state iterator once per action, including initialization, and
   return that state from `State::from_driver`.
3. With Quint 0.35.0 on `PATH`, call `runner::run_test` with the absolute path
   to `first_receipt.qnt`, seed `"623"`, `max_samples: Some(1)`, and
   `max_steps: Some(3)`. Use `initExact` for `exact.json` and `initConflict`
   for `conflict.json`. Both runs should exit successfully.
4. Repeat `initExact` with `.[-1].retry_result = "appended"` applied to the
   captured array using `jq`. This run should return `State invariant failed`.

[connect-driver]: https://docs.rs/crate/quint-connect/0.1.2/source/examples/two_phase_commit/mbt.rs

Connect provides action dispatch and state comparison through a synchronous Rust
`Driver::step`. Its released runner starts a `quint` subprocess through `PATH`
and owns the generated trace replay internally. Reusing the PostgreSQL driver
through that interface would add an async bridge alongside the lock barriers.
The two fixed schedules fit the existing SQLx test runtime and checked-in fixtures
without an additional Rust dependency or a live generator during replay. Revisit
Connect if wider scenario generation justifies that integration.
[Connect 0.1.2 API](https://docs.rs/quint-connect/0.1.2/quint_connect/) and
[Connect 0.1.2 runner](https://docs.rs/crate/quint-connect/0.1.2/source/src/runner/mod.rs).

The existing [FizzBee models](../README.md) continue to run through
`cargo xtask verify --group fizzbee`. The pilot run passed both models and all
12 reachability witnesses.

## MQTT first receipts

The separate [MQTT model](mqtt_first_receipt.qnt) uses the
[v1 examples](../../../contracts/mqtt/v1/examples.json) with the test device
`device-a`. A is the first frame. B changes the count under A's key. C
changes the key while keeping A's count. The two contested schedules park
the transaction after the origin insert, observe the retry's transaction-ID
wait and check the returned first time or refusal. The third schedule
completes A and C separately and redelivers each after completion.

The SQLx driver compares all five states per schedule. Each event requires
a fact, origin, session and replay input. Each effect requires a decoded
marker and one observation. The driver also checks the worker's original
frame and context. Negative controls substitute the retry clock, an extra
observation or success on conflict. Separate tests inject a deferred commit
failure and discard a committed response before opening a fresh pool.
These tests run without Quint and leave the opt-in append pilot unchanged.

From the repository root with the same database prerequisites, run

```bash
cargo test --locked -p fleetiq-postgres --test replay mqtt::
```

From this directory, reproduce the fixtures using Quint 0.35.0, Bash and jq.

```bash
quint typecheck mqtt_first_receipt.qnt
scratch=$(mktemp -d)
fixtures=../../../crates/postgres/tests/replay/fixtures
for scenario in Exact Conflict Distinct; do
  quint run mqtt_first_receipt.qnt --backend=typescript --init="init$scenario" \
    --max-steps=4 --max-samples=1 --seed=728 --verbosity=0 \
    --out-itf="$scratch/$scenario.itf.json" || exit 1
  jq 'del(."#meta".description, ."#meta".timestamp)' "$scratch/$scenario.itf.json" \
    | cmp "$fixtures/mqtt_${scenario,,}.itf.json" - || exit 1
done
```
