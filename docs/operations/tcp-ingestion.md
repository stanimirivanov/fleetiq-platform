# Bounded TCP ingestion

## TL;DR

Run the explicit Linux `ingest-tcp` process only for a trusted identifier-routing
channel. It accepts registered devices, persists frames and decoded results, and
releases replies at their declared stage. It provides no device authentication or
TLS. D06 and full-profile qualification remain deferred.

## Prerequisites

1. Apply the reviewed migrations with the separate migration command; this
   process only checks schema. See [runtime and migrations](runtime-and-migrations.md).
2. [Store and admit](protocol-package-admission.md) the exact immutable identity-v1
   component. Teltonika and custom identity-v1 packages are supported. Keep the
   admission, live and replay sibling executors from the same immutable image.
3. [Register the communication device](metadata-registration.md), its external
   identifier and exact [device/channel route](protocol-route-commissioning.md).
   The identifier kind/value must match the component's initial claim. Configure
   an identifier authority where the registered identifier requires one.
4. Restrict ingress and database privileges for this isolated channel. An IMEI or
   serial number is a public routing value, not proof of device possession.

## Configuration

Provide environment values through the deployment's private configuration;
never commit database credentials. Values are not printed by configuration errors.

| Variable | Value |
| --- | --- |
| `DATABASE_URL` | PostgreSQL connection for the reviewed migrated installation |
| `FLEETIQ_TCP_IDENTITY_POLICY` | Explicit opt-in: `registered-identifiers` |
| `FLEETIQ_TCP_TENANT_ID` | Exact active tenant |
| `FLEETIQ_TCP_CHANNEL_ID` | Exact commissioned channel |
| `FLEETIQ_TCP_PACKAGE_ID` | Exact admitted immutable package ID |
| `FLEETIQ_TCP_PACKAGE_VERSION` | Exact package version |
| `FLEETIQ_TCP_IDENTIFIER_AUTHORITY` | Optional exact external identifier authority |
| `FLEETIQ_TCP_BIND_ADDRESS` | IP and port; default `127.0.0.1:55027` |

On Linux, from an installed directory containing the fixed sibling executors:

```sh
fleetiq-server ingest-tcp
```

For local Compose, first start and commission the development database/API, set
all channel variables above, then start the optional profile:

```sh
docker compose -f deploy/local/compose.yaml --profile tcp up --build tcp-ingestion
```

The service binds container `0.0.0.0:55027` and publishes only host loopback
`55027`; `FLEETIQ_TCP_PORT` changes the host port. The optional authority must be
passed explicitly when needed, for example with a local Compose override. The
image's HTTP healthcheck is disabled for this process mode. Missing configuration,
unsupported OS, missing executor, schema mismatch or ineligible bootstrap fails
closed before a listener is opened. There is no migration-on-start behavior.

## Runtime limits

| Resource | Limit |
| --- | --- |
| Active sockets / sockets per peer IP | 8 / 2 |
| Isolated child processes | 1; other bounded connections wait |
| Unread input / lifetime received input | 64 KiB / 1 MiB |
| Committed frames / framing polls | 256 / 512 per connection |
| Read idle / reply write / complete turn | 15 s / 2 s / 25 s |
| Connection lifetime / child deadline | 300 s / 15 s |
| State / decoded outputs | 16 KiB / 1200 per frame |
| Reply count / per reply / total | 16 / 4 KiB / 16 KiB per frame |

The existing child CPU, address-space, fuel and guest-memory ceilings apply.
These are functional safety bounds, not a measured production throughput claim.
Idle TCP keepalives do not replace protocol bytes. Long-lived devices must be
able to reconnect within this initial conservative policy.

## Acceptance, replies and recovery

- Fragmentation and coalescing preserve complete frame prefixes and ordered turns.
  Identity is resolved only from the first processed frame under host scope.
- Current admission/route checks surround execution. A retired route, changed
  identifier or suspended tenant prevents the next turn; failures close that socket.
- The parent validates the complete output/state/reply proposal before effects.
  Processing-only replies retain their weaker contract. Raw-durability replies
  wait for confirmed atomic raw/work acceptance, and cannot overtake earlier replies.
