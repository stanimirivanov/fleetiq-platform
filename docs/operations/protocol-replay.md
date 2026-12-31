# Stateful protocol replay worker

## TL;DR

Run the packaged Linux `fleetiq-server replay-worker` against an already migrated
database. It recovers exact accepted frames without opening a listener or sending
replies. It is not a TCP ingestion service or D06 deployment qualification.

## Prerequisites

- The exact immutable backend image, including its fixed sibling
  `/usr/local/bin/fleetiq-protocol-decode` executor.
- PostgreSQL with the complete embedded migration chain through 0033. Apply
  migrations with the separate migration role; the worker checks only.
- A private `DATABASE_URL`, supplied by the deployment secret mechanism.
- Previously admitted exact protocol artifacts and host-owned accepted/replay
  input. This PR provides the repository boundary; there is no public enqueue API.
- Deployment identity, network policy and filesystem isolation appropriate for
  processing untrusted bytes. No guest imports or socket authority are granted.

## Start and stop

Run the existing image with command `replay-worker`. Do not provide inline secrets
or arbitrary executor paths. The worker uses at most two database connections and
one child at a time. Multiple workers use database fencing and skip locked work.
The image HTTP healthcheck applies to serving, not this command. Disable that
healthcheck for worker containers and do not reuse HTTP deployment probes. This
slice supplies process lifecycle and durable lease evidence, not a worker health
endpoint. Use a non-DDL role with the catalogue reads and ingestion/replay writes
required by the adapters.

SIGINT/SIGTERM stops claiming, cancels in-flight work and drains child termination
before closing the pool. The pending lease remains reclaimable after expiry.
A missing executor, incompatible schema or storage failure exits with a categorized
redacted error. A supervisor may restart the same immutable image.

## Durable ordering

1. The trusted producer supplies tenant, registered device, exact admitted
   release/world, nonempty bounded complete frame, opaque session key and pre-state.
2. Enqueue commits raw acceptance and immutable work together. Exact retries
   succeed; conflicting bytes/context or a missing predecessor do not.
3. Claim records a database-clock 30-second lease and increasing generation.
4. The worker validates the frame before dispatch. It quarantines a historical
   empty frame under the active lease. The child reconstructs the stored pre-state
   and executes a valid frame.
5. Completion commits all observations (or an empty marker), next-state receipt
   and checkpoint together. Only then can the next session turn enqueue.

A lease checked under the work/session locks owns the completion transaction.
Another claim cannot pass the locked item before commit/rollback. Older or expired
generations cannot complete. Retrying an already committed completion requires the
same complete output and successor state; it never rewinds a later checkpoint.

## Limits and failures

| Boundary | Limit |
|:--|:--|
| Frame / state | 1 byte to 64 KiB / up to 16 KiB |
| Outputs / replies proposed by guest | 1200 / 16 |
| Per reading | Text up to 8192 UTF-8 bytes. Decimal wire text up to 256 bytes with absolute scale up to 128 |
| Reply bytes each / total | 4096 / 16384; always discarded in recovery |
| Guest fuel per framing/process invocation | 50 million |
| Guest deadline / linear memory / table elements | 5 seconds / 16 MiB / 1000 |
| Guest stack | 64 KiB |
| Replay linear-memory reservation / guard | 16 MiB / 64 KiB; explicit bounds checks |
| Child wall / CPU / address-space ceiling | 15 seconds / 10 seconds / 2 GiB |
| Request / response encoded bytes | 48 MiB / 2 MiB |
| Claims | 30 seconds, at most three attempts |

The live and replay children reject an entire batch if a reading exceeds these
limits. The parent independently validates each deserialized reading. Rejected
component output or framing poisons replay work without advancing state.
Transient executor failures leave a pending lease; after the third expired attempt,
compatible workers quarantine it as poisoned. The session cannot skip a poisoned
turn. Do not edit rows, drop guards, reset generations or delete evidence to retry.
Use [audited recovery](work-recovery.md); it preserves pre-state and advances
the fence while rearming the separate three-attempt cycle.

Inspection should use bounded queries selecting identifiers, sequence, generation,
status and lease times. Do not routinely select payload, pre_state, state or
next_state; those contain sensitive protocol bytes. No diagnostics endpoint or
retention automation is supplied yet.

