# Durable replay lease fencing model

## TL;DR

- The reclaim-first pilot checks stale completion before and after the current
  worker commits in FizzBee, and verifies the before-commit ordering in PostgreSQL.
- The lock-first follow-up holds A's completion transaction open through lease
  expiry and verifies that B skips the locked turn before A commits.

## Implementation results

The reclaim-first pilot was delivered in [PR #496](https://github.com/stanimirivanov/fleetiq-platform/pull/496).
The [model](../../../harness/model-based-testing/durable-replay-lease-fencing/README.md)
retains both named witnesses, while the PostgreSQL regression
`stale_replay_completion_preserves_durable_result_before_reclaimed_worker_commits`
checks the before-commit ordering and durable snapshot. The lock-first follow-up
was delivered in [PR #498](https://github.com/stanimirivanov/fleetiq-platform/pull/498).
The [current lock-first tests](../../../crates/postgres/tests/replay/lock_first.rs)
cover both completion and rollback while recovery observes the lease.

For current commands and bounds, use the
[FizzBee walkthrough](../../../harness/model-based-testing/README.md#durable-replay-lease-fencing)
and the [testing standard](../testing-standard.md). The design below records the
original decisions made on 8 December 2026, including the test synchronization
and one-time negative-control requirements.

## First scenario

Use one tenant, one replay session, one pending replay turn, and two workers.
Worker A claims the turn. Its lease expires, and worker B reclaims the same
turn at a higher generation. A **stale completion** in this scenario is an
attempt to complete the turn using A's earlier lease generation.

1. Immediately after B reclaims the turn, snapshot the replay checkpoint
   sequence and state, decoded result marker, ordered observations, and
   completion receipt for the turn.
2. Submit A's completion with a valid nonempty batch for the same accepted
   message. Require `Ok(false)` and compare the durable snapshot for exact
   equality before allowing B to complete.
3. Complete with B's lease and verify the expected decoded batch, completion
   receipt, and successor checkpoint persisted together.

The immediate comparison is the test of lease fencing. The existing PostgreSQL
regression exercises expiry and reclaim with an empty batch, then checks the
stale completion's return value and the new generation's successful completion.
Taking the snapshot before B completes gives the trace a way to detect partial
writes from A even when the stale call reports rejection.
[Existing replay test](../../../crates/postgres/tests/replay.rs).

Use the existing rule that completion validates the lease generation under
lock and publishes the batch, receipt, and checkpoint in one transaction.
[Replay decision record](../../adr/0115-persist-fenced-stateful-protocol-replay.md),
[protocol replay runbook](../../operations/protocol-replay.md).

## Model boundary

Represent lease expiry as an explicit event. Model claim and completion as
atomic operations. The stale attempt in this scenario starts after B's claim
commits, so the model needs only the state visible between transactions. The
ordering where A validates a live lease under lock and the deadline passes
before A commits is a separate scenario with a transaction in flight.

Bound the model to two claims, one expiry, and one completion attempt per
worker. Use two distinguishable observations to check the order as well as
the contents of the batch. Give A and B the same valid ordered batch and
successor state for the accepted message. A's earlier lease generation is
the reason its completion is rejected.

After B reclaims the turn, explore A's stale completion both before and after
B commits. In the second ordering, A still receives a rejection when its
batch and successor state match B's committed result. Compare the durable
snapshot before and after A's attempt in each ordering.

## Verification

Run the bounded model separately with the FizzBee checker pinned by the alert
pilot. Require the explicit success marker and a named witness for each
ordering. An unreachable witness can leave the checker with a zero exit
status, so check the output as well.
[Alert pilot checker notes](../../../harness/model-based-testing/alert-acknowledgement/README.md).

Run the deterministic Rust trace in the existing Nextest CI profile against
migrated PostgreSQL. Reuse the seed and forced-expiry helpers. The trace
checks the ordering where A tries to complete before B commits and compares
the durable snapshot immediately after A's attempt.

In a separate disposable fixture, append a stray observation for the accepted
message while keeping the simulated stale result at `Ok(false)`. Require the
snapshot comparison to detect the durable change. This exercises the check
for side effects independently of the stale return value. Run this control
once during verification and record the command and observed mismatch. Keep
the clean stale-completion trace as the permanent regression test.

Add the focused PostgreSQL trace alongside
`durable_input_retry_and_restart_preserve_exact_context`. The existing test
continues to cover enqueue collisions, empty-output replay, and exact
completion retries after a later turn advances the checkpoint.
[Replay test fixtures](../../../crates/postgres/tests/replay.rs).

## Original delivery plan

Use one FleetIQ Platform issue for the pilot. Place the bounded FizzBee
model with the existing model-based testing examples, add the focused
PostgreSQL trace to the replay suite, and record the verification evidence
together. Completion requires named witnesses for both model orderings, a
passing trace in the existing Nextest CI profile, and the expected snapshot
mismatch from the one-time stray-observation control.
[Implementation issue #495](https://github.com/stanimirivanov/fleetiq-platform/issues/495).

## Lock-first follow-up

Use the normal 30-second database lease in disposable PostgreSQL. A controller
holds a `SHARE` lock on the decoded-result table while A calls the real replay
completion operation. A's result-marker insert waits after A has validated its
lease and acquired the replay session and work row locks. Observe the insert's
lock wait and identify the controller as its blocker. From a separate
connection, verify that the exact pending generation is still live on the
database clock while A is parked.

Keep the barrier held until a separate connection observes that the exact
pending turn's deadline has passed on the database clock. Seed a single turn
that meets the recovery claim criteria once its lease expires. B then uses
the recovery worker's `claim()` operation and must return `Ok(None)` while A
remains parked.
Compare the durable snapshot immediately before and after B's claim. Require
the same pending generation, checkpoint, result marker, ordered observations,
and completion receipt. Release the barrier, require A to return `Ok(true)`,
and verify the exact ordered observations, marker, completion receipt, and
successor checkpoint at A's original generation. Waiting for the database
deadline can take up to 30 seconds. The lock wait and the expiry predicate
establish the ordering. The existing forced-expiry helper updates the row A
holds, so it would also wait behind A's lock.
[Replay completion](../../../crates/postgres/src/ingestion/replay/completion.rs),
[replay claim](../../../crates/postgres/src/ingestion/replay/claim.rs),
[recovery worker](../../../crates/ingestion/src/replay/worker.rs),
[PostgreSQL locking](https://www.postgresql.org/docs/18/explicit-locking.html).

Bound each wait in the test. On a timeout, release the controller's lock and
join or cancel A before reporting the failed phase. Run the trace as a regular
PostgreSQL regression in the existing required Nextest `ci` profile. The test
uses one of the four shared PostgreSQL slots while waiting for expiry.
[Nextest profile](../../../.config/nextest.toml).

For a one-time negative control in a disposable checkout, temporarily remove
`SKIP LOCKED` from the pending-work selection. Observe PostgreSQL reporting A's
completion backend as the blocker of B's pending-work selection before B's
claim phase times out. Verify that cleanup releases A and that the test passes
after restoring the query. Record the command, blocking observation, and
timeout phase.
[Pending-work claim query](../../../crates/postgres/src/ingestion/replay/claim.rs).

### Original lock-first delivery plan

Use one test-only FleetIQ Platform issue titled **Verify recovery skips an
expired replay lease while completion holds the lock**. Add one native
PostgreSQL regression for the lock-first commit path in the replay suite.
The reclaim-first model's atomic operations describe state
between transactions. The lock-first regression exercises the interval between
lease validation and commit while the database transaction still holds its
locks. Keep the existing reclaim-first coverage alongside it.

The follow-up depends on issue #495 landing on `main`. Reuse its replay seed
and durable snapshot helper so both PostgreSQL regressions compare the same
checkpoint, outputs, and receipt.
[Reclaim-first issue #495](https://github.com/stanimirivanov/fleetiq-platform/issues/495),
[snapshot helper in PR #496](https://github.com/stanimirivanov/fleetiq-platform/pull/496).

Record the focused replay test result under the Nextest `ci` profile, the
observed blocker and claim timeout from the one-time negative control, and
the passing result after restoring `SKIP LOCKED`. Run the repository's full
acceptance gate on the clean implementation with
`cargo xtask verify --group acceptance --base origin/main` and record its
result.
[Repository verification](../verification.md#select-an-explicit-group).