- An ACK gated on raw acceptance proves recoverable bytes, not successful decoded
  or semantic processing. Failed checkpoint completion leaves pending work.
- A fenced exact claim commits decoded results and successor checkpoint together.
  A competing recovery worker may claim first; the live socket then closes safely.
- Any failed/uncertain storage, reply, deadline or cancellation terminates the
  session. Use the [replay worker](protocol-replay.md) to recover accepted inputs;
  recovery never sends old ACKs. Keep its exact immutable execution fingerprint.
- A reconnect gets a new random session identity. Repeated wire bytes can produce
  distinct accepted facts. No cross-connection byte-based deduplication is promised.

Send SIGTERM/SIGINT to stop admission and close active sockets. The process drains
child kill/reap before closing storage. A killed process can leave accepted pending
work; preserve that database and the exact runtime needed for recovery. Never
remove a poison row or reconstruct old input manually to force a retry.

## Verification

The Rust gate covers application ordering/failure/cancellation, real TCP with
PostgreSQL, exact-claim contention, slow peers, overload, reconnect, shutdown and
source-built Teltonika framing/state/reply stages. Linux CI additionally executes
the real live child under process limits. Image policy checks require that child
in the production runtime. Operator diagnostics and bounded-load measurements are
the next separate product slice; no hardware or deployed-production claim is made.

See [ADR 0116](../adr/0116-accept-bounded-durable-tcp-sessions.md) for ownership
and consistency boundaries.

## FleetIQ TCP rc.3 synthetic control sessions

Run `fleetiq-server bench-tcp` only on an isolated Linux test host with a
private synthetic database. This separate process is off by default. It binds
one loopback address and speaks plaintext. Anyone with local access can claim
an identifier. Never forward the port or supply production credentials.

Apply migrations through 0090 separately. Install the matching admission
worker. Use `record_commissioning` to admit the record-v1 release, select it
for a synthetic communication device and channel, and grant the exact HELLO
ID for that revision. Configure one registration per process. All competing listeners must share the same database.

| Required variable | Value |
|---|---|
| `DATABASE_URL` | Private migrated test database |
| `FLEETIQ_BENCH_PROFILE` | `isolated-test` for controls or `isolated-raw` for controls and TELEMETRY, `isolated-records` to add EVENT and snapshots, or `isolated-catalogue` to interpret synthetic CAN |
| `FLEETIQ_BENCH_BIND` | Explicit loopback socket such as `127.0.0.1:55028` |
| `FLEETIQ_BENCH_TENANT` | Registered tenant ID |
| `FLEETIQ_BENCH_DEVICE` | Communication device asset ID |
| `FLEETIQ_BENCH_CHANNEL` | Dedicated record channel ID |
| `FLEETIQ_BENCH_REVISION` | Positive granted selection revision |

Each valid HELLO checks the entire ID against the configured scope, current
grant and pinned reader. The last committed authorized HELLO replaces the active
socket across processes and channels. Denied attempts leave the owner intact.
A refused WELCOME ends the attempt. After acceptance, PING echoes the four
token bytes in PONG. Unsupported data, version changes and illegal exchanges
close the socket. Neither profile runs commands or falls back to Codec 8/8E.

Use a data profile only with verified synthetic history from the original
queue onward. A boot before the first confirmed boundary uses period zero.
Never use a partial restore. Build the matching worker with
`cargo build --locked -p fleetiq-protocol-wasm --bin fleetiq-protocol-record`
and place it beside the server before running the socket tests.

The host preflights every identity. Exact repeats use stored dispositions.
New copies require agreement with the isolated record-v1 worker. One worker
slot per process bounds execution. Busy or failed execution withholds new
receipts. Each item has a 20-second settlement limit. A successful commit
preserves the original body, including every unknown CAN sample, with the
route revision and reader execution pin in the required pending interpretation.
Only `isolated-catalogue` can select an interpretation and update bench alarm state. Permanent content
errors require a quarantine alert. The receiver rechecks ownership before
writing each single-item receipt. Disable selection before rollback and keep
the ledger, pending work, alerts and queue history together.

