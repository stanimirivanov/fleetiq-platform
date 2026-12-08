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
The Rust model reads the stored timestamp by tenant, rule, revision and
version. It checks the first HTTP receipt against that timestamp, then requires
exact equality on retries and read projections. FizzBee checks the following reachable states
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

With the standalone test removed, all 27 selected tests passed on PostgreSQL
18.6 with Rust 1.100.0 and Nextest 0.9.145. The run took 22.57 s excluding
build. It included the pending-to-firing and tenant isolation traces and both
PostgreSQL race tests, covering competing authors and acknowledgement versus
resolution at the checkpoint. PostgreSQL applied the complete 59-migration
chain. Formatting and scoped strict Clippy also passed.

```bash
cargo fmt --all --check
cargo clippy --locked -p fleetiq-server --lib --tests -- -D warnings
```

The `pending_receipt_stays_in_history_as_firing_gets_its_own_receipt` trace
covers every assertion from the removed standalone test
`pending_acknowledgement_does_not_carry_to_a_new_firing_version`.
The acceptance gate runs the trace as part of its unfiltered test suite.

```bash
cargo nextest run --workspace --all-features --locked --profile ci
```

| Existing assertion | Mandatory trace coverage |
| --- | --- |
| Pending version 1 acknowledges successfully | Step 2 requires HTTP 200 and checks the full receipt against the expected author, version and timestamp recorded in PostgreSQL. |
| Firing has a null current acknowledgement | Step 3 requires HTTP 200 and firing version 2 in detail, with a null acknowledgement on the latest transition in detail, queue and history. History retains the original version 1 receipt. Step 4 repeats these reads. |
| Authorized retry of version 1 returns the original status and receipt | Step 5 requires HTTP 200, matching the first response's status, and compares the entire response body with the receipt verified at step 2. |
| Firing version 2 acknowledges successfully | Step 7 requires HTTP 200 and its own version 2 receipt. |
| History returns HTTP 200 with versions 1 and 2 acknowledged on their respective transitions in order | Steps 7 and 8 require HTTP 200 from the history endpoint and compare transitions in order, checking each transition's version and full receipt. |

The trace additionally observes an authorized retry after resolution, a
competing author, a closed version and a revoked original author. The
`equal_rule_keys_are_isolated_across_tenants` trace interleaves tenant A and
B evidence and verifies distinct first authors for equal keys, denial without a tenant grant, and authority
in tenant B after revocation in tenant A.

### Representative defect replay

With the standalone test removed, a temporary `#[cfg(test)]` read-projection
change in `crates/server/src/alerts/dto.rs` filled an empty firing version 2
annotation with a synthetic version 1 receipt. The filter selects the
retained trace by its full name.

```bash
cargo nextest run --locked -p fleetiq-server --lib --profile ci \
  -E 'test(=alert_acknowledgement::tests::conformance::pending_receipt_stays_in_history_as_firing_gets_its_own_receipt)'
```

The exact trace passed before removing the standalone test. With the injected
carryover, Nextest exited 100 at step 3. It observed
`{"actor_id":"operator-a","recorded_at_ms":"1","version":"1"}` where the
version 2 annotation had to be `null`. After restoring the projection, the same
filtered command passed with one test run and 309 skipped.

## Separate FizzBee Rust runner

