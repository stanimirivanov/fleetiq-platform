# FleetIQ Platform FizzBee models

## TL;DR

From the repository root, run `cargo xtask verify --group fizzbee` to check both
models and all 12 reachability witnesses. Start with the worked traces to see
why a pending alert receipt stays in history and why an expired replay lease
cannot be used to commit after another worker reclaims the turn.

The [PostgreSQL first-receipt pilot](first-receipt/README.md) replays two Quint
traces for contested exact and conflicting retries.

## Read a FizzBee model

A model describes a small system as a set of states and actions. A **state** is
a snapshot of the modeled fields. The top-level `action Init` creates the
initial state, including any role instances. A **role** groups a kind of actor
or component with its actions and state. Its own `action Init` sets up fields
such as `self.receipts`. Fields on `self` carry across role actions. Variables
such as `actor` inside an action are local to that execution. A state is
**reachable** if some sequence of enabled actions and choices leads to it from
`Init`. FizzBee explores those possibilities within the model's bounds.
[FizzBee Getting Started](https://fizzbee.io/design/tutorials/getting-started/)
and [roles reference](https://fizzbee.io/reference/language/roles/).

- `oneof` makes FizzBee explore each available choice as a separate branch.
  For example, `tenant = oneof TENANTS` lets it explore a publish for each tenant.
- `require` is a guard. A false condition discards that branch. A modeled
  `403` or `409` is different because the action runs and records that outcome.
- An `atomic action` has no intermediate point where another action can run.
  The checker observes the whole action's effect together.
  [FizzBee actions reference](https://fizzbee.io/reference/language/actions/).

The YAML between the opening `---` lines configures exploration.
`max_actions` caps the length of an explored action sequence at six for alert
acknowledgement and five for replay. `max_concurrent_actions: 1` allows one
action at a time. The checker still explores different action orders.
`crash_on_yield: false` disables automatic crash injection.
`deadlock_detection: false` lets a branch stop when no action remains enabled.
[FizzBee configuration reference](https://fizzbee.io/reference/language/configuration/).

| Assertion | Question the checker asks |
| --- | --- |
| `always` | Does the condition hold in every reachable state? |
| `transition` | Does the condition hold across each step, given the state `before` and `after`? |
| `exists` | Does the condition hold in at least one reachable state? |

A **witness** is a reachable state that satisfies an `exists` assertion. A
trace from `Init` shows how to reach that state. It demonstrates possibility
within the explored bounds. The safety checks use `always` and `transition`
to rule out disallowed states and changes throughout that exploration.
[FizzBee assertions reference](https://fizzbee.io/reference/language/assertions/).

## Run the checks and read the results

Use Linux x86-64 with the repository's Rust toolchain, Git, GNU tar, gzip and
Python 3. The Rust runner uses curl to download the FizzBee v0.5.4 archive and
checks its SHA-256. For offline checker use, point `FIZZBEE_ARCHIVE` at a local
copy of the same archive.
[Prerequisites and offline setup](../../docs/development/verification.md#fizzbee-prerequisites-and-offline-setup)
and [FizzBee v0.5.4 release](https://github.com/fizzbee-io/fizzbee/releases/tag/v0.5.4).

```bash
cargo xtask verify --group fizzbee
```

This is also the command run by the **FizzBee model checks** pull-request job.
After the checker-output fixtures, look for these result lines.

```text
alert-acknowledgement: PASS (10 reachable witnesses)
durable-replay-lease-fencing: PASS (2 reachable witnesses)
fizzbee: passed
```

- A **safety failure** identifies an `always` or `transition` assertion that
  failed on an explored path. Inspect the reported assertion and the steps
  leading to the invalid state or change.
- A **missing witness declaration** means the runner expected a named
  `exists` assertion and could not find it in the parsed model. One example
  is `Missing witness declaration: StaleARejectedBeforeBCommits.`
- An **unreachable witness** means the declared condition was never reached
  during exploration. Look for `Expected states never reached` or missing
  reachability evidence. Start by tracing the choices, guards and action
  budget needed to reach it.

FizzBee v0.5.4 can return exit code zero even when it reports an unreachable
witness. The FleetIQ runner requires explicit checker success and checks for
failure diagnostics. It also checks the witness names in the parsed model and
requires a positive boolean at a yield node for each name. The complete graph
must match the checker’s reported valid node and unique state counts.
[Runner](../xtask/src/verification/fizzbee.rs) and
[evidence checks](../xtask/src/verification/fizzbee/evidence.rs).

## Exact-version alert acknowledgement

Open the [alert model](alert-acknowledgement/alert_acknowledgement.fizz).
Its constants bound the example to two tenants, two operators and one fixed
rule revision per tenant. The phase version tracks progress through that
revision's observed alert transitions. Versions 1 and 2 are open (pending and
firing), and version 3 is resolved. `receipt_key` therefore only needs tenant
and phase version. In PostgreSQL, the key also includes the rule and its
revision. `grant_key` pairs a tenant with the operator whose authority is checked.
[Exact-version acknowledgement decision](../../docs/adr/0133-acknowledge-exact-alert-versions.md).

Read the `AlertService` role from top to bottom.

1. The role's `Init` gives each tenant version 0 (unobserved), no receipts and
   no notification intents. Both operators can acknowledge in `tenant-a`.
   Only `operator-b` can acknowledge in `tenant-b`. The `observation` tuple
   starts at `("init",)`. It records the latest action and selected details
   so assertions can inspect the action's response after its local variables
   are gone.
2. `Publish` selects a tenant and advances one version. Publishing firing
   or resolved appends a notification intent for that version. This gives
   the checker notification state to compare across acknowledgement attempts.
3. `Acknowledge` selects a tenant, actor and requested version. The grant
   determines whether a receipt can be returned. Even the original author
   gets `(403, None)` once their grant is revoked. With a grant, a first
   acknowledgement of the current open version stores `(actor, time)`
   and returns `200` with that receipt. The original author can retry an
   existing receipt after the phase advances or resolves and get the same
   `200` and receipt. Other authorized requests return `(409, None)`.
   The symbolic time is one plus the number of receipts already stored
   for that tenant. It gives each new receipt a tenant-local recording
   order and lets a retry show that it kept the first value. The database
   supplies the real receipt timestamp.
4. `Read` gets the current version and its exact receipt. It builds a
   history slot for every published version, with `None` where no receipt
   exists. The read observation records the selected tenant, version,
   current receipt and history.
5. `Revoke` requires a grant that is still active, then clears it. The
   receipt remains available as historical evidence.

The top-level `Init` below the role constructs the single `service` that
holds both tenants' state. The assertions then read that instance.

### Predict the pending-to-firing read

Start in the initialized state and choose `tenant-a` for all four steps. Follow `Publish`,
`Acknowledge` by `operator-a` for v1, `Publish`, and `Read`. Which receipt
should be current, and which versions have a receipt in history?

1. The first `Publish` gives pending v1. The acknowledgement records
   `("operator-a", 1)` under `"tenant-a:1"` and returns it with `200`.
2. The second `Publish` gives firing v2 and adds intent for v2. Reading now
   returns version 2, current receipt `None`, and history
   `[("operator-a", 1), None]`. The v1 receipt belongs in history and v2
   needs its own acknowledgement.

### Alert safety assertions

| Assertion | Regression it catches |
| --- | --- |
| `ReceiptsIdentifyAnObservedOpenVersion` | A receipt has an unknown tenant or author, or belongs to a future or resolved version. |
| `ReceiptsAreImmutable` | An action deletes a receipt or overwrites its author or symbolic time. |
| `ExactAcknowledgementOutcome` | An acknowledgement returns the wrong status or receipt, inserts under the wrong key, or changes phase version, intents or grants. An action other than acknowledgement changes receipts. |
| `ReadsReferenceTheirExactVersions` | A read reports the wrong current version, omits history slots, or attaches a receipt to the wrong version. |

### Alert witnesses

Each row starts in the initialized state and lists one sequence the model can explore.
`Publish`, `Read`, `Ack(actor, version)` and `Revoke(actor)` below use
`tenant-a` unless another tenant is shown. Parentheses identify choices for
the trace, such as the actor and version selected by `oneof`.

| Witness | Action sequence and observation |
| --- | --- |
| `PendingReceiptVisibleOnlyInHistoryWhenFiring` | `Publish` → `Ack(operator-a, 1)` → `Publish` → `Read`. The v2 read has no current receipt and its first history slot holds the v1 receipt. |
| `OriginalAuthorRetriesPendingWhileFiring` | `Publish` → `Ack(operator-a, 1)` → `Publish` → `Ack(operator-a, 1)`. Firing v2 is current and the retry returns `200` with the original v1 receipt. |
| `LaterVersionHasItsOwnReceipt` | `Publish` → `Ack(operator-a, 1)` → `Publish` → `Ack(operator-a, 2)`. The two receipts coexist with symbolic times 1 and 2. |
| `OriginalAuthorRetriesAfterResolution` | `Publish` twice → `Ack(operator-a, 2)` → `Publish` → `Ack(operator-a, 2)`. Resolved v3 is current and the retry returns `200` with the original firing receipt. |
| `OriginalAuthorDeniedAfterRevocation` | `Publish` → `Ack(operator-a, 1)` → `Revoke(operator-a)` → `Ack(operator-a, 1)`. The retry returns `403` with no receipt in the response. The stored receipt still names `operator-a`. |
| `CompetingAuthorConflicts` | `Publish` → `Ack(operator-a, 1)` → `Ack(operator-b, 1)`. The second operator gets `409` with no receipt and the first author's receipt remains. |
| `TenantReceiptsAreIndependent` | In `tenant-a`, `Publish` → `Ack(operator-a, 1)`. Then in `tenant-b`, `Publish` → `Ack(operator-b, 1)`. Each tenant has its own v1 receipt with a distinct author and its own time 1. |
| `CrossTenantWithoutGrantDenied` | In `tenant-b`, `Publish` → `Ack(operator-a, 1)`. The actor's grant in `tenant-a` stays active and the request in `tenant-b` returns `403`. |
| `UnobservedConflicts` | `Ack(operator-a, 1)`. The tenant is still at v0 and the authorized request returns `409`. |
| `ResolvedVersionConflicts` | `Publish` three times → `Ack(operator-a, 3)`. The tenant is at resolved v3 and the authorized request returns `409`. |

### Alert PostgreSQL coverage

The model explores whole publish, acknowledge and revoke actions in different
orders. Native tests exercise the implementation's authorization, locking,
transaction and audit boundaries. The PostgreSQL-backed conformance test
`pending_receipt_stays_in_history_as_firing_gets_its_own_receipt` follows the
pending-to-firing case through the HTTP endpoints.
[Alert acknowledgement conformance tests](../../crates/server/src/alert_acknowledgement/tests/conformance.rs).

For concurrent writes, see `acknowledgement_resolve_race_serializes_at_the_checkpoint`
and `same_author_retries_and_different_actor_races_have_one_original_receipt`.
For rollback, see `failed_audit_insert_rolls_back_and_retry_preserves_open_state`.
[PostgreSQL-backed alert acknowledgement tests](../../crates/server/src/alert_acknowledgement/tests.rs).

## Durable replay lease fencing

Open the [replay model](durable-replay-lease-fencing/durable_replay_lease_fencing.fizz).
The constants describe one tenant, one accepted message and one pending turn
in a replay session. A lease gives a worker temporary authority to complete
the turn. Its generation is a number that increases when the turn is
reclaimed. The worker submits its original generation with its result so
completion can tell whether it still owns the turn. Both workers propose
the same successor state bytes and ordered outputs because they replay the
same work. Even a candidate identical to B's commit must be rejected when
it comes with A's older generation.
[Durable stateful replay decision](../../docs/adr/0115-persist-fenced-stateful-protocol-replay.md).

The `durable_snapshot` helper collects four fields. They represent one
completion's durable effects and must agree on which result committed.

| Field | Durable effect |
| --- | --- |
| `checkpoint` | Records the completed turn sequence and successor state where replay resumes. |
| `decoded_marker` | Records that the message was decoded and how many observations it produced. |
| `observations` | Preserves output content and order as index and value pairs. |
| `completion_receipt` | Identifies the accepted completion by lease generation and successor state. |

Checking all four fields catches partial writes such as a new checkpoint
with missing observations, or a stale receipt paired with B's exact output.

Read the `ReplayTurn` role in source order.

1. The role's `Init` starts with generation 0 and no lease expiry recorded.
   The snapshot is pending, with checkpoint sequence 0, empty state and
   observations, and no marker or completion receipt. `results` and
   `a_attempted_after_b_commit` record model observations about attempts
   outside the durable result.
2. `ClaimA` requires generation 0 and sets generation 1.
3. `ExpireA` explicitly marks A's generation-1 lease expired. The model
   represents expiry as an action so it can explore that event without a
   clock or a wait.
4. `ReclaimB` requires that expiry and sets generation 2. A can still
   submit its candidate but its generation is stale.
5. `Complete` is enabled after B's reclaim. It chooses the submitted
   generation with `oneof` and allows one attempt per generation. It
   records for A whether B already committed, and accepts only when the
   submitted generation matches the current one. B writes all four durable
   fields in the same atomic action. A records rejection while leaving
   the durable snapshot as it found it.

The top-level `Init` constructs the one `turn` used by the assertions.

### Replay safety assertions

| Assertion | Regression it catches |
| --- | --- |
| `StaleCompletionPreservesDurableSnapshot` | The transition recording A's first attempt accepts generation 1 or changes any part of the durable snapshot, before or after B commits. |
| `BCommitsTheExactDurableResult` | Durable effects appear before B completes, or B reports the wrong outcome or leaves an incomplete or incorrect result. |

### Predict both replay witness traces

Start in the initialized state and follow `ClaimA` → `ExpireA` → `ReclaimB`. Now choose one
`Complete` for each generation. For both orderings, predict what A returns
and compare the durable snapshot immediately before and after A's attempt.

The pending snapshot is `((0, ()), None, (), None)`. B accepts and produces
`((1, (1,)), 2, ((0, 42), (1, 7)), (2, (1,)))`. In order, those values
are checkpoint (sequence and state), decoded marker (output count), ordered
observations (index and value pairs), and completion receipt (generation
and state).

| Witness | Action sequence and observation |
| --- | --- |
| `StaleARejectedBeforeBCommits` | After `ClaimA` → `ExpireA` → `ReclaimB`, choose `Complete(1)` → `Complete(2)`. A returns `False` and leaves the pending snapshot intact. B returns `True` and commits the exact result. The attempt-order flag is `False`. |
| `StaleARejectedAfterBCommits` | After `ClaimA` → `ExpireA` → `ReclaimB`, choose `Complete(2)` → `Complete(1)`. B returns `True` and commits the exact result. A returns `False` and leaves that committed snapshot intact. The attempt-order flag is `True`. |

### Replay PostgreSQL coverage

Both models check bounded abstractions. The database owns real lease
deadlines, row locks, transactional visibility and rollback. In replay,
`stale_replay_completion_preserves_durable_result_before_reclaimed_worker_commits`
checks the pending snapshot around A's stale attempt.
`checkpoint_failure_rolls_back_all_outputs_and_allows_exact_recovery`
injects a failure during completion.
[PostgreSQL replay tests](../../crates/postgres/tests/replay.rs).

The lock-first tests hold A's completion across lease expiry and show that
recovery skips a locked turn. They also show that B can reclaim and complete
after A's transaction rolls back.
[PostgreSQL replay locking and rollback tests](../../crates/postgres/tests/replay/lock_first.rs).