In `isolated-records`, queue 0 has independent reset history. The host checks
all six event types and the six standard alarm scopes. An accepted event has
one immutable body and one pinned pending interpretation, including when a
clearance arrives before its activation. Pair by device and original activation
boot and sequence. A reset can make a numerically larger sequence earlier.
A quarantine has an alert and no interpretation work. The receipt covers
`F1 02 11` followed by the exact event body and releases only that copy.

Keep capture loss, prequeue loss and allocated drops separate. Retain the
reported interval, count, source and clock. A zero count means unknown.
A sparse range does not prove that every position was lost. Do not sum
overlaps, count deliberate sampling as loss or treat a report as proof of
custody for a referenced record. Event records do not update the synthetic CAN signal.

The process limits itself to eight concurrent connections,
two database connections and 1,280 buffered input bytes per session. Assembly
expires 30 seconds from the first byte, even with subsequent fragments.
Idle reads allow 180 seconds for a peer to send its 120-second probe.
Authorization has ten seconds and a write has five, subject to assembly
expiry. All deadlines use monotonic time.

Run `cargo test --locked -p fleetiq-server --lib bench_tcp` for loopback
checks against the [rc.3 vectors](../../contracts/fleetiq-tcp/v2/README.md).
Stop with SIGINT or SIGTERM before changing grants or rolling back. Shutdown
drops active sockets. Leave the mode off to disable it. The original
`ingest-tcp` command and its configuration are independent.

### Connection snapshots and diagnostic evidence

Stop bench listeners before applying migrations 0093 and 0094. The new
tables and views take brief dependency locks without a backfill or rewrite.
Rebuild and admit the matching record reader before selecting the new listener.
In addition to existing custody grants, the listener needs SELECT on the
snapshot history, queue periods and boundaries, and INSERT on snapshot
history and diagnostic evidence. Keep this on an isolated fixture database.

In `isolated-records` and `isolated-catalogue`, METADATA and STATUS each
carry one bounded item. Framing errors terminate the stream. Invalid
bodies, stale reports, conflicts and busy readers leave earlier evidence
intact. Neither packet earns a receipt. The first accepted pair of boot
and connection counters on a socket must exceed the preceding socket's
pair. A socket keeps that pair. Each type advances its own revision.

Filter every read by tenant and device. Use `ingestion.tcp_snapshots`
for accepted bodies and last-known facts. Use
`ingestion.tcp_current_snapshots` for current observations. The latter
selects only the active generation and current route. It loses both types
on release or replacement. Never use a query result as authority for a
command. Recheck socket ownership, authorization and capability dependencies
when deciding to send. Health, pressure, server observation time, reported
uptime and clock age cannot establish reachability or anchor another clock.

The facts object replaces one whole type. Missing descriptors are unknown.
CAN descriptors are keyed by bus. Limits retain the exact descriptor bytes
by bus and format, including opaque future formats. Sampler occupancy and
pressure masks are independent of capacity and loss. A pressure bit is
meaningful only inside its reported known mask. Read the alarm inventory,
completeness and EVENT next position from the same observation. A partial
inventory cannot establish clearance. A device must omit bounds under reset
hold. FleetIQ additionally masks a known unresolved refusal or changed
numbering period for the affected queue. An omitted bound establishes no gap.

The catalogue profile stores original I/O order, raw bytes and quality in
`ingestion.tcp_diagnostics` with the accepted record. A valid measurement
has an exact integer string before dictionary scaling. Opaque and unusable
entries have no numeric value. Historical diagnostics cannot refresh STATUS.
For rollback, disable selection and retain history, ownership generations,
reset decisions and raw evidence together.

### Device alarm history and clock evidence

For private bench databases start from the published chain through 0087
(delegated logins). Unpublished TCP migrations now occupy 0088–0094.
Do not apply these over an earlier synthetic chain with colliding numbers.
Retain the original database and replay fixtures into a fresh database.
Migrations 0095 and 0096 add read-only projections without rewriting history.
Stop older processes before migrating and disable readers before rollback.

Scope each query by tenant and device. Use one database snapshot for related
reads. These views replay committed work on demand, even after a restart.
They do not consume work, update live telemetry, enqueue notifications or
emit commands or receipts. Repeated wire deliveries still receive their
original custody outcome. Keep equipment thresholds in `tcp_bench_alarm`
separate from device reports.

