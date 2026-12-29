# Ingestion diagnostics and bounded-load qualification

## TL;DR

Read `GET /api/v1/tenants/{tenant_id}/assets/{asset_id}/ingestion-diagnostics`
with current tenant `protocol.manage`. It returns safe persisted evidence and a
bounded observed-source sample. Worker and connection liveness are unknown.
The measured TCP fixture records transport/storage results separately from
protocol execution; it does not establish a production capacity SLA.

## Operator procedure

1. Sign in using the configured HTTP authentication mode; select the tenant
   and a registered communication-device asset. Ordinary metadata grants do not
   grant protocol diagnostics authority.
2. Read the diagnostic endpoint. `404` means no such communication device in
   this authorized tenant. `200` with empty `frames` means no accepted messages
   were observed, not that the worker or device failed.
3. Inspect exact decoder package/version per frame. Check current registration/
   admission through the [package API](protocol-package-admission.md) and current
   channel configuration through [protocol routes](protocol-route-commissioning.md).
   Historical package provenance does not establish current eligibility.
4. Interpret processing evidence using the table below. Compare `received_at_ms`
   with `observed_at_ms` as receipt age only; do not label it processing duration.
5. Use discovered package/endpoint/signal tuples for source selection. Check all
   `coverage` flags; absence from this sample does not disprove device support.

| Evidence | Meaning | Next investigation |
|:--|:--|:--|
| `accepted` | Raw receipt, no completion/replay-work evidence | Check the accepting workflow; legacy accepted frames may not have replay work |
| `queued` | Replay work exists but was never claimed | Check recovery-worker configuration and compatibility; queue state alone does not prove a process failure |
| `leased` | Database lease was unexpired at the snapshot | Allow bounded processing; the claimant might nevertheless have stopped |
| `expired` | Lease expiry is at or before the database snapshot clock | Check [recovery](protocol-replay.md); expiry alone is not terminal poison |
| `poisoned` | Scheduler recorded terminal rejection or exhaustion | Investigate the exact package/release and recovery evidence before intervention |
| `decoded` | Exact completion marker exists without outstanding replay work | Zero observations is a valid successful result |

A decoded marker does not erase pending or poisoned replay evidence: legacy
result persistence can precede checkpoint processing. Diagnostic processing
state prioritizes outstanding/poisoned replay; `observation_count` independently
reports the existing decoded marker. It never converts that combination into
successful worker completion.

All success/error responses are `no-store`. Errors redact database details.
Neither worker heartbeat nor socket tracking is collected by this API;
`worker_liveness` and `connection_liveness` are always `not_observed`.
No traffic cannot distinguish idle, disconnected and never-connected devices.
No endpoint exposes raw payload, opaque state or telemetry values.

## Look up one accepted frame

When a reading falls outside the latest 64 receipts, use its original
device and accepted message ID. For example, the ID `frame/01` in the
synthetic tenant is encoded as a single query value.

```http
GET /api/v1/tenants/tenant-a/assets/device-a/ingestion-diagnostics/frame?message_id=frame%2F01
```

The server checks current `protocol.manage` before lookup and again
before returning the result. A tenant and message select at most one
accepted row. The registered device must also match. An unknown device,
unavailable frame or different device yields the same 404. There is no
per-frame deletion marker, so absence alone cannot establish retention
or delivery history.

Compare the returned package ID, version and host receipt time with the
reading before linking it. The original decoder may differ from today's
configuration. A null count means completion evidence is unavailable.
Zero means the decoder completed with no observations. The processing
state uses the same database clock and rules as recent diagnostics.

## MQTT adapter evidence

For the single-gateway pilot, append `/mqtt` to the diagnostic URL. Use the same
tenant and device with current `protocol.manage`. The `ingestion` object is the
original all-transport snapshot. The additional fields share its database clock
and transaction. The original route and both `not_observed` fields are unchanged.

1. Check `adapter`. Null means no observation. If `fresh` is false, treat current
   broker connectivity and readiness as unknown. Compare the database snapshot
   time `ingestion.observed_at_ms` with the adapter observation and its exclusive
   expiry, 60 seconds later. Future observations are also untrusted. A stored
   response cannot establish continuing readiness after expiry.