## Upgrades and compatibility

Run the [execution preflight](execution-preflight.md) before selecting a
reader on upgrade or rollback. Retain the reviewed plan and decision for each
affected execution identity.

The session execution fingerprint is SHA-256 of the versioned replay policy tag
and exact Cargo.lock bytes embedded in the worker/executor. Both processes verify
it; claims and exhausted-lease cleanup leave other fingerprints untouched.

The output validation change uses the `fleetiq-replay-policy-2` execution tag
and retains private JSON envelope version 1. A child now returns a categorized
rejection for an out-of-policy reading before emitting effects. Deploy the host
and its live and replay children from the same immutable image.

Drain sessions using their original immutable image before changing the lock or
replay policy, or retain that image for its sessions. A changed dependency lock,
even for unrelated dependencies, conservatively creates a different execution
identity. Never rewrite a stored fingerprint to force compatibility.
An old image also requires its exact embedded schema ledger. If an upgrade adds
migrations, drain with the old image before applying them; retaining an image
does not authorize running it against a newer schema or editing the ledger. Source changes
to execution interpretation/limits require a policy-tag bump and explicit review.

## MQTT first receipt and rollout

Adding the [opt-in MQTT adapter](mqtt-ingestion.md) changes the workspace
lockfile and therefore **every** replay fingerprint, even with MQTT disabled.
Before updating, stop admission and drain pending TCP and MQTT work with
the old image. Verify no stranded leases or poisoned sessions. Keep that
image for compatible recovery. Upgrade server and sibling executors together,
then start the matching worker before writers. Reverse the drain and verify
ledger compatibility before rollback. Never rewrite pinned fingerprints.

The worker checks the tenant and message against immutable MQTT origins
for IDs in the reserved namespace. Grant it SELECT on that table for this
work. A lookup failure defers the lease. A generic message with a similar
ID keeps generic validation. Ordinary TCP IDs do not require this lookup.
The host validates the complete stateless MQTT observation before fenced
completion. Divergence quarantines the turn without any transport effect.

The [v1 event key](../../contracts/mqtt/v1/README.md) identifies one event
per tenant and communication asset across MQTT channels. Each event starts
its own replay session at sequence 1 with empty state. Distinct keys preserve
identical samples independently and may complete out of order.

After an uncertain commit, authorize the delivery again. Only an exact match
of the frame and origin, including the registered claim, broker binding,
generation-qualified topic and route revision, can confirm the original work.
A different arrival time or packet ID is harmless. Missing evidence or a
conflict must fail closed. Preserve the first receipt time and pinned execution
fingerprint even after completion. Confirmation neither claims work nor gives
a replay worker authority to send a live receipt.

1. Fence writers and drain pending sessions with matching workers before
   changing the schema. [Migration 0060](../../migrations/0060_mqtt_origins.sql)
   adds immutable `ingestion.mqtt_origins` and two virtual lock columns.
   It takes DDL locks and requires no backfill of earlier traffic.
   [Migration 0061](../../migrations/0061_mqtt_subscriber_evidence.sql)
   adds one mutable subscriber observation per tenant and device, with a
   brief foreign-key lock and no backfill. Keep expired rows to preserve
   the connection generation across adapter restarts.
2. Run the new image's [explicit migration](runtime-and-migrations.md)
   and verify its exact ledger before starting checked processes. Existing
   grants stay unchanged. The [historical v1 grant fixture](postgres-runtime-grants.md)
   targets 0059 and cannot qualify this head.
3. Before enabling live MQTT, have `fleetiq-deploy` qualify a dedicated
   role against the selected image. In addition to acceptance and replay
   access, verify `SELECT` and `INSERT` on `ingestion.mqtt_origins` and
   column-level `UPDATE (runtime_lock_guard)` for row locks on
   `ingestion.protocol_route_heads` and `metadata.asset_external_identifiers`.
   Grant the adapter `SELECT`, `INSERT` and `UPDATE` on
   `ingestion.mqtt_subscriber_evidence`. Before serving either diagnostic
   view, verify the HTTP role can read that table and `tenant_id` and
   `message_id` on `ingestion.mqtt_origins`. Check reads with a commissioned
   subscriber and with no evidence. Keep diagnostic access read-only.
   Verify that configuration edits and origin mutation are denied. Keep
   TCP privileges unchanged. The origin guard uses the existing replay session
   row-lock privilege to require an unadvanced checkpoint. Only MQTT-prefixed
   successors need the origin lookup. A completed MQTT session cannot be extended.
