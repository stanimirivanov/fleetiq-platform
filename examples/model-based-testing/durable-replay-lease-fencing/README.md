# Durable replay lease fencing

## TL;DR

- The bounded FizzBee model checks both orders of stale and current completion
  after a reclaim. Both workers submit observations `(0, 42)` and `(1, 7)` in
  that order, with the same successor state.
- The native PostgreSQL trace checks the stale attempt before the current
  worker commits. Its oracle compares the complete durable snapshot before
  and after rejection, then verifies exactly what the current worker commits.

## FizzBee model

One tenant and one replay session have a single pending turn. A claims the
turn, an explicit expiry occurs, and B reclaims at the next generation. The
checker explores up to five actions with one concurrent action and crash
injection disabled. Claims and completions are atomic. The stale attempt must
return false and leave the checkpoint, decoded result marker, ordered
observations and completion receipt exactly as they were. B must advance
the checkpoint and persist the exact output and receipt together.
[Replay decision record](../../../docs/adr/0115-persist-fenced-stateful-protocol-replay.md).

Set `FIZZ` to the absolute path of the Linux x86-64
[FizzBee checker v0.5.4](https://github.com/fizzbee-io/fizzbee/releases/tag/v0.5.4).
The official archive SHA-256 is
`8a1d0900f9ad920002151922337912e11f9e588a2f1196249fe40bf75370f782`,
as pinned by the [alert acknowledgement pilot](../alert-acknowledgement/README.md#contract-and-model).
Run from the repository root in Bash with `jq` and `rg` available. A missing
witness can exit zero in this release. Require the exact success line and
both witness declarations in the generated checker input.

```bash
set -euo pipefail
model_dir=$(mktemp -d)
cp examples/model-based-testing/durable-replay-lease-fencing/durable_replay_lease_fencing.fizz "$model_dir/"
"$FIZZ" --output-dir "$model_dir/states" "$model_dir/durable_replay_lease_fencing.fizz" \
  2>&1 | tee "$model_dir/checker.log"
rg -q '^PASSED: Model checker completed successfully$' "$model_dir/checker.log"
jq -r '.invariants[] | select(.temporalOperators | index("exists")) | .name' \
  "$model_dir/states/spec_ast.json" | tee "$model_dir/witnesses.txt"
rg -qx StaleARejectedBeforeBCommits "$model_dir/witnesses.txt"
rg -qx StaleARejectedAfterBCommits "$model_dir/witnesses.txt"
```

The checker printed `PASSED: Model checker completed successfully` after
exploring 11 valid nodes and eight unique states. Both `StaleARejectedBeforeBCommits`
and `StaleARejectedAfterBCommits` were reached. The second witness includes A
submitting the same ordered batch and successor state already committed by B.

## PostgreSQL replay trace

Set `DATABASE_URL` to disposable PostgreSQL 18.6 with create-database privileges
and apply the complete migration chain. Each `#[sqlx::test]` also applies all
embedded migrations to its own fresh database. The test reuses the replay
suite's seed and forced-expiry helpers. It takes one statement-level snapshot
of the checkpoint, result marker, complete ordered observation rows and work
receipt. The same candidate batch and state are passed to both workers through
the replay repository. The test compares the snapshot immediately after A
returns `Ok(false)`, then compares B's committed snapshot with the expected
values. [Platform verification](../../../CONTRIBUTING.md#verification),
[replay tests](../../../crates/postgres/tests/replay.rs).

```bash
cargo nextest run --locked --profile ci -p fleetiq-postgres --test replay
cargo fmt --all --check
cargo clippy --locked -p fleetiq-postgres --test replay -- -D warnings
```

All 13 replay tests passed in 6.55 seconds excluding build time, including
the new trace and `durable_input_retry_and_restart_preserve_exact_context`.
The run used PostgreSQL 18.6, the full 59-migration chain, Rust 1.100.0 and
Nextest 0.9.145. Formatting and strict scoped Clippy passed.

## One-time negative control

Run in a disposable checkout against the same disposable PostgreSQL setup.
The command temporarily copies the trace into a distinct `#[sqlx::test]`
fixture. The subshell restores the source when the block finishes, including
on failure. Before taking the control snapshot, it seeds an empty result
marker to satisfy the observation's foreign key.
It then inserts an uncounted observation for the accepted message and supplies
`Ok(false)`. The existing equality assertion should fail before B's completion
with the extra row as the only snapshot difference.

```bash
(
  set -euo pipefail
  control_dir=$(mktemp -d)
  replay_test=crates/postgres/tests/replay.rs
  cp "$replay_test" "$control_dir/replay.rs"
  trap 'cp "$control_dir/replay.rs" "$replay_test"' EXIT
  python3 - "$replay_test" <<'PY'
from pathlib import Path
import sys

path = Path(sys.argv[1])
source = path.read_text()
name = 'stale_replay_completion_preserves_durable_result_before_reclaimed_worker_commits'
start = source.rindex('#[sqlx::test', 0, source.index(f'async fn {name}('))
end = source.index('\n#[derive(Debug, PartialEq, sqlx::FromRow)]', start)
trace = source[start:end].replace(name, 'stale_replay_observation_negative_control', 1)
call = '    let stale_result = repo.complete(&worker_a, &batch, &state).await;'
assert trace.count(call) == 1
trace = trace.replace(call, '''    sqlx::query(
        "INSERT INTO ingestion.decoded_message_results
         (tenant_id, message_id, protocol_package_id, protocol_package_version, observation_count)
         VALUES ('tenant-a', 'message-1', 'fixture.custom', '1', 0)",
    )
    .execute(&pool)
    .await
    .unwrap();
    let before = replay_snapshot(&pool, &work).await.unwrap();
    sqlx::query(
        "INSERT INTO ingestion.decoded_observations
         (tenant_id, message_id, protocol_package_id, protocol_package_version,
          output_index, endpoint_id, signal_id, value_kind, value_integer, quality)
         VALUES ('tenant-a', 'message-1', 'fixture.custom', '1', 0, 'main', 'stray', 'integer', 99, 'good')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let stale_result: Result<bool, fleetiq_postgres::PostgresReplayError> = Ok(false);''')
path.write_text(source + '\n' + trace)
PY

  status=0
  cargo nextest run --locked --profile ci -p fleetiq-postgres --test replay \
    -E 'test(=stale_replay_observation_negative_control)' > "$control_dir/nextest.log" 2>&1 || status=$?
  cat "$control_dir/nextest.log"
  test "$status" -eq 100
  rg -Fq 'stale completion changed the durable replay snapshot' "$control_dir/nextest.log"
  rg -Fq 'observations: Array []' "$control_dir/nextest.log"
  rg -Fq '"signal_id": String("stray")' "$control_dir/nextest.log"
  rg -Fq '"value_integer": Number(99)' "$control_dir/nextest.log"
)
```

Nextest exited `100` after the snapshot assertion reported
`stale completion changed the durable replay snapshot`. The expected
observations were `[]`. The actual observations contained one `stray` row
at index `0` with integer value `99`. The count-zero marker, checkpoint and
receipt matched. The clean replay suite passed after restoring the source.