2. For fresh evidence, `connecting` records an attempt, `connected` records broker
   acknowledgement and `subscribed` records the exact subscription grant.
   `disconnected` closes the adapter attempt, including clean shutdown. A crash
   can leave the last state in place until expiry. Compare decimal `generation`
   values as integers within this tenant and device. A reconnect starts a new
   attempt and requires a new subscription grant. This counter is independent
   of route revisions and topic generations.
3. Match `mqtt_message_ids` to `ingestion.frames[].message_id`. These host IDs
   identify sampled durable MQTT receipts via origin records. An empty list
   can result from truncation. Check `processing` separately. For instance, a
   fresh subscription with an expired replay lease calls for a worker check.
   Neither a receipt nor replay progress refreshes the adapter observation.

Only the subscriber observes its own broker hop. A keepalive response on that
hop says nothing about a gateway connection. A Last Will is publisher-controlled
and can be delayed or absent. Neither can establish device or asset health.
There is no trusted broker-side publisher observer in this pilot. Do not infer
online or offline status, even after a clean adapter disconnect.

Before starting the new binaries, drain checked runtimes, apply migration 0061
and grant the HTTP reader SELECT on `ingestion.mqtt_subscriber_evidence` and
SELECT on columns `tenant_id` and `message_id` of `ingestion.mqtt_origins`.
Both routes share these reads. The snapshot performs one tenant/device key
lookup and checks origins for at most 65 receipts including the truncation
sentinel. Only sampled IDs are returned. No backfill is needed.
Follow the [adapter rollout](mqtt-ingestion.md#install-and-authorize) for writer
permissions. For recovery, fence writers and restore a matched application
and schema ledger. Retain the generation counter across restarts.

## Inspect CANRover recovery

Append `/canrover` to the device diagnostic URL for the
[synthetic FMS v1 pilot](../../contracts/mqtt/canrover/v1/README.md).
Use current tenant `protocol.manage`. The two existing resources keep
their own response formats. This read grants no command, telemetry,
or general operations access.

1. Check `adapter` as described above, using this response's
   `observed_at_ms`. A fresh disconnect or repeated connection attempts
   warrant checking the subscriber, broker, and subscription grants.
   Missing, expired, or future observations leave readiness unknown.
2. Check `status.queue_stuck_since_ms` separately. It is the host arrival
   that raised an outstanding `queue.stuck` alert. A Will or expiry
   preserves it until a report clears it. Null status means no applicable
   status was recorded. A null alert means none was outstanding at that
   report. `within_heartbeat_window` measures only the last status arrival
   against two heartbeat periods, excluding future arrivals and the expiry
   instant. `advanced` distinguishes progress from the initial snapshot.
   A retained first report, a Will, or a status superseded by newer boot
   metadata cannot establish current device state. Use the private
   [state reconciliation rules](protocol-route-commissioning.md#retained-device-state)
   for that decision. Telemetry freshness remains `not_observed`.
3. Match `record` by ring, creating boot, and sequence within this
   commissioned assignment. Never correlate across reassignments.
   `records.items` holds verified first acceptances among the eight newest
   raw log entries. `records.missing_events` counts entries in that window
   without matching event evidence. These consume sample slots and have
   no reported terminal outcome. Preserve the journal and reconcile the
   missing evidence before retrying. `records.truncated` reflects an older
   raw entry even if fewer than eight items appear. A first QoS 0 live copy can win
   acceptance but cannot earn a receipt or advance the device queue.
   Look for a later QoS 1 attempt under `receipts`. A true `recovery`
   marks a recovery envelope. For normal recovery, retain original identity
   and bytes. Stored recovery can only earn quarantine.
4. Inspect `quarantines` by arrival. Each has a durable operator alert.
   `unverified` damage has no terminal outcome or verified record.
   `first` and `stored` reserve a quarantine winner. A `repeat` preserves
   that outcome. A `conflict` quarantines the copy and leaves the original
   winner intact. Never count quarantine as successful ingestion.
5. For a sampled receipt, `latency_ms` runs from subscriber input through
   successful broker PUBACK of the application receipt. This monotonic
   interval includes any local queue wait. It excludes device delivery.
   The host attempts to log it only after successful subscriber settlement.
   Busy connections, denied authority, interruption, or a blocked write
   can leave timings absent. Match by position and outcome. Even equal
   arrival milliseconds cannot identify one of several conflicting copies.
   Never release device storage on this evidence.
6. Compare `checks` per ring. `epoch_boot` gives the reset floor, with zero
   for no reset. `oldest` and `next` describe the device window.
   `checked_until` is the exclusive reconciliation frontier. Missing checks
   or a lagging frontier need more eligible status progress. `open_drop`
   is the inclusive device range reported then. A final `records.items[].drop`
   supplies the actual count and its previously stuck subset. Never sum
   reissues or infer counts from range width. `lost` lists inclusive
   unexpected gaps confirmed by that decision. A stuck position alone
   proves neither drop nor loss. See [sequence reconciliation](protocol-route-commissioning.md#sequence-reconciliation).
7. Check `application` for queued, leased, expired, or completed work.
   Null means the batch has no application lease. Restart the authorized
   [consumer](protocol-route-commissioning.md#application-catch-up) and allow
   expired work to be reclaimed. Check `outbox_head` independently. It
   identifies the oldest unfinished turn or correction by record and
   revision. For a loss, match `loss_ring` and `loss_event_ms` to a
   check's `ring` and `loss_event_ms` within this device. Two checks can
   share a host arrival. The stable event clock may be advanced to
   distinguish them. It identifies a publication and cannot date the
   underlying loss. A check without losses and a head for a turn carry
   null clocks. The head can outlive the check sample. Compare
   `acknowledged` against `total`.
   `age_ms` runs from database enqueue, including time before commit.
   Legacy or future timestamps give null. A null head means no pending
   cursor in this snapshot. Verify the [normaliser grants and receiver](protocol-route-commissioning.md#normaliser-delivery)
   before resuming the original cursor.

Each array has at most eight entries and its own `truncated` flag. Empty
samples cannot establish inactivity. The database reads at most nine
positions per stream, including the sentinel, before exact-key joins.
It orders acceptances and rejections by descending host arrival with
stable key or delivery tie-breakers. Receipt observations follow descending
allocation order. Decisions follow descending applied status order, E
before T. Each decision carries at most 64 disjoint ranges. The status,
subscriber, and pending cursor have independent single-row lookups.
The two-second statement timeout applies throughout the read-only snapshot.
Missing evidence can reflect a different window, an earlier schema, or
an unobserved exchange. Compare successive reads only within the same
assignment. Do not treat them as a contiguous history.

### Prepare and recover the pilot

Drain checked runtimes before [migration 0076](../../migrations/0076_canrover_diagnostics.sql).
Schedule the writer-blocking index builds and publication table lock.
Keep the existing scope and subscriber evidence read grants. The HTTP
reader needs SELECT on the following `ingestion` columns only for this read.

| Table | Columns |
|:--|:--|
| `accepted_messages` | `tenant_id, device_asset_id, message_id, protocol_package_id, protocol_package_version, received_at_ms` |
| `canrover_events` | `tenant_id, device_asset_id, message_id, ring, boot, ring_sequence, qos, topic, requires_work, report_ring, drop_from, drop_to, drop_records, drop_stuck` |
| `canrover_application_progress` | `tenant_id, message_id, generation, available_at` |
| `canrover_quarantine` | `tenant_id, device_asset_id, delivery_id, message_id, first_message_id, ring, boot, ring_sequence, received_at_ms, qos, topic, reason` |
| `canrover_outcomes` | `tenant_id, message_id, outcome` |
| `canrover_receipt_timings` | `tenant_id, device_asset_id, observation_id, ring, boot, ring_sequence, received_at_ms, outcome, recovery, latency_ms` |
| `canrover_snapshots` | `tenant_id, device_asset_id, evidence_id, received_at_ms, advanced, heartbeat_seconds, stuck_since_ms` |
| `canrover_sequence_checks` | `tenant_id, device_asset_id, evidence_id, ring, boot, epoch_boot, oldest, next_sequence, checked_until, drop_from, drop_to, lost` |
| `canrover_publications` | `tenant_id, device_asset_id, publication_id, message_id, evidence_id, ring, event_ms, ordinal, message_count, correction_rev, enqueued_at` |

Grant the trusted subscriber INSERT on `canrover_receipt_timings` with
its existing assignment and generation checks. Its timing statements
use a 100 ms timeout. Do not extend application worker privileges.
For rollback, fence both broker directions and stop incompatible binaries.
Keep receipt timings, journals, pending work, quarantine, alerts, and
all historical results. Reconcile uncertain commits under the original
assignment and restore a matched application and schema ledger. Resume
only with compatible readers and fresh authority. Never delete or rewrite
a position to clear an alert.

## Coverage and database cost

The read-only repeatable transaction binds device existence, database clock,
receipt selection and source discovery to one snapshot. Each statement has a
two-second timeout. A failure returns no partial diagnostic result.

- Inspect 64 receipts plus one sentinel through the ordered tenant/device index;
  equal receipt times use descending message identity. The sentinel is not
  included in joins for source discovery.
- Join result/lease evidence by exact tenant/message/package keys. Inspect at
  most 64 decoded positions per sampled frame before DISTINCT: at most 4,096
  source rows, regardless of historical receipt count.
- Return at most 128 distinct tuples in package/version/endpoint/signal order.
- `frames_truncated`: older receipts exist. `observations_truncated`: some
  completed sampled frame has more than 64 positions. `sources_truncated`: more
  than 128 distinct tuples exist in the inspected prefix. False flags do not
  include future, unfinished or unsampled traffic.

Migration 0034 adds the ordered index. Apply it before this binary is started;
on a large deployed log reserve a maintenance window for its transactional
writer-blocking index build. Existing receipts/results are unchanged. Rollback
means restoring the previous application with its reviewed compatible schema
plan; do not edit/remove applied migration history.

## Repeatable measured workload

Prerequisites: repository Rust/nextest toolchain, fully migrated PostgreSQL 18.6,
and `DATABASE_URL` pointing only to a disposable test database. SQLx test creates
an isolated database. Do not run this against a customer's database. Docker is
an optional way to provide PostgreSQL; no Kubernetes or D06 environment is used.

```bash
cargo nextest run -p fleetiq-server --lib --locked --profile ci -E 'test(measured_bounded_tcp_envelope)' --success-output immediate
```

For comparable measurements, run the Linux test process and PostgreSQL on the
same host or private container network; record forwarding or virtualization
boundaries. Run a single test process on an otherwise idle host. Keep database/host CPU and
memory limits recorded alongside the report when comparing revisions. The
fixture writes synthetic aggregate JSON to ignored
`target/ingestion-measurements/tcp-<run>.json` and prints `INGESTION_MEASUREMENT`.
The suffix is the verification run ID or the process ID for a direct test run.
Retain the JSON and command/toolchain/environment description as evidence.
The CI Rust evidence artifact retains these aggregate reports for 14 days.

The workload uses two real loopback TCP connections, each with one identity
frame followed by telemetry for a ten-second sampling window, capped at 255
telemetry frames per connection (at most 512 frames and 1,024 wire bytes).
A turn already in flight finishes under the existing production deadlines.
Each connection must complete at least one telemetry frame. A third same-peer
connection must close while both admitted connections remain open. PostgreSQL
must contain exactly one raw receipt and decoded completion marker for every
sent frame, with zero pending replay work. Diagnostics must return the newest
min(64, sent frames) completed frames with truthful history truncation.
ACK measurements cover actual telemetry frames; ACK follows raw durability,
not decoded completion. Elapsed time includes both handshakes and every decoded
completion; its timer stops before the diagnostic query. The report records
actual counts and the sampling window/cap, rather than requiring a portable
minimum frame rate. Existing production 300-second connection lifetime and
read/write/turn limits remain unchanged. The overall fixture retains that
lifetime as its outer completion bound.
The reviewed Nextest override reserves all eight runner slots for this fixture,
so it runs without competing suite work. This does not reserve the host against
other projects. Raw cargo-test invocations must select this fixture alone.

Report throughput, ACK p50/p95/p99, Linux process RSS before/after and lifetime
high-water RSS. Memory values are null on unsupported hosts. These observe the
Rust test process, not PostgreSQL or a production container, and include test
runtime overhead. They cannot prove a memory ceiling or absence of leaks.

This fixture uses the production transport, admission/session policy and real
storage adapters with a deterministic two-byte decoder. It excludes vendor wire
costs, isolated child startup and Wasm execution. Run existing source-built
Teltonika, process supervision, slow-peer/deadline, global eight-connection and
replay recovery fixtures separately through the complete Rust gate. Those tests
and image qualification remain required; this measurement does not replace them.

## Release interpretation

A functional failure blocks the PR. Throughput/RSS observations are recorded,
not compared to invented portable thresholds. Calibrate hardware-specific
performance budgets only after realistic payload/device rates and deployment
resources are known. Full-profile capacity qualification and D06 remain deferred.

See [ADR 0117](../adr/0117-publish-bounded-ingestion-evidence.md).
