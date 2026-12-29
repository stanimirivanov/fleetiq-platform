# Operational work diagnostics

## TL;DR

GET /api/v1/tenants/{tenant_id}/work-diagnostics requires exact operations.read.
The response describes bounded samples, never total backlog, worker health or
receiver delivery. Delegate this tenth action explicitly after migrating through
0050 and updating strict baseline.27 clients. No existing actor gains access.

## Meaning and bounds

One read-only repeatable database view samples at most 64 identities per family,
plus a sentinel for truncated coverage. Four observations always appear, including
empty families. Counts describe only those observations. The oldest sampled
eligible timestamp is a receipt, finalized-window, next-evaluation processing or
notification-due time, depending on family. It is not a global oldest or a health
threshold. Milliseconds are exact decimal strings, including nullable oldest time.

- Replay excludes completed positions; reports active lease, poison/expired final
  attempt, incompatible execution policy or predecessor blocking and eligibility.
- Calculator excludes done positions; reports active lease, retained/expired final
  attempt, inactive configuration selection and eligibility.
- Alert evaluation samples selected rule heads, then uses the same next-evidence
  selector as the worker. A rule contributes at most one eligible input. There is
  no durable per-rule lease/failure record; idle does not mean the worker is healthy.
- Notification samples retained destination/incident positions; reports leases,
  deferred refresh/backoff, exhaustion and eligibility. A newer terminal successor
  rearms an exhausted target just as in the worker. Completed reconciliation
  positions are excluded before the 64-position sample and truncation sentinel.
  Failures come first, followed by eligible work, then leased, blocked and deferred
  positions together. Identity order breaks ties within each priority. Thus retained
  completion history and backoff cannot hide failures or due work. Endpoint digests
  and configuration are omitted.

max_attempts is the highest attempt count in the sample, not a sum. Failure
categories are closed: attempts_exhausted, transport, rejected, response_limit and
invalid_payload. Earlier replay/calculator stores do not retain exception reasons;
no reason is invented. Early poison may have an empty failure-category list; it
is not labelled attempts_exhausted until its attempt budget is spent. notification_seeding and worker_liveness are always
not_observed: absence of seeded positions cannot prove no notification demand.
Truncation concerns positions/rules, not all future evidence behind a selected rule.

The statement deadline is two seconds and the HTTP storage turn is five seconds.
Tenant-first prefix indexes bound replay, calculator and rule sample discovery.
Notification classification and priority selection examine tenant-local retained
positions before limiting output. Their cost grows with retained history, as does
the existing alert selector. Both can hit the statement deadline. Timeouts produce a redacted
500 problem, not a partial success. Qualify installed volume/skew before rollout.
No query parameter, raw payload, telemetry value, URL, key or log expansion is
provided. Reads never claim, retry, release, acknowledge or modify work.

## Authority, compatibility and operation

operations.read is independent of metadata/telemetry/protocol/analytics/alerts
access and implies no recovery or management. Existing grant administration and
operator discovery expose it; tenant/actor activity and current grants are checked
before discovery. Existing asset ingestion diagnostics retain protocol.manage;
use that device-specific route for bounded frame/source evidence when authorized.
Both APIs use no-store and separate browser/workload authentication modes.

Runtime roles require SELECT on these queues, source schedules/selected rules,
replay sessions/accepted receipts and alert selector sources. Migration 0050 adds
indexes and extends action checks. Index builds scan retained tables and may block
writes; review maintenance timing against installed data. Stop using/revoke the
new capability to roll back reads while retaining source state. A compatible
forward binary is required for the new ledger/action vocabulary. See
[ADR 0135](../adr/0135-read-bounded-operational-work-evidence.md) and the
[notification sampling amendment](../adr/0137-prioritize-actionable-notification-diagnostics.md).

Use [audited recovery](work-recovery.md) for independent operations.manage commands.
Paused eligible positions are blocked; max_attempts is per cycle, not the fence.
PR19 owns the operational UI. These samples do not
replace installed worker/router qualification or production monitoring.

## Protocol replay attempts

Use `GET /api/v1/tenants/{tenant_id}/work-diagnostics/replay-attempts?message_id=frame%2F01`
with a single encoded accepted message ID. The server requires current
`operations.read` in that tenant before lookup and rechecks the same actor
before releasing the result. A missing replay input returns 404. A retained input
with no recorded claims returns an empty list. This includes legacy work.

The newest generation comes first. The server reads at most 17 attempts and
returns up to 16. The extra row sets `truncated`. Each recorded generation is an
actual claim. Audited recovery can skip generation numbers. The summary retry
budget can reset independently of this history.

- `postgresql_unix_ms` records the database wall clock at claim and fenced
  settlement in Unix milliseconds. The interval includes scheduling and database
  work up to settlement. It excludes the final commit. A reversed or overflowing
  difference leaves `database_elapsed_ms` unknown.
- `monotonic_us` covers the executor call in one replay worker process, truncated
  to microseconds. A direct live settlement or pre-execution rejection has no
  executor measurement. Never subtract values across the two clocks.
- Only a committed completion or explicit quarantine closes a claim. A crash,
  deferred execution, expiry, automatic quarantine after exhaustion or ownership
  loss leaves the outcome and durations null. A worker that already passed
  [locked validation](../adr/0115-persist-fenced-stateful-protocol-replay.md)
  still owns the turn through commit even if the deadline passes while writing
  the checkpoint. A null outcome says nothing about
  liveness. Neither interval measures transport or gateway residence.

Apply migration 0077 before upgrading the writer, then enable clients of the
additive read. Grant the writer SELECT, INSERT and UPDATE on
`ingestion.replay_attempts` and the read role SELECT. A claim adds one insert
to its lease statement. A settlement adds one indexed update in its transaction.
Existing retained work is left untouched. Retain all attempts with their immutable
replay input, including unclosed rows across manual recovery cycles. The response
limit does not cap storage. Budget for repeated recovery and monitor table and
index growth. To roll back, withdraw reads first and keep the migrated table
and recorded evidence. Use a migration-compatible binary. Writers without this
instrumentation leave gaps that cannot be reconstructed.