- `ingestion.tcp_alarm_transitions` retains each accepted report by copy ID.
  Join `ingestion.tcp_record_times` on tenant, device and copy ID.
- `ingestion.tcp_device_alarms` pairs by original activation boot and sequence.
  Inspect `pairing_conflict` before using the descriptor. A conflicting clear
  cannot close the activation. An unmatched clear remains evidence. A valid
  match stays cleared even when the activation arrives later.
- An active observation can come from STATUS. Only a complete inventory
  with a safe EVENT boundary can establish absence by omission. It covers
  earlier periods and sequences strictly below the boundary in its period.
  Absent means observed missing, never a synthesized clearance. A partial
  list adds positive observations only. An unbounded list cannot order
  missing entries against delayed reports. Inspect the original snapshots
  for uncertainty. Last supported state does not establish reachability.
- `ingestion.tcp_clock_witnesses` exposes the clock source, age in seconds,
  original UTC and uptime. Unknown age remains null. Historical record
  base UTC stays unknown for uptime without a unique same-boot offset
  or outside the unsigned 64-bit range. Preserve first arrival separately.
  Apply sample offsets before interpreting individual CAN observations.
  Never infer time from STATUS or use corrections to renew freshness.

### Synthetic interpretation

Migration 0090 creates empty tables and views with brief foreign key locks.
Stop older test listeners before applying it. Use a private database with
complete history. The [fixture assignment](../../crates/server/tests/tcp_owner/assignment.sql)
shows the tenant, device, channel and route revision needed for the bench.
Only the latest assignment for that exact route applies. It defines one UTC
window, inclusive at the start and exclusive at the end. Each new assignment
replaces that entire window for future evaluations. An absent binding, uptime
without a UTC mapping or an uncertainty interval crossing a boundary leaves
the sample unresolved. Never substitute arrival time.

The synthetic property is the level of slot 1 on CAN0. It uses standard
classical identifier `0x301`, eight data bytes and the first unsigned
big-endian 16-bit word. Catalogue 1 uses whole units and catalogue 2 uses
half units. Evidence uses integer half units. A level of 4,000 units or more
is active. Other frames keep their ordinal, original byte range, clock,
configuration reference and quality. This fixture has no catalogue importer,
customer mappings or live delivery.

Read revision one from `ingestion.tcp_decode_revisions` for the first result.
For an as-of read, restrict by tenant, device and copy, filter recorded time
through the cutoff and take the highest revision. The latest view
`ingestion.tcp_latest_decode` selects the current approved revision per copy.
The alarm view uses the latest decoded capture, with copy ID breaking ties.
All readers must filter by tenant and device. An empty result never clears
an alarm. The application stores publication work in the same commit.

An approved fixture correction uses a fresh prepared plan and
`correct_bench` with the expected predecessor. On stale state, prepare again
from the original evidence. Never resend a live alarm or a receipt for a
correction. Replaying a device packet returns the original disposition.
Disable selection before rollback. Retain the ledger, assignments, revision
history and unpublished work together.

### Publishing bench observations

Stop older bench processes before applying migrations 0091 and 0092. They
take brief foreign key locks and add empty ledgers without rewriting data.
Keep this profile on a private fixture database. Configure the listener and
[semantic worker](semantic-worker.md) with
`FLEETIQ_BENCH_PROFILE=isolated-catalogue`. Run the usual
[current state worker](current-property-state.md) for latest values.
Other profiles do not start TCP publication.

Commission the `can0` endpoint and bind `bench.level` to a unitless decimal
property before enabling publication. The [HTTP test fixture](../../crates/server/src/property_history/tests/tcp.sql)
shows one binding. The worker uses one locked revision per turn, including
existing revisions and terminal empty results. The immutable revision owns
the signal values. A later assignment cannot change them. The original
reader and receipt timestamp come from the pending interpretation. The
message key `tcp-bench-<copy>-<revision>` identifies the retained body and
approved decode. Reserve that prefix for this fixture. A key collision
aborts publication. Investigate the existing evidence before restarting.

