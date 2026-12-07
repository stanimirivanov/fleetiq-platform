# Exact-version alert acknowledgement pilot

## TL;DR

- Run the native Rust traces against migrated PostgreSQL to check the application
  contract. Both tenants use rule `high`, revision `1`. The assertions compare
  exact HTTP receipts and verify that acknowledgement leaves the lifecycle
  checkpoint and notification intents unchanged.
- Run the FizzBee model separately to explore bounded action orderings and
  witness reachability. Retain the existing PostgreSQL race tests for real
  transaction overlap.
- Use the native harness for application conformance. The separate FizzBee runner
  has demonstrated seeded replay with a small Rust counter. Its FleetIQ adapter
  would need lifecycle control and observable receipt comparison at each step.

## Contract and model

The pilot follows [ADR 0133](../../../docs/adr/0133-acknowledge-exact-alert-versions.md).
Both models cover three fixed windows for one rule revision in each of two
tenants. Two above-threshold windows move the rule from unobserved to pending
version 1 and then firing version 2. A below-threshold window resolves version 3.
Both operators initially have acknowledgement authority in tenant A. Only
operator B has it in tenant B. Operator A retains read access in both tenants
and manages tenant A's grants. The scopes deliberately share the same rule and
version identifiers.

The FizzBee checker uses `max_actions: 6`, one concurrent action, atomic turns
and no injected crashes. It checks that only observed open versions get
receipts, that each existing receipt remains immutable, that granted
same-author retries return that receipt, and that newer phases leave older
receipts in history. Receipt time is an allocation symbol per tenant.
The Rust model verifies the actual database-issued decimal string through
retry and read equality. FizzBee checks the following reachable states
alongside the safety assertions.

| Witness | Observation |
| --- | --- |
| `PendingReceiptVisibleOnlyInHistoryWhenFiring` | Firing has an empty current annotation and history retains the pending receipt. |
| `OriginalAuthorRetriesPendingWhileFiring` | An authorized retry of version 1 succeeds during version 2. |
| `LaterVersionHasItsOwnReceipt` | Versions 1 and 2 have independently recorded receipts. |
| `OriginalAuthorRetriesAfterResolution` | The firing receipt is still returned after resolution. |
| `OriginalAuthorDeniedAfterRevocation` | The original author receives 403 after revocation while the receipt remains. |
| `CompetingAuthorConflicts` | A different authorized actor receives 409 for a recorded version. |
| `TenantReceiptsAreIndependent` | Two actors record different receipts for the same version identity in their respective tenants. |
| `CrossTenantWithoutGrantDenied` | Operator A can act in tenant A and receives 403 for tenant B's live pending version. |
| `UnobservedConflicts` | An authorized actor receives 409 for an unobserved revision. |
| `ResolvedVersionConflicts` | An authorized first command on the resolved version receives 409. |