4. On upgrade or rollback, verify both the ledger and the worker fingerprint.
   An incompatible runtime can confirm an exact retry but cannot execute it.
   Resume pending work with a matching worker built for the installed schema.
   If none is available, keep writers fenced and arrange a compatible build
   or isolated recovery. Never run an older binary against 0061, remove ledger
   rows or re-pin a session to make a rollback pass.

### Exercise an upgrade and rollback

Use disposable PostgreSQL 18.6 with database creation access and a migrated
`DATABASE_URL`. From the clean candidate root, build a second worker in a
temporary copy with different lockfile bytes. Keep its target directory
separate. Both use the same schema and normal runtime fingerprint calculation.

```bash
(
    set -eo pipefail
    scratch=$(mktemp -d)
    trap 'rm -rf "$scratch"' EXIT
    git archive HEAD | tar -xf - -C "$scratch"
    printf '\n# Synthetic incompatible replay build\n' >> "$scratch/Cargo.lock"
    MQTT_UPGRADE_BINARY=$(
        cd "$scratch"
        CARGO_TARGET_DIR="$scratch/target" cargo test --locked -p fleetiq-postgres \
            --test replay --no-run --message-format=json |
            jq -er 'select(.target.name=="replay" and .executable!=null) | .executable'
    )
    export MQTT_UPGRADE_BINARY
    cargo test --locked -p fleetiq-postgres --test replay -- \
        --ignored --exact mqtt_rollback::rollback_resumes_the_original_event
)
```

Expect one passing parent test. It checks that the other binary confirms
the original event without claiming it. The original binary then completes
that event at generation one and confirms another delivery with one observation.

## Verification and exclusions

Real PostgreSQL tests cover claim contention, expiry, duplicate completion,
historical receipt retries, immutable tenant/provenance and rollback of nonempty
output at a failed checkpoint. Source-built Teltonika tests carry handshake state
into AVL replay and ensure the process envelope cannot encode replies. Linux CI
additionally exercises the resource-limited child process boundary.

Socket receipt, on-wire ACKs, cross-connection device retransmission, scheduling
fairness, hardware qualification, production capacity and D06 remain separate.

### Reproduce a lease race

The [application tests](../../crates/ingestion/src/replay/tests/lease_fencing.rs)
poll real worker turns one step at a time. Each case starts with fresh sequence-1
work and an empty checkpoint. A claims generation 1 and pauses in execution.
B is idle until the logical clock reaches 30 seconds. B then claims the same
work at generation 2 and pauses. The test releases each worker in the named
order, with at most seven worker polls including the two idle probes.

| Schedule | Observation and defect exposed |
|:--|:--|
| `stale_rejection_before_commit_returns_lost_lease` | A returns a protocol rejection. Quarantine with token 1 must fail without poisoning B's pending turn. |
| `stale_invalid_effects_before_commit_returns_lost_lease` | A returns a state one byte over the limit. Batch validation must attempt the same fenced quarantine, even if a shortcut could return the right tick. |
| `stale_rejection_after_commit_returns_lost_lease` | B publishes first. A must report lost ownership and preserve the committed result. This catches false reports of successful quarantine. |
| `stale_invalid_effects_after_commit_returns_lost_lease` | After B publishes, invalid effects must still use token 1. The attempt log detects a substituted token even when either token would fail. |
| `current_rejection_quarantines_without_advancing` | Release A while current, without reclaim. A must report `Poisoned`, leave the checkpoint empty and block recovery after expiry. This catches unconditional lease loss. |
| `lock_before_expiry_preserves_completion_and_exact_retry` | Pause A after locked validation, then expire. Recovery must skip the lock. A commits once, an exact retry succeeds and a changed receipt fails. This catches a second expiry check or duplicate publication. |
| `cancelled_publication_releases_lock_for_recovery_after_expiry` | Drop A after locking. No write is visible, the lock clears and the lease still excludes recovery until expiry. Generation 2 must then publish once. This catches abandoned locks and premature release of ownership. |