The accepted-message mirror, result, decoded outputs, semantic work and
progress commit together. The publisher has no reply channel. Retry after
an interruption. A completed revision cannot publish again. For each
authorized history source, look up its tenant and message in
`ingestion.tcp_signal_projections`. The array at `output_index + 1` gives
the original zero-based frame ordinal, even when unknown frames precede
the signal. Restrict all evidence reads by tenant and device. An empty
array is terminal for that revision. Only a separate approved correction
can add another result. History retains prior interpretations.

A delayed CLOCK_ANCHOR gives one derived time per matching device, tenant,
boot, uptime sample and anchor in `ingestion.tcp_bench_anchored_samples`.
Keep competing anchors distinct. Derived times do not revise custody or
automatically promote uncertain samples to properties. Earlier event bodies
remain available without an anchor backfill.

In addition to existing worker privileges, allow reading the TCP evidence,
row locking on decode revisions, and inserting the mirror, decoded results,
observations and progress. Allow the listener to insert anchors. The
semantic enqueue trigger requires its usual grants. Stop both processes and
disable the profile before rollback. Preserve original bytes, progress,
anchor pairs, semantic work and history together.

### Session ownership and recovery

Stop all older bench processes before applying 0088. The migration adds
one initially empty table and briefly locks the grants table for a foreign
key. No backfill is needed. Never mix the earlier local-only owner check
with the database-backed listener. To roll back, stop the listeners and
keep the ownership rows and their generation counters.

PostgreSQL serializes claims by tenant and canonical device. A successful
claim increments that pair's generation even after a crash or ordinary
disconnect. Only that generation can retire itself. A superseded socket
loses authority immediately. Its next attempted reply fails closed, or the
idle deadline reclaims it. Shutdown allows four seconds for cleanup.
A crash or lost commit confirmation can leave an active row without a
socket. Reconnect with a fresh HELLO. Never restore an earlier owner.

The [owner adapter](../../crates/postgres/src/ingestion/tcp_owner.rs)
rechecks registration, current revision, grant, admission and generation
under shared locks. Use the owner's custody handle for record settlement.
The offline constructor cannot write after a device's first claim. For
other trusted effects, perform the mutation in the transaction returned by
`guard`. Bind every pending attempt and temporary stage to that same owner.
A replacement cannot inherit either. Discard stale work. Only committed
copy evidence can survive for exact replay. Check authority again before
each outbound decision, including receipt and reset replies. Wait for
socket readiness outside the transaction and recheck each partial write.
The bench also handles queue reset controls after an accepting WELCOME.

Run `cargo test --locked -p fleetiq-server --test tcp_owner` on Linux with
a private test database. Two separate processes race on real loopback
sockets. The test also checks revocation, stale traffic and bounded shutdown.

### Queue numbering and recovery

Stop old bench writers before 0089. The empty decision ledger adds a brief
registration lock and a view over confirmed TCP and MQTT boundaries. No
backfill runs. On rollback disable selection and retain all decisions,
record copies, disputes and MQTT evidence. Restore consistent history before
enabling writes. An empty replacement database cannot prove continuity.

[The reset adapter](../../crates/postgres/src/ingestion/tcp_owner/reset.rs)
serializes with custody and MQTT on the tenant and device. An exact repeat
confirms the existing boundary, including the first compatible TCP binding
of an MQTT reset. New periods must follow every attributed creating boot
in the affected queue. A superseded or conflicting request leaves the
period intact. Unknown commit or unavailable history yields no ACK.
Reconnect and repeat the original ten bytes after an uncertain result.

The peer holds only the affected queue until the active socket returns
CONFIRMED for all ten pending bytes. Ignore retired attempts. Reconcile
refusals before retrying. No reset releases a record. Reboot or upgrade
alone never creates a period, even for an empty, previously numbered
queue. Keep INITIALIZE for first use. A failed read requires recovery.

The [reset tests](../../crates/server/tests/tcp_owner/reset.rs) cover
the synthetic receiver side of the [rc.3 reset scenarios](../../contracts/fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3/vectors/reset.json).
Run the server test target above and the server library test
`mqtt_first_binds_original_boundary_on_tcp_upgrade`. Verify device-side
hold persistence and physical storage separately.