Use the Linux x86-64 [FizzBee checker v0.5.4](https://github.com/fizzbee-io/fizzbee/releases/tag/v0.5.4).
The official archive SHA-256 is
`8a1d0900f9ad920002151922337912e11f9e588a2f1196249fe40bf75370f782`.
The checker emits an intermediate JSON file beside its model, so execute in a
scratch directory. A missing witness can exit zero in this release. Require
the success line.

```bash
set -euo pipefail
model_dir=$(mktemp -d)
cp examples/model-based-testing/alert-acknowledgement/alert_acknowledgement.fizz "$model_dir/"
time "$FIZZ" --output-dir "$model_dir/states" "$model_dir/alert_acknowledgement.fizz" \
  2>&1 | tee "$model_dir/checker.log"
rg -q '^PASSED: Model checker completed successfully$' "$model_dir/checker.log"
```

The checker passed all ten witnesses and the safety assertions after
exploring 35,533 nodes, including 34,356 valid nodes and 5,197 unique states.
The command took 1m 29s on the pilot host.

## Native PostgreSQL conformance

Set `DATABASE_URL` to a disposable migrated PostgreSQL 18.6 database with
create-database privileges as described in [Platform verification](../../../CONTRIBUTING.md#verification).
Each trace independently applies all embedded migrations through `#[sqlx::test]`.
The fixture seeds an issued calculator work lease. The actual
`PostgresCalculatorWork::complete` publishes that scheduled evidence and
`PostgresAlertLifecycle::advance_one` evaluates it. The composed Axum
application handles commands, detail, history, queue reads and the audited
grant revocation. No wall-clock sleeps or parallel transaction ordering
assumptions drive the trace.

```bash
cargo nextest run --locked --profile ci -p fleetiq-server -p fleetiq-postgres \
  -E 'test(alert_acknowledgement::tests) | binary(alert_acknowledgement_contract) | (package(fleetiq-postgres) & binary(alert_lifecycle))'
```

The restored code passed all 28 selected tests on PostgreSQL 18.6 with
Rust 1.100.0 and Nextest 0.9.145. The final focused run took 25.39 s excluding
build, including 3.39 s and 3.58 s for the two native traces under the CI
profile. PostgreSQL applied the complete 59-migration chain. Formatting and
scoped strict Clippy also passed.

```bash
cargo fmt --all --check
cargo clippy --locked -p fleetiq-server --lib --tests -- -D warnings
```

The mandatory trace can cover each assertion in the existing
`pending_acknowledgement_does_not_carry_to_a_new_firing_version` example.
Both tests stay in place during the pilot.

| Existing assertion | Mandatory trace coverage |
| --- | --- |
| Pending version 1 acknowledges successfully | Step 2 requires HTTP 200 and verifies the author, version and recorded time. |
| Firing has an empty current annotation | Step 3 requires firing version 2, empty version 2 annotation in detail and queue, and the original version 1 receipt in history. The read at step 4 repeats this check. |
| Authorized retry of version 1 returns the original receipt | Step 5 compares the entire 200 response body with the stored observation. |
| Firing version 2 acknowledges successfully | Step 7 requires HTTP 200 and its own version 2 receipt. |
| History contains exact version 1 and 2 receipt annotations | Steps 7 and 8 require HTTP 200 and compare both full receipts under their respective transition versions. |

The trace additionally observes an authorized retry after resolution, a
competing author, a closed version and a revoked original author. The
second trace interleaves tenant A and B evidence and verifies distinct
first authors for equal keys, denial without a tenant grant, and authority
in tenant B after revocation in tenant A.

### Representative defect replay

In the disposable checkout, a temporary `#[cfg(test)]` read-projection change
in `crates/server/src/alerts/dto.rs` filled an empty firing version 2
annotation with a synthetic version 1 receipt. The filter selects the
replacement trace by its full name.

```bash
cargo nextest run --locked -p fleetiq-server --lib --profile ci \
  -E 'test(=alert_acknowledgement::tests::conformance::pending_to_firing_mandatory_trace)'
```

Nextest exited 100 at step 3. It observed
`{"actor_id":"operator-a","recorded_at_ms":"1","version":"1"}` where the
version 2 annotation had to be `null`. The test-only projection change
was then reverted. The existing PostgreSQL checkpoint and competing-author
race tests remain the concurrency coverage.

## Separate FizzBee Rust runner

Use the official Linux x86-64 [MBT server and runner v0.2.0](https://github.com/fizzbee-io/fizzbee-mbt-releases/releases/tag/v0.2.0),
build `5548168990633d9fffc4b7d836466aaff03c9591`, archive SHA-256
`14228be2ea9773178fc2cf6d6cddc4eb9728d2d6e4fd08c990210f8814169dba`.
Use the [Rust binding from the checker tag](https://github.com/fizzbee-io/fizzbee/tree/d3269888e1f5f62a0f51e27cdd7fb69d486d0efc/mbt/lib/rust)
for freshly generated code. The registry release named `0.1.1` predates the
tagged source's generated fuzz interfaces and per-process socket.
The scaffolder invokes `python`. Use a Python 3 executable with that name
on the tool's PATH.

```bash
"$FIZZ" mbt-scaffold --lang rust --gen-adapter --out-dir "$model_dir/scaffold" \
  "$model_dir/alert_acknowledgement.fizz"
```

The alert scaffold generated Rust traits, a dispatcher and adapter templates
for all four operations. Place the four files under
`alert-standalone/src/fizztests/alert_acknowledgement/`, declaring each
parent module in the usual way. The standalone Cargo manifest uses edition
2024, `async-trait` and a path to the tagged binding. The smoke compiled
with a scratch copy of the counter lockfile whose root package name was
changed to the alert scaffold's. A fresh offline resolution without that
lock rejected the cached, yanked `pin-project-lite 0.2.16`.

```bash
export FIZZBEE_MBT_BIN="$MBT/fizzbee-mbt-runner"
cargo +1.100.0 test --manifest-path alert-standalone/Cargo.toml --offline --locked --no-run
"$MBT/fizzbee-mbt-server" --states_file "$model_dir/states"
```

In the client shell with the exported runner path, run this while the
server listens on port 50051.

```bash
SEQ_SEED=42 MAX_ACTIONS=6 MAX_SEQ_RUNS=1 MAX_PARALLEL_RUNS=0 cargo +1.100.0 test \
  --manifest-path alert-standalone/Cargo.toml --offline --locked \
  test_alert_acknowledgement_model -- --nocapture
```

The generated options initially set `max_fuzz_seq_runs: Some(0)`. The runner
rejected `--max-fuzz-seq-runs=0` and exited 2. Changing the scratch option
to `None` lets the runner connect. Leave `MAX_FUZZ_SEQ_RUNS` and
`FUZZ_SEQ_SEED` unset for this release pair.

The corrected options led to a successful runner exit with the generated
stubs. Seeds 42 and 11 also reported success when the stubs returned hard
errors. The server log showed five alert action invocations returning
`STATUS_EXECUTION_FAILED` per seed, then `No matching Source Link found for
Action Link: end` when it validated the trace. Neither run made a FleetIQ
service call. Count actual service calls and outcomes before treating a
runner success as service conformance.

The [pinned upstream counter](https://github.com/fizzbee-io/fizzbee-mbt-examples/tree/71a0511a49008fc5d4f23419c43197751a6c2b4d/examples/fizzbee-mbt-quickstart)
was run with its working adapter, the generated dispatcher and the same
tagged binding. The scratch `generated-fixture` copies the counter's Rust
example and replaces its dispatcher, traits and module with the fresh
scaffold. Its manifest points to the tagged binding and the existing adapter
adds `..TestOptions::default()` for the extra option fields.

```bash
"$FIZZ" --output-dir counter-states "$counter_model"
"$FIZZ" mbt-scaffold --lang rust --gen-adapter --out-dir counter-generated "$counter_model"
"$MBT/fizzbee-mbt-server" --states_file counter-states
```

The checker passed with eight states. Start the server with the alert graph
server stopped. The commands below target standalone counter manifests and
use the same exported client path and scratch target.

```bash
MAX_ACTIONS=8 MAX_SEQ_RUNS=12 MAX_PARALLEL_RUNS=8 cargo nextest run \
  --manifest-path generated-fixture/Cargo.toml --offline --locked --no-capture \
  -E 'test(test_counter_model)'
SEQ_SEED=42 MAX_ACTIONS=8 MAX_SEQ_RUNS=12 MAX_PARALLEL_RUNS=0 cargo test \
  --manifest-path generated-fixture/Cargo.toml --offline --locked test_counter_model -- --nocapture
SEQ_SEED=42 MAX_ACTIONS=8 MAX_PARALLEL_RUNS=0 cargo test \
  --manifest-path mutated-fixture/Cargo.toml --offline --locked test_counter_model -- --nocapture
```

The Nextest run passed 12 sequential and eight parallel traces in 0.13 s.
Seed 42 passed a single sequential run. A separate counter adapter with an
off-by-one read failed twice at the same third action, returning 3 after two
increments when the model expected 2.

### Service boundary and recommendation

The generated binding dispatches async actions over a Unix socket and owns a
Tokio runtime. The standalone compilation probe imported
`fleetiq_server::{alerts::tests::setup, protected_application_router}`
and failed with E0432 and E0603. Test fixtures are compiled only in the
server's test target and the authenticated router is private.

```bash
# Point profile_dir at the platform build's debug directory.
printf '%s\n' 'use fleetiq_server::{alerts::tests::setup, protected_application_router};' \
  'fn main() {}' > "$model_dir/bridge-probe.rs"
server_lib=$(rg --files --hidden "$profile_dir/build" -g 'libfleetiq_server*.rlib' | head -n 1)
search_paths=()
while IFS= read -r -d '' dir; do
  search_paths+=("-L" "dependency=$dir")
done < <(find "$profile_dir/build" -mindepth 3 -maxdepth 3 -type d -name out -print0)
rustc +1.100.0 --edition=2024 "${search_paths[@]}" --extern "fleetiq_server=$server_lib" \
  "$model_dir/bridge-probe.rs" -o "$model_dir/bridge-probe"
```

Direct in-crate binding integration would change the locked replay
execution fingerprint. A standalone HTTP adapter can use `fleetiq_server::run`.
It would still need isolated schema and identity setup, deterministic
evidence and worker control, cleanup per replay and an exact time-to-symbol
receipt comparison. The separate runner completed zero FleetIQ service
operations in this pilot. The native tests provide the service evidence.

Keep the fixed Rust traces as the next application conformance layer. They
give named failure replay with existing PostgreSQL and Nextest infrastructure
and exercise paths beyond a single pending-to-firing example. Keep the
FizzBee model as a separate design check for bounded ordering coverage.
Adding a third maintained implementation in an external binding should depend
on successful, measured service replay and coverage of all four actions.
Keep overlapping PostgreSQL tests because the bounded model treats each turn
as atomic.