The [PostgreSQL races](../../crates/postgres/tests/replay/lease_fencing.rs)
use executor gates and explicitly expire A in an isolated test database. A
ten-second timeout bounds failures. Each race checks the marker, both ordered
observations, receipt, checkpoint, status, generation, lease expiry and attempt
count before and after A.
The application fixture uses an empty output batch and records every attempt.
Both expect one publication with successor state `[1]`. The single-turn fixture
does not simulate SQL locking, rollback or exhaustion. Keep the full database
suite for those properties and for exact retries after a later turn.

Run the first command without services. For the others use the migrated test
database with `DATABASE_URL` set and `SQLX_OFFLINE` unset. The full suite uses
four test threads to limit contention for database connections during lock tests.

```bash
cargo test --locked -p fleetiq-ingestion --lib lease_fencing -- --nocapture --test-threads=1
cargo test --locked -p fleetiq-postgres --test replay lease_fencing -- --nocapture --test-threads=1
cargo test --locked -p fleetiq-postgres --test replay -- --test-threads=4
```

Append `::stale_rejection_before_commit_returns_lost_lease` or another case
name to the filter to isolate it. Repeat each filtered command in a fresh process.
Compare the four sorted
`replay-fence` records (extract with `grep -o 'replay-fence .*' | sort` after
checking test success). Each evidence/order pair must appear once with
`generation=2 a=LostLease b=Completed checkpoint=1`.

### Generate and shrink two-worker histories

[The worker property](../../crates/ingestion/src/replay/tests/lease_fencing/histories.rs)
creates a fresh queue, logical clock, worker futures and symbolic ownership model
for every example, shrink and replay. A and B name attempts, never stored lease
tokens. A starts at zero. Time advances by 0, 1, 29, 30 or 31 seconds. The
executor for each attempt independently supplies valid effects, a rejection,
an oversized state or unavailability. Valid results are weighted to exercise
identical receipts. Each start polls a real worker once. Resume polls once,
cancel drops the future and advance changes only logical time. A resume or
cancel without a pending invocation is explicitly blocked, even before start.
A worker that finds no eligible work returns `Idle`.

| Generated schedule | Expected observation and defect exposed |
|:--|:--|
| Start B immediately after the clock jump | At 29 A still owns the lease. At 30 B can reclaim. If both succeed in execution and B commits first, A must return `LostLease` even with the same receipt. This catches boundary errors and missing generation checks. |
| Resume A and cancel before starting B | Cancelling a pending publication releases the lock without publishing or shortening the lease. A completed invocation makes cancellation a no-op. This detects leaked locks and premature recovery. |
| Resume A and advance another 30 before starting B | A previously locked publication excludes B across expiry and still commits once. This detects reclaim during publication and a second deadline check. |
| Insert zero to four actions each before and after B starts | Interleave resumes, cancellations and jumps of 1, 29, 30 or 31. Stale rejection or invalid state must attempt quarantine with the original generation and lose. Unavailability defers without any write. This catches token substitution, false poison and stale effects. |
| Drain A and B in either order, then recover and probe | Two polls per symbol suffice. Advance 30 and run a valid recovery to completion if still eligible. After another 30 the probe must be idle. This detects stranded work, duplicate publication and resurrection after poison. |

At most 21 actions and 339 logical seconds cover up to three successful
claims. The third always uses valid evidence without interruption. Exhaustion
remains a database test. The model transfers ownership by symbol at expiry,
freezes it during publication and predicts generation logs independently of
the repository's token checks. Every action compares the tick or scheduling
outcome, time, generation, deadline, lock, attempt logs, quarantine and exact
committed batch and state.

```bash
HEGEL_STATISTICS=1 cargo test --locked -p fleetiq-ingestion --lib lease_fencing::histories:: -- --nocapture
```

The [shared profile](../../crates/test-support/src/lib.rs) uses
seed 652 and 128 cases. Prefix the command with `FLEETIQ_HEGEL_SEED=674`
for 256 exploratory cases. On failure keep the minimized schedule, first
divergent prefix, expected and actual observations, settings and reproduction
blob. Follow [blob replay](../development/strict-text-properties.md#run-explore-and-replay)
in two fresh processes and compare the schedule and numbered steps, ignoring
timing and process IDs. Preserve genuine failures as named fixed tests.