Use the official Linux x86-64 [MBT server and runner v0.2.0](https://github.com/fizzbee-io/fizzbee-mbt-releases/releases/tag/v0.2.0),
build `5548168990633d9fffc4b7d836466aaff03c9591`, archive SHA-256
`14228be2ea9773178fc2cf6d6cddc4eb9728d2d6e4fd08c990210f8814169dba`.
Use the [Rust binding from the checker tag](https://github.com/fizzbee-io/fizzbee/tree/d3269888e1f5f62a0f51e27cdd7fb69d486d0efc/mbt/lib/rust)
for freshly generated code. The registry release named `0.1.1` predates the
tagged source's generated fuzz interfaces and per-process socket.
Use Bash, Python 3, Rust 1.100.0 and Nextest 0.9.145. Set `FIZZ` to the
absolute path of the extracted checker entry point and `MBT` to the absolute
path of the extracted server and runner directory. Use the `model_dir` from
the checker run above. Download the pinned Rust binding and counter example
into scratch space.

```bash
set -euo pipefail
scratch=$(mktemp -d)
binding_rev=d3269888e1f5f62a0f51e27cdd7fb69d486d0efc
counter_rev=71a0511a49008fc5d4f23419c43197751a6c2b4d
mkdir -p "$scratch"/{checker-source,examples,python-path}
curl -fsSL "https://codeload.github.com/fizzbee-io/fizzbee/tar.gz/$binding_rev" |
  tar -xz --strip-components=1 -C "$scratch/checker-source"
curl -fsSL "https://codeload.github.com/fizzbee-io/fizzbee-mbt-examples/tar.gz/$counter_rev" |
  tar -xz --strip-components=1 -C "$scratch/examples"
counter="$scratch/examples/examples/fizzbee-mbt-quickstart"
ln -s "$(command -v python3)" "$scratch/python-path/python"

make_manifest() {
  local project=$1 package=$2
  cat > "$project/Cargo.toml" <<EOF
[package]
name = "$package"
version = "0.1.0"
edition = "2024"

[dependencies]
async-trait = "0.1"
fizzbee-mbt = { path = "../checker-source/mbt/lib/rust" }
EOF
  python3 - "$counter/rust/Cargo.lock" "$project/Cargo.lock" "$package" <<'PYLOCK'
from pathlib import Path
import sys

source, dest, package = sys.argv[1:]
lock = Path(source).read_text()
registry_binding = (
    'name = "fizzbee-mbt"\n'
    'version = "0.1.1"\n'
    'source = "registry+https://github.com/rust-lang/crates.io-index"\n'
    'checksum = "1e445958a2e4ebf9725e4fb05a2a91705cdaddfaa430eb9ea1726628226d7d37"\n'
)
assert lock.count(registry_binding) == 1
lock = lock.replace(registry_binding, 'name = "fizzbee-mbt"\nversion = "0.1.1"\n')
assert lock.count('name = "fizzbee-mbt-quickstart-rust"') == 1
lock = lock.replace('name = "fizzbee-mbt-quickstart-rust"', f'name = "{package}"')
Path(dest).write_text(lock)
PYLOCK
}

mbt_cargo() (
  cd "$scratch"
  CARGO_HOME="$scratch/cargo-home" CARGO_TARGET_DIR="$scratch/target" cargo +1.100.0 "$@"
)

run_mbt() (
  local states=$1 server_log=$2 server_pid attempt
  shift 2
  "$MBT/fizzbee-mbt-server" --states_file "$states" > "$server_log" 2>&1 &
  server_pid=$!
  trap 'kill "$server_pid" 2>/dev/null || true; wait "$server_pid" 2>/dev/null || true' EXIT
  for ((attempt = 0; attempt < 50; attempt++)); do
    if rg -q 'listening' "$server_log" || ! kill -0 "$server_pid" 2>/dev/null; then
      break
    fi
    sleep 0.1
  done
  if ! rg -q 'listening' "$server_log"; then
    cat "$server_log" >&2
    return 1
  fi
  "$@"
)
export FIZZBEE_MBT_BIN="$MBT/fizzbee-mbt-runner"
unset MAX_FUZZ_SEQ_RUNS FUZZ_SEQ_SEED SEQ_SEED PARALLEL_SEED
```

The counter's pinned lock works with all three scratch manifests after
switching its binding to the tagged path and adjusting the package name.
Fresh offline dependency resolution rejected the cached, yanked release of
`pin-project-lite 0.2.16`. The initial `cargo fetch --locked` below warms
the scratch Cargo cache. The smoke tests subsequently run offline. The
runner and server use port 50051, so run each server invocation on its own.

```bash
alert="$scratch/alert-standalone"
alert_modules="$alert/src/fizztests/alert_acknowledgement"
mkdir -p "$alert_modules"
printf '%s\n' 'mod fizztests;' > "$alert/src/lib.rs"
printf '%s\n' 'mod alert_acknowledgement;' > "$alert/src/fizztests/mod.rs"
PATH="$scratch/python-path:$PATH" "$FIZZ" mbt-scaffold --lang rust --gen-adapter \
  --out-dir "$alert_modules" "$model_dir/alert_acknowledgement.fizz"
make_manifest "$alert" fleetiq-alert-scaffold
mbt_cargo fetch --locked --target x86_64-unknown-linux-gnu --manifest-path "$alert/Cargo.toml"
mbt_cargo test --locked --offline --manifest-path "$alert/Cargo.toml" --no-run

run_alert() {
  SEQ_SEED="$1" MAX_ACTIONS=6 MAX_SEQ_RUNS=1 MAX_PARALLEL_RUNS=0 \
    run_mbt "$model_dir/states" "$2" mbt_cargo test --locked --offline \
    --manifest-path "$alert/Cargo.toml" test_alert_acknowledgement_model -- --nocapture
}

if run_alert 42 "$scratch/alert-flag-server.log" 2>&1 | tee "$scratch/alert-flag.log"; then
  echo 'Expected runner to reject the generated fuzz flag' >&2
  exit 1
fi
rg -q 'flag provided but not defined: -max-fuzz-seq-runs' "$scratch/alert-flag.log"
sed -i 's/max_fuzz_seq_runs: Some(0)/max_fuzz_seq_runs: None/' "$alert_modules/adapters.rs"
run_alert 42 "$scratch/alert-stubs-server.log"

test "$(rg -c 'MbtError::NotImplemented' "$alert_modules/adapters.rs")" -eq 4
sed -i 's/MbtError::NotImplemented/MbtError::Other/g' "$alert_modules/adapters.rs"
for seed in 42 11; do
  run_alert "$seed" "$scratch/alert-hard-errors-$seed-server.log" 2>&1 |
    tee "$scratch/alert-hard-errors-$seed.log"
  failed_actions=$(rg -c 'STATUS_EXECUTION_FAILED.*Role AlertService Action' \
    "$scratch/alert-hard-errors-$seed-server.log")
  test "$failed_actions" -eq 5
  rg 'No matching Source Link found for Action Link: end' \
    "$scratch/alert-hard-errors-$seed-server.log"
done
```

The alert scaffold compiled and the unmodified options caused runner exit 2
because v0.2.0 rejects `--max-fuzz-seq-runs=0`. After removing that option,
the runner reported success with the four generated stubs for Publish,
Acknowledge, Read and Revoke. Both seed 42 and seed 11 also reported success
after replacing those four stubs' `MbtError::NotImplemented` with
`MbtError::Other`. Each server log showed five alert action invocations
returning `STATUS_EXECUTION_FAILED` and the missing end-link message while
validating the trace. Both these runs made zero FleetIQ calls. Check
actual service calls and outcomes before treating runner success as service
conformance.

The [pinned upstream counter](https://github.com/fizzbee-io/fizzbee-mbt-examples/tree/71a0511a49008fc5d4f23419c43197751a6c2b4d/examples/fizzbee-mbt-quickstart)
uses its working Rust adapter with the generated dispatcher and the same
tagged binding. The counter checker passed with eight states. In the
defective scratch copy, `Counter.Get` adds one to the observed value.

```bash
counter_model="$counter/specs/simple-counter/counter.fizz"
"$FIZZ" --output-dir "$scratch/counter-states" "$counter_model" 2>&1 |
  tee "$scratch/counter-check.log"
rg -q '^PASSED: Model checker completed successfully$' "$scratch/counter-check.log"
PATH="$scratch/python-path:$PATH" "$FIZZ" mbt-scaffold --lang rust --gen-adapter \
  --out-dir "$scratch/counter-generated" "$counter_model"
generated="$scratch/generated-fixture"
mutated="$scratch/mutated-fixture"
cp -R "$counter/rust" "$generated"
cp "$scratch/counter-generated"/{mod,test,traits}.rs "$generated/src/fizztests/counter/"
sed -i '/max_actions: Some(10),/a\        ..TestOptions::default()' \
  "$generated/src/fizztests/counter/adapters.rs"
make_manifest "$generated" fizzbee-mbt-quickstart-rust
cp -R "$generated" "$mutated"
make_manifest "$mutated" fizzbee-mbt-mutated-counter
sed -i 's/Ok(Value::Int(result.into()))/Ok(Value::Int(i64::from(result) + 1))/' \
  "$mutated/src/fizztests/counter/adapters.rs"

MAX_ACTIONS=8 MAX_SEQ_RUNS=12 MAX_PARALLEL_RUNS=8 \
  run_mbt "$scratch/counter-states" "$scratch/counter-sampled-server.log" \
  mbt_cargo nextest run --manifest-path "$generated/Cargo.toml" --offline --locked \
  --no-capture -E 'test(test_counter_model)'
SEQ_SEED=42 MAX_ACTIONS=8 MAX_SEQ_RUNS=12 MAX_PARALLEL_RUNS=0 \
  run_mbt "$scratch/counter-states" "$scratch/counter-replay-server.log" \
  mbt_cargo test --manifest-path "$generated/Cargo.toml" --offline --locked \
  test_counter_model -- --nocapture
for repetition in 1 2; do
  if SEQ_SEED=42 MAX_ACTIONS=8 MAX_PARALLEL_RUNS=0 \
    run_mbt "$scratch/counter-states" "$scratch/counter-mutant-$repetition-server.log" \
    mbt_cargo test --manifest-path "$mutated/Cargo.toml" --offline --locked \
    test_counter_model -- --nocapture 2>&1 | tee "$scratch/counter-mutant-$repetition.log"; then
    echo 'Expected the counter mismatch to fail the seeded test' >&2
    exit 1
  fi
  rg -Fq 'Counter#0.Get, expected: [int_value:2], actual: [int_value:3]' \
    "$scratch/counter-mutant-$repetition.log"
done
```

The Nextest run passed 12 sequential and eight parallel traces in 0.33 s.
Seed 42 passed a single sequential run. The defective adapter failed twice
on the third action, returning 3 after two increments when the model
expected 2.

### Service boundary and recommendation

The generated binding dispatches async actions over a Unix socket and owns a
Tokio runtime. The standalone compilation probe imported
`fleetiq_server::{alerts::tests::setup, protected_application_router}`
and failed with E0432 and E0603. Test fixtures are compiled only in the
server's test target and the authenticated router is private.

```bash
cargo build --locked -p fleetiq-server --lib --message-format=json > "$model_dir/bridge-artifacts.jsonl"
cat > "$model_dir/bridge-probe.rs" <<'RUST'
use fleetiq_server::{alerts::tests::setup, protected_application_router};
fn main() {}
RUST
python3 - "$model_dir" <<'PYPROBE'
import json
from pathlib import Path
import subprocess
import sys

directory = Path(sys.argv[1])
libraries = set()
for line in (directory / "bridge-artifacts.jsonl").read_text().splitlines():
    artifact = json.loads(line)
    if artifact["reason"] == "compiler-artifact":
        libraries.update(
            Path(name) for name in artifact["filenames"]
            if Path(name).suffix in {".rlib", ".rmeta", ".so"}
        )
[server_lib] = [
    lib for lib in libraries
    if lib.name.startswith("libfleetiq_server") and lib.suffix == ".rlib"
]
command = ["rustc", "+1.100.0", "--edition=2024"]
for path in sorted({lib.parent for lib in libraries}):
    command += ["-L", f"dependency={path}"]
command += [
    "--extern", f"fleetiq_server={server_lib}",
    str(directory / "bridge-probe.rs"), "-o", str(directory / "bridge-probe"),
]
sys.exit(subprocess.run(command, check=False).returncode)
PYPROBE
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
