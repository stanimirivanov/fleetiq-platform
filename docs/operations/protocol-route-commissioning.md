# Protocol route commissioning

## TL;DR

Commission an exact admitted release for a registered device/channel using
`protocol.manage`. GET current configuration, PUT an explicit selection or null
retirement with its expected revision, then refresh GET. This configures routing;
it does not open a listener or authenticate a network peer.

## Prerequisites

- Apply migrations through 0032. The application role needs SELECT/INSERT/UPDATE
  on route heads, SELECT/INSERT on route history and the existing catalogue,
  artifact, admission and metadata read privileges. Do not grant history UPDATE,
  DELETE or DDL authority; immutable triggers and deferred integrity remain active.
  The serving role also needs its existing tenant-administration UPDATE privilege
  on at least one `metadata.tenants` column for the tenant `FOR SHARE` lock;
  [PostgreSQL documents this locking privilege](https://www.postgresql.org/docs/18/sql-select.html).
- Register the asset, its communication capability and exact external identifier
  with the correct issuer namespace. Identifiers never create devices implicitly.
- Store and explicitly admit the selected exact package version/world under the
  current policy; see [artifact admission](protocol-package-admission.md).
- Delegate current tenant `protocol.manage` through the audited access API.
- Choose a host channel name: 1–128 ASCII letters/digits, dots, underscores or
  hyphens. A channel name is configuration identity, not a TCP port or listener.

## Read current configuration

`GET /api/v1/tenants/{tenant_id}/assets/{asset_id}/protocol-routes/{channel_id}`

A missing configuration returns 404. An existing configuration returns its current
revision, explicit selection or null retirement, pinned policy, original actor
and receipt time. A GET is configuration inspection, not a fresh runtime
eligibility or authentication result. Protected responses are no-store.

## Select an exact admitted release

PUT on the same route with `Content-Type: application/json` and a body up to 4 KiB:

```json
{
  "expected_revision": 0,
  "selection": {
    "package_id": "custom.binary",
    "package_version": "1",
    "world": "identity-v1"
  }
}
```

Use zero only when no configuration exists; otherwise use the GET revision.
Choose `runtime-v1` or `identity-v1` explicitly. Both must have their own successful
admission evidence. Browser mutations require the configured exact Origin and
`X-FleetIQ-CSRF: 1`; workload credentials remain server-side.

Success returns 200 and the durable command receipt. Same-actor/content delivery
retries preserve the first generation/actor/time, including after later changes.
They never restore an old head. Refresh GET before making another change.
A new command using the current generation creates the next generation even
when selecting identical content; older session handoffs become invalid.

409 means a competing revision, exhausted revision range, receipt-time regression
or an unavailable device/content/admission prerequisite. Inspect current state
and prerequisites before retrying; do not blindly change expected_revision.
400 rejects invalid/oversized bodies and omitted selection. Authentication and
current authorization precede request diagnostics; 401/403 never imply existence.

## Retire one route

PUT an explicit null selection and the current revision:

```json
{"expected_revision": 1, "selection": null}
```

Omission is invalid. Retirement appends history and makes this device/channel
ineligible; it does not delete component bytes, admission evidence or other
routes using that package. Restore service by commissioning another generation.

## Trusted host handoff

The ingestion service exposes internal `resolve` and `revalidate` operations.
A future listener chooses `RegisteredIdentityChannel`: tenant, channel, identifier
issuer (or explicit implicit issuer), exact package/world. Guest claims supply
only bounded kind/value evidence. There is no public session-impersonation API,
global tenant search, implicit registration or inferred cryptographic identity.

Lookup requires a current active tenant, exact route generation, registered
identifier/device, stored content and current admission. Pin its content and
route generation, then revalidate immediately before each bounded transport turn.
Any denial or repository failure requires closing/discarding the handoff; do not
resume a denied handoff after recovery. Changed routes remain invalid even when
identical content is selected again. Suspension denies validation while inactive;
this slice does not track a tenant lifecycle epoch or push socket cancellation.
Work already started under a valid snapshot may finish within its existing bound.

Revoking an operator grant prevents new commissioning commands; it does not
retire previously commissioned devices. Explicit route retirement controls those
devices independently of the operator account lifecycle.

No transport is enabled by these HTTP commands. Listener startup, authentication
and shutdown integration are subsequent delivery-plan work. Preserve route tables
in database backups; do not delete history or rewrite heads to recover service.
See [ADR 0113](../adr/0113-activate-revisioned-device-protocol-routes.md).

## MQTT gateway commissioning

The [v1 profile](../../contracts/mqtt/v1/README.md#connect-and-authorize)
adds a trusted, read-only deployment mapping to the existing route. The
in-memory `MqttCommissioning` guard checks supplied evidence. It cannot
inspect the broker, discover undisclosed ACLs or observe out-of-band
revocation. Keep traffic disabled if the evidence is incomplete or stale.
[ADR 0167](../adr/0167-authorize-mqtt-delivery-and-receipts.md) remains Proposed.

1. With publishers fenced, register the communication asset and issuer-scoped
   `gateway` identifier, admit the exact artifact and activate its
   `identity-v1` route. Check current tenant authorization for each management
   action. `protocol.manage` grants no credential provisioning rights.
2. Have deployment bind the broker trust domain, unique gateway principal and
   fixed client ID, exact uplink and receipt paths with fresh generation,
   tenant, channel, asset, issuer, identifier, route revision and admitted
   release including digest, world and policy. Audit changes separately from
   secrets. Supply retired paths from durable deployment history on restart.
3. Independently verify the effective broker policy over hostname-verified
   mutual TLS. Supply the complete mapping and effective exclusive grants
   together. Copying expected permissions from the mapping cannot prove
   exclusivity. Only that gateway may publish the uplink and receive its
   receipt. Only the distinct, fixed-ID adapter for the tenant/channel may
   receive the uplink and publish the receipt.
4. Test default denial at CONNECT, publish, subscribe and delivery, including
   restored sessions. Try a second writer, client ID takeover, reversed
   permissions, another tenant with the same identifier and a retired path.
   Deny wildcard or shared filters, bridges, Wills, retained traffic, aliases
   and application properties including response topics. Establish exact
   QoS 1 subscriptions on both sides before enabling publication.

### Delivery and revocation

Resolve each delivery against the authenticated broker and exact uplink before
guest execution. Verify the isolated claim resolves uniquely to the mapped
asset in the active tenant. Recheck the current binding, route and admission
before commit and each live effect, even on exact retries. Hold the guard's
authorization through the operation. Derive the receipt destination solely
from the binding. Missing proof, a suspended tenant, a mismatched or ambiguous
claim, a retired route or a revoked credential must yield no success.

Treat `MqttAuthorizationError::Unavailable` as a route repository outage.
Withhold subscriber ACK and receipt, close and resume with the
[v1 retry limits](../../contracts/mqtt/v1/README.md). A failed refresh
disables all paths. After an outage, retry unchanged mappings and grants
with fresh evidence and resolve new candidates before resuming traffic.
`Denied` means missing or invalid authorization evidence. Isolate the route
unless the delivery is positively classified for safe rejection. Never
expose repository errors or identifiers in diagnostics.

On revocation, reassignment, route change or rollback, fence both directions
at the broker and stop new work. Drain outstanding authorizations before
replacing the mapping. Discard old callbacks and pending receipts across
reload, cancellation and reconnect. Disconnect old sessions, audit removal of
subscriptions and queued traffic in both directions, rotate credentials and
retire the old generation permanently. Quarantine outstanding gateway records
for reconciliation without rerouting them. Preserve accepted history. Restore
only with a fresh generation and repeat the checks above. A local guard cannot
fence another process or recover retired paths after a restart.

The [opt-in adapter](mqtt-ingestion.md) owns live delivery, connection fencing and receipts.
[Deployment #213](https://github.com/stanimirivanov/fleetiq-deploy/issues/213)
must qualify the pinned broker policy, [database grants and worker compatibility](protocol-replay.md#mqtt-first-receipt-and-rollout),
bounded queues, restart and rollback. Verify a synthetic event reaches Inspect,
wrong trust and tenant fail, and TCP still works. Keep publishers disabled
until these checks pass. Follow the [security policy](../../SECURITY.md#mqtt-gateway-trust-and-incident-response)
for suspected compromise.

## CANRover test route

The [FMS v1.0 profile](../../contracts/mqtt/canrover/v1/README.md#transport-and-authority)
has a separate opt-in [ingestion guard](../../crates/ingestion/src/mqtt/canrover.rs).
Use one isolated synthetic device and one trusted host. Keep the broker and
host configuration under separate control. A compromised broker or inaccurate
grant inventory can forge publications or receipts. A forwarded PUBLISH
cannot prove who sent it. See [ADR 0170](../adr/0170-fence-canrover-route-authority.md).

1. With traffic fenced, register a communication device and the exact DID
   under kind `canrover` and an explicit issuer. Admit the selected release
   and activate its channel with the usual protected commissioning commands.
   Pin the full route snapshot. Never infer a tenant from the organisation.
   Alongside lookup access, verify column-level `UPDATE (runtime_lock_guard)`
   for row locks on `metadata.tenants`, `ingestion.protocol_route_heads` and
   `metadata.asset_external_identifiers` under migrations 0059 and 0060.
   A successful read alone cannot establish commit authority.
2. Start `Commissioning` with the verified broker trust domain and complete
   retired DID list. Configure the organisation, unique device principal with
   DID as client ID, distinct normaliser principal and fixed client ID, issuer,
   route and allowed `norm` outputs. Leave outputs empty by default.
3. Independently audit effective broker rights including restored sessions.
   Verify mutual TLS, exclusive client ownership, exact subscriptions and
   delivery. Supply all eight device publish and normaliser receive pairs,
   the reverse pair for `ack`, and only the selected normaliser publication
   rights. Forbid commands, bridges, wildcards and application access to
   device topics. Audit any [normaliser reader](#normaliser-delivery)
   separately. Refuse activation on incomplete evidence.
4. Call `commission` with this evidence and the authenticated subscriber's
   broker, identity, tenant and channel. Keep the resulting session with its
   connection. Call `resolve` with original topic, QoS and retain flag. Supply
   only a validated optional DID at commit. A conflicting claim vetoes work.
5. The trusted handler owns validation and durable disposition. Stage only
   this input's work in an outer READ COMMITTED transaction on the same
   database. Pass it through `PostgresCanroverCommit` to `commit`. On denial
   or uncertainty withhold all effects. Recheck each action with `authorize`
   immediately before the bounded operation. Keep its permit through that
   operation. Use only its destination on the originating connection. The
   route check alone cannot establish application receipt eligibility.

On disconnect call `disconnect` and discard queued callbacks and replies.
An unavailable repository requires a fresh commission and outcome check.
On revocation, reassignment, policy loss or rollback, first block both
directions at the broker and stop new work. Drain bounded operations, call
`revoke`, disconnect both peers, remove retained and queued broker traffic
and subscriptions, and durably record the retired DID before restarting.
Preserve accepted history and isolate pending records for reconciliation.
Never redirect retries. Use fresh device topics and credentials for a new
assignment. The guard cannot observe external changes between checks or
cancel an operation already started under valid authority.

### Synthetic verification

Run `cargo test --locked -p fleetiq-postgres --test replay canrover` on a
disposable migrated database. The suite uses a fixture admission and controlled
transaction writes. It exercises route authority independently of the
decoder, subscriber and event store.

For a separate broker check use the [pinned disposable lab](../../harness/mqtt/README.md#run-the-trial)
with fresh synthetic certificates, client IDs fixed by certificate identity,
and exact FMS grants in its temporary ACL. Verify an event and receipt in both
directions, denied cross-device and reversed writes, and separate `norm`
publication. After the next event reaches the normaliser, remove its `ack`
write grant and reload the ACL before attempting the reply on the existing
connection. Require MQTT 5 denial (0x87) and no receipt before the device's
PINGRESP. Check actual delivery as well as SUBACK. The lab's static ACL can
accept a subscription while denying delivery. This probe cannot establish
exact subscription admission, restored queue safety or transport qualification.

### Boot acceptance

Use the Linux `fleetiq_server::CanroverSubscriber` library only in the
isolated synthetic lab. It adds no command, automatic listener or fallback.
It accepts a valid `device.boot` on non-retained QoS 1 `evt` or via
[normal recovery](#recovery-delivery).
It also preserves damaged event publications as described below.
The default `serve` also handles [retained device state](#retained-device-state).
It stops on unsupported channels without settlement. Keep the original journal. The [simulator drill](../../harness/mqtt/README.md#prove-the-first-canrover-receipt)
uses `serve_with_snapshots` in its disposable database only. Its trusted
callback stages opaque retained metadata and status in a lab table under
the same transaction fence. Require current settlement authority after
commit. Never send an application receipt for these snapshots or infer
liveness. State processing and application consumption remain
separate.

1. Fence writers. Drain pending TCP and gateway replay with the old matching
   image and ledger before migration. The server's new internal dependency
   changes the locked worker fingerprint even with this profile disabled.
   Follow [replay compatibility](protocol-replay.md#upgrades-and-compatibility).
2. Apply the complete chain through 0068 with the migration owner.
   Include the [application handoff grants](#application-catch-up). Give the
   test subscriber the commissioning reads and row locks above, schema check
   and artifact reads, plus SELECT and INSERT on `ingestion.accepted_messages`,
   `ingestion.canrover_events`, `ingestion.canrover_application_work`,
   `ingestion.canrover_outcomes`, `ingestion.canrover_quarantine` and
   `ingestion.canrover_operator_alerts`. Allow time for the migration to
   scan existing boot keys, lock both tables exclusively and rewrite
   the generated first-key column on the pilot quarantine table.
   No ledger mutation, DDL, history updates or deletes belong to this role.
3. Use a matching server and sibling live worker. Admit `canrover.fms`
   version `1` for `identity-v1` policy 1 and pin the resulting route.
   Call `open` with the private transport configuration, independently
   verified subscriber identity, mapping, retired DIDs and database options.
   Verify the endpoint and certificate belong to that broker and principal.
   Retain one owner and its private checkpoint directory across reconnects.
4. Call `serve` once per connection with fresh audited broker grants.
   Commissioning checks the assignment before CONNECT and again after
   SUBACK. On unavailability retry with bounded backoff and unchanged ownership.
   Reconcile other failures offline. Never replay a checkpointed receipt
   automatically. After response loss confirm a newly authorized delivery.
   A changed top-level `tp` or `h` preserves the first outcome. A stable
   difference requires separate quarantine. Missing evidence, uncertain
   commit or stale authority withholds both responses.
5. Stop service and call `close` to drain isolated execution and the pool.
   On rollback fence both directions and retire the assignment as above.
   Preserve journals, checkpoints, raw bytes, event evidence, pending work,
   quarantine and pending alerts. Use a forward repair or isolated compatible
   restore. Never edit execution fingerprints or run a prior binary against a
   newer ledger.

Run `cargo test --locked -p fleetiq-server --lib mqtt_ingestion::canrover`
against disposable PostgreSQL 18.6. The callback suite controls guest
outcomes and verifies real transaction races and receipt eligibility.
Pair it with the [guest suite](../../contracts/mqtt/canrover/v1/VERIFY.md#isolated-boot-event)
and [transport drill](../../harness/mqtt/README.md#run-the-isolated-canrover-transport-drill).
Those checks cover separate boundaries. They do not qualify a physical sender.

### Damaged event delivery

[ADR 0173](../adr/0173-preserve-canrover-quarantine.md) adds one immutable
quarantine copy and pending operator alert per rejected arrival. Inspect
the queue by tenant and delivery ID in the isolated lab. Join both columns
to the quarantine row to recover exact bytes under authorized custody.
Keep payloads, identifiers and digests out of reports. Monitor pending
volume and storage capacity. A pending row proves a queued alert only.
No notification worker or automatic deletion runs here.

- Expect broker settlement alone for malformed input, unsupported major,
  invalid publication metadata and missing or mismatched identity. Keep
  the device record. Preserve this damage before interpreting event
  kinds, even if a future version uses an unfamiliar kind. An intact
  retry can still win.
- Expect `quarantined` with the incoming digest for a verified permanent
  boot failure or divergent reuse. Check the original winner separately.
  Never count a quarantined copy as accepted or process it as an event.
- Another event kind can establish a conflict against a known winner.
  Leave a new key for the appropriate handler.
- A failed execution, failed write, uncertain commit or lost authority
  stops both effects. The subscriber requires a matching live worker with
  explicit package rejection support for nonempty damaged frames. Restore
  the original assignment before retrying and compare the complete
  persisted winner again.

### Recovery delivery

After the same migration and commissioning steps, allow only the exact
device `recover` route at non-retained QoS 1. Follow [ADR 0174](../adr/0174-settle-canrover-recovery.md).
Check the first topic, original ring and key, complete comparison bytes
and pending handoff. A boot recovered first keeps its original wrapper
and no backlog flag. Expect the same receipt on ordinary redelivery.
A verified permanent failure or conflict retains its own bytes and alert.

For stored input expect only quarantine with the digest of the exact
queue bytes. For a known v1 header require the type-derived ring, creating
boot and sequence to match. For an unknown header keep the bytes opaque.
A broken wrapper, conflicting identity, incompatible major or digest
mismatch permits broker settlement only after evidence and alert commit.
Keep the journal pending. Do not retry a worker failure as permanent damage.
Leave new telemetry unsettled. Device alarms and diagnostics require the
[application assignment](#application-catch-up). Reconcile unsupported
deliveries offline.

Run the [isolated recovery drill](../../harness/mqtt/README.md#verify-canrover-recovery)
before resuming the route. On failure keep both directions fenced and
preserve outcomes, device queues and pending alerts as for boot rollback.

### Retained device state

Follow [ADR 0175](../adr/0175-reconcile-canrover-state.md) in the private
synthetic lab only. Drain writers before migration 0065. Schedule the
exclusive quarantine constraint scan. Add SELECT and INSERT on
`ingestion.canrover_snapshots`, identity sequence usage and the
[adapter writer permissions](mqtt-ingestion.md#install-and-authorize)
for `ingestion.mqtt_subscriber_evidence`. Protect metadata and damage
as sensitive raw input, including modem and SIM identifiers. Keep them
out of HTTP, logs and reports. The guest bytes changed. Use a fresh lab
catalogue and admit the exact new version 1 artifact before commissioning.
An older boot-only guest cannot validate state. Fence the route on
rollback, retain all evidence and use the matching ledger and worker.

Call `CanroverSubscriber::state_reader` before `serve`. Supply a fresh
broker audit and a trusted Unix millisecond clock to each `read`. The
reader checks the exact active assignment and admission in a repeatable
snapshot. It can observe a disconnect until the owner closes or revokes
the assignment. Do not grant the reader to application consumers.

- Check `metadata` for current per-slot origin, template references and
  entry CRC. The view drops earlier boot data and replaces removed slots.
  An edited or device-only list needs independent verification. Commands
  and future on-device catalogue decoding remain outside this pilot.
- Treat the first retained report as a possible snapshot. Subsequent
  progress may still be broker-queued. The view reports device claims
  only. A Will waits ten seconds from its original host receipt. A newer
  birth supersedes it immediately. Clean shutdown appears at once.
- Expire at twice the reported heartbeat (60–3,600 seconds, default 900).
  Carry the previous period within a boot. A same-boot metadata change
  observed after the initial snapshot also counts as progress. A missing
  report, an uncertain clock or stale evidence cannot establish health.
  State has no measurement age. The [existing adapter evidence](ingestion-diagnostics.md#mqtt-adapter-evidence)
  expires separately after 60 seconds. Keep one adapter per tenant and
  communication device. Never share this scope with the gateway.
- Investigate `queue_stuck_since` against the original journal and receipt
  path. A newer full status without the reason clears it. Wills and
  expiry leave the alert outstanding. The raising and clearing reports
  retain the durable operator transitions. No notification sender runs.
- Run the [state drill](../../harness/mqtt/README.md#verify-canrover-state)
  and the callback and guest suites before using this assignment.

### Application catch-up

Follow [ADR 0176](../adr/0176-consume-canrover-application-work.md) on the
isolated synthetic route. This is an opt-in library worker. No new command,
automatic background service, broker reader or external effect is enabled.

1. Drain workers and fence writers. Allow exclusive validation scans and
   the generated quarantine key rewrite in 0066, then the progress backfill
   and reverse reference scan in 0067. Even a boot-only subscriber now needs
   INSERT on the `tenant_id` and `message_id` columns of
   `ingestion.canrover_application_progress` for the enqueue trigger.
2. To accept more than boots, build `fleetiq-canrover` for
   `wasm32-unknown-unknown` with `--features application-records`. Use a
   fresh synthetic catalogue and assignment. Admit the exact component as
   identity-v1 and pin its digest. Never replace an existing release.
   Use `CanroverSubscriber::serve_application` with the same commissioning
   and settlement checks. A successful child turn is mandatory. Expect
   immediate receipt attempts after durable acceptance of QoS 1 `evt`,
   device `alm`, `diag` or their verified normal recoveries even with the
   worker stopped.
3. Give the trusted FleetIQ application role schema usage and ledger reads,
   SELECT on `metadata.tenants` and UPDATE only on its `runtime_lock_guard`
   for tenant locks. Permit execution of `ingestion.canrover_lease_time()`
   but no function ownership or replacement. Grant SELECT on
   `ingestion.canrover_application_inputs` and `ingestion.canrover_application_progress`,
   UPDATE on progress `generation` and `available_at`, and INSERT on
   `ingestion.canrover_application_results`. Keep this internal role private.
   It can process multiple tenants. Only the trusted host selects the
   tenant per worker. Grant no broker access, direct device tables,
   admission, DDL or tenant lifecycle writes.
4. Call `CanroverConsumer::open` with that role and the configured tenant.
   Poll `consume_one` with bounded idle backoff. True means one committed
   result. False can also mean other owners have every remaining item.
   Compare results with the handoff by tenant and message ID. Use the
   original clock basis, acquisition time and boot for interpretation.
   Retrieve first publication details only under the existing evidence
   authority. Never report raw bytes or identifiers.
5. Monitor due work and outstanding leases by tenant. A NULL
   `available_at` means completed. The original immutable handoff always
   says pending. After interruption or uncertain commit, poll again.
   Unfinished claims become eligible after thirty seconds on the database
   clock. On rejection check tenant suspension, stale ownership and input
   compatibility. Stop on repeated failures and reconcile offline. Never
   reset generations or ask a device to resend confirmed data.

On rollback fence the route and stop the worker. Preserve first outcomes,
quarantine, inputs, leases and results. Use a forward repair or matching
isolated restore. The older ledger cannot represent completed projections.
Run the [outage checks](../../contracts/mqtt/canrover/v1/VERIFY.md#application-outage)
before resuming.

### Device alarm reconciliation

Follow [ADR 0177](../adr/0177-reconcile-canrover-device-alarms.md).
Stop ingestion and consumption before 0068. Budget exclusive validation
scans of the event, quarantine, result and snapshot tables and a new
snapshot index. Retain all prior evidence. Commission a fresh synthetic
device asset and DID with no prior snapshots and admit a matching application
component. Re-admitting the same route can leave an older status that fails
the new alarm validation. Start with a current non-Will status before
relying on the active set. Earlier status rows lack this projection.

The handoff view appends `device_alarm` for direct and recovered alarms.
Older inputs default to false. Keep the existing transport rights and worker
grants. The result guard reads only the handoff view. The trusted worker
revalidates the original stable bytes to derive the alarm ID, key and bus.

For authorized internal reads, grant SELECT only on the following views
to a trusted, tenant-filtering reader. Keep underlying evidence private.

- `ingestion.canrover_device_alarm_history` contains one row per completed
  transition. Filter by tenant, registered device, org and DID. Pair the
  same boot, alarm ID, key and bus. Order by boot and E sequence. Preserve
  the original clock basis and first publication history flag.
- `ingestion.canrover_current_device_alarms` shows the latest reported set
  plus completed changes from the first E sequence outside it. Check the
  application backlog and independent contact evidence. Expiry and Wills
  leave alarms visible. An empty set alone cannot establish device health.

Investigate rejected status, mismatched keys or buses, delayed completion
and unexpected changes against authorized evidence. Never synthesize
clears. On rollback stop both writers and retain snapshots, custody,
results and progress. Resume with compatible readers after forward
repair and the [outage checks](../../contracts/mqtt/canrover/v1/VERIFY.md#application-outage).

### Sequence reconciliation

Follow [ADR 0178](../adr/0178-reconcile-canrover-sequences.md). Drain the
subscriber and application before migration 0069. Budget the event table
constraint scan and new event and quarantine indexes. Use a fresh synthetic
device asset, DID and catalogue with the matching application guest,
subscriber and live worker. Older reports lack queue projections. Keep
the existing broker ACL. Grant the trusted subscriber SELECT and INSERT on
`ingestion.canrover_sequence_checks` and SELECT on
`ingestion.canrover_ring_resets` alongside the existing event,
quarantine and snapshot permissions. Keep the application role unchanged.

Run `serve_application`. Expect two checks for each ordered non-Will
status after the initial snapshot, excluding broker retries. Inspect
`oldest`, `next_sequence` and the exclusive `checked_until` per tenant,
device asset, org, DID, ring and `epoch_boot`. Numbers at or above
`oldest` remain unconfirmed. A large difference from the previous
`oldest` may reflect paging. Investigate sustained lag, repeated resets
or missing checks before relying on completeness. Continue eligible
reports to drain a backlog. Never advance the checkpoint manually.

Grant trusted tenant-filtering readers schema usage and SELECT on only
the following three views. Limit historical inspection to one assignment
and epoch. Keep the underlying tables and intermediate views private.

- `ingestion.canrover_drop_ranges` distinguishes outstanding status
  coverage and accepted final coverage as half-open ranges. A missing
  range in a new status or quarantine of the final event cannot close it.
- `ingestion.canrover_drop_reports` collapses identical claims. Inspect
  `records` and its `stuck` subset alongside the original event. Never
  add overlapping counts or infer individual NOR failures. A queue
  error by itself supplies no range.
- `ingestion.canrover_loss_events` gives one durable `data.lost` per
  affected status and ring with inclusive pairs in `sq`. Investigate
  database restore history, the original committed outcomes and the
  device journal. Compare `observed_boot` with the confirming `boot`
  when the reset event arrived after its status. Preserve late arrivals
  separately. This view makes
  no broker delivery claim.

On uncertainty fence the assignment, preserve the broker session,
journal, custody ledger and decisions, and resume with the matching
schema and workers after forward repair. Never run an older writer
against the new ledger. Recheck the [restore drill](../../contracts/mqtt/canrover/v1/VERIFY.md#sequence-loss-after-restore)
before resuming synthetic qualification.

### Boot clock evidence

Follow [ADR 0179](../adr/0179-resolve-canrover-acquisition-times.md).
Drain writers and consumers before 0070. Allow an exclusive table lock
and an index build. Keep archived rows and their original receipts.
Do not backfill them from retries. Commission a fresh synthetic assignment
as for [sequence reconciliation](#sequence-reconciliation). Use the
matching subscriber and worker. Keep broker grants and the application
lease role unchanged. The subscriber must read and write the new event
columns. On rollback fence the route and preserve all evidence for a
compatible forward repair.

Give only trusted internal readers schema usage and SELECT on
`ingestion.canrover_acquisition_times`. Always restrict to the authorized
tenant, device asset, org and DID. Use a statement timeout and limit
inspection to the relevant boots. Join application results by tenant
and message ID for completed work. Order by `acquisition_ms NULLS LAST,
boot, ring_sequence, ring`. Display unknown values as time not known.
Investigate `anchor_conflict` before using a boot clock. Evaluate
`ingestion.canrover_clock_suspect(published_at_ms, received_at_ms, connection_good)`
only with trusted link evidence for that first delivery. NULL means
unassessed. Never substitute current connectivity.

A trusted normaliser evaluating synthetic batches also needs SELECT on
`ingestion.canrover_boot_clocks` and EXECUTE on
`ingestion.canrover_batch_time`. From 0071, grant that trusted normaliser
SELECT on `ingestion.canrover_normalisations` for prior frame spans.
The function keeps its caller's privileges. Keep the independent application
role on its existing restricted views. Supply the same host-selected scope,
creating boot, original source, base milliseconds, age, first receipt,
provisioning time and complete frame offsets in order. Never use device
claims to select ownership. No row means stop and reconcile. Retain the
source, selected anchor sequence or estimated bounds and exact frame
offsets for later revision work. No telemetry receiver is enabled.

Run `cargo nextest run --locked --profile ci -p fleetiq-server --lib canrover::tests::timing`
and the [isolated worker checks](../../contracts/mqtt/canrover/v1/VERIFY.md#isolated-boot-event).
The synthetic boot at 850 ms resolves to 1798105668850 ms with the pinned
anchor. The earlier unanchored T1 batch remains estimated.

## Telemetry custody

Follow [ADR 0182](../adr/0182-commit-canrover-telemetry.md) in the private
synthetic lab. Drain writers before applying migration 0071 and allow
exclusive validation scans and index builds. Rebuild every host for the
exact migration ledger. Keep previous guests on their original assignments.

1. Use a fresh tenant and device assignment with the [combined guest](../../contracts/mqtt/canrover/v1/VERIFY.md#telemetry-custody).
   Admit its exact bytes as identity-v1 and activate the immutable
   `canrover.fms` version 1 release. Retain the artifact, admission, decoder
   and worker versions. Keep one subscriber owner and the existing broker
   fence. Enable `CanroverSubscriber::serve_telemetry` with the original
   UTC provisioning instant. Supply an independently verified template for
   this device or omit it to suppress silence inference. Do not mix in
   earlier subscribers on this assignment.
2. Keep the previous subscriber and clock permissions. Grant this private
   writer SELECT and INSERT on `ingestion.canrover_normalisations` and
   `ingestion.canrover_outbox`, EXECUTE on `ingestion.canrover_frame_span`
   for the generated offset column and usage on the turn identity sequence.
   Keep the application role restricted to its existing handoff. The
   outbox contains internal source evidence, including raw frame data.
   Never forward its JSON directly to an application or broker.
3. Check one complete turn per accepted batch. Compare original tenant,
   device, org, DID and message ID. Expect the ordinal-zero revision and
   exactly `message_count` entries. Diagnostics retain application work
   and can add a turn with no publication. With outputs disabled, work
   accumulates until [delivery](#normaliser-delivery). Count quarantines separately.
   Preserve immutable rows and alert handoffs even when a retry succeeds.
4. Stop and fence on disagreement, missing evidence, incompatible context
   or exhausted [equipment limits](../../contracts/mqtt/canrover/v1/VERIFY.md#equipment-alarm-timelines).
   Resolve an uncertain commit through a fresh authorized delivery.
   Never reuse a previous live permit. On rollback stop the subscriber,
   preserve device journals, broker state, all outcomes and the pending
   outbox. Resume with compatible readers and fresh authority. Do not
   downgrade the schema or move the assignment to another decoder.

## Normaliser delivery

Follow [ADR 0183](../adr/0183-deliver-canrover-normaliser-messages.md)
only in the private synthetic lab. Keep one owner per assignment.

1. Drain ingestion before migration 0072. Allow trigger locks, scans of
   turns and sequence checks, and space for one cursor per nonempty turn
   or loss. Rebuild all hosts against the new ledger. Give the sequence
   and telemetry writers SELECT and INSERT on
   `ingestion.canrover_publications` and usage on its identity sequence.
   Triggers also read the original normalisations and events or sequence
   checks and snapshots. Keep the existing authority and lock privileges.
   Give only the sender UPDATE on `ordinal` and verify its reads of the
   outbox, loss view, accepted messages and subscriber evidence. Grant
   no new database access to applications.
2. Start with a fresh [telemetry assignment](#telemetry-custody) and
   checkpoint directory. Audit the fixed normaliser principal for exact
   publication to `fms/v1/{org}/norm/{did}/tlm`, `alm` and `evt`.
   Give a separate authenticated reader only literal subscriptions and
   receive rights on those destinations. Establish its persistent session
   before enabling the three corresponding `Mapping.norm` grants.
   Require [consumer deduplication](../../contracts/mqtt/canrover/v1/VERIFY.md#normaliser-delivery).
   Broker success alone cannot establish consumer processing.
3. Supervise bounded retries with backoff and renewed commissioning on
   `Unavailable`. Resume the same broker session and local checkpoint.
   The sender checks work on startup, after ingress and on keepalive.
   It gives queued ingress an initial 125 ms opportunity and waits at
   least 125 ms between successful output attempts. A missing reader
   or broker quota refusal leaves the ordinal pending for a fresh
   check after at least a second. Device receipts and status can still
   progress. Require one outstanding publication, including receipts,
   and reconnect before reusing any of the 1,024 PUBLISH identifiers.
   The [private broker](../../harness/mqtt/README.md#verify-canrover-normaliser-delivery)
   grants a receive maximum of one.
   Check the oldest `publication_id` per tenant and device with
   `ordinal < message_count`. After a crash an unchanged ordinal may
   resend the same logical message. Completion never releases a device
   record. Keep the original receipt and QoS 0 rules.
4. Verify host and database UTC within 1577836800000 through
   4102444800000 Unix milliseconds inclusive. For losses with an
   out-of-range original reception, inspect `event_start_ms` as the
   database reservation instant, including the upgrade instant for
   historical rows. Exhausting the ring clock aborts the transaction.
   For an unknown-ID event received before 2020 after an in-range
   event, expect both estimate bounds at the reserved event time.
   A batch without a lossless projection within 16,384 bytes cannot
   earn custody. Stop and fence on rejection, repeated failures, an
   incompatible assignment, missing or ambiguous clock evidence,
   oversized legacy output, session loss or an unresolved receipt.
   Preserve journals, checkpoints, broker state, cursors and immutable
   sources on rollback.
   Verify legacy anchors against the original boot and E sequence in
   isolation. Leave ambiguous work blocked pending a compatible reader.
   Never skip a head, edit accepted evidence, transplant a session,
   redirect retries or downgrade the schema.

## Decoded corrections

Follow [ADR 0184](../adr/0184-correct-canrover-decoded-revisions.md)
on the isolated synthetic assignment only.

1. Drain ingestion and the publisher before migration 0073. Allow
   exclusive locks for the cursor validation scan and index replacement.
   Rebuild all hosts against the new ledger. Retain earlier assignments
   and their exact artifacts. A guest without the v2 selector rejects
   catalogue corrections. Use a fresh assignment with the [combined guest](#telemetry-custody)
   to exercise both interpretations.
2. Keep the [normaliser permissions](#normaliser-delivery). Give the
   trusted normaliser SELECT on `ingestion.canrover_latest_decoded`,
   `ingestion.canrover_publication_messages` and their underlying tables.
   Give only the correction writer INSERT on `ingestion.canrover_corrections`.
   Both writer and sender need EXECUTE on `ingestion.canrover_anchor_quality`.
   Keep the private clock and cursor grants. Give applications no new access.
3. Between connections, use the same subscriber and fresh audited grants
   including `Norm::Telemetry`. Call `CanroverSubscriber::refresh_telemetry_times`
   after new clock evidence. Repeat after interruption. Each pass considers
   up to 4,096 estimated batches matching the original channel, route
   revision, authority, execution and artifact. Each batch uses one
   isolated turn and transaction. For one retained boot and T sequence, call
   `CanroverSubscriber::correct_telemetry` with `CanroverCorrection::Clock`
   or explicitly select `CanroverCorrection::ExampleBatteryV2`.
4. Check the returned revision against `ingestion.canrover_latest_decoded`
   for the authorized tenant and original message ID. Each improvement
   adds one row and one cursor with `correction_rev`. Verify the original
   accepted bytes, receipt instant and alarm state. Resume the same sender.
   Check the [wire examples](../../contracts/mqtt/canrover/v1/VERIFY.md#decoded-corrections).
5. Retry an uncertain commit or a concurrent catalogue change with fresh
   authority and bounded backoff. Stop for review on conflicting evidence,
   exhausted bounds or an incompatible pin. An anchored revision requires
   the original witness's GNSS or NTP quality and age. If missing, stop on
   `Rejected` and preserve the original event. Never infer clock quality
   from the anchor correspondence. To roll back, stop corrections
   and preserve all revisions, cursors and original evidence. Resume only
   with compatible readers. Never replace an admitted artifact in place.

## Inspect CANRover observations

Use [ADR 0185](../adr/0185-attribute-canrover-observations.md) only for
isolated synthetic assignments. The `fleetiq-semantics` version change
in `Cargo.lock` changes [every replay fingerprint](protocol-replay.md#upgrades-and-compatibility),
even with CANRover disabled.

1. Qualify the [baseline.41 readers](../../contracts/http/README.md#property-history-baseline)
   and archive readers before enabling this profile or backfilling any
   retained pilot inputs. Before enqueue, bind the commissioned device,
   endpoint `a1` and `battery.voltage` to a decimal property with unit `V`
   over the intended installation interval.
   Stop admission and drain pending TCP and MQTT work on the original
   image and ledger. Check for stranded leases and poisoned sessions.
   Drain ingestion, correction, publication, semantic and projection
   workers before migrations 0074 and 0075. Plan exclusive locks for
   the result key replacement, validation scans and current-state index.
   Budget time and space for all pilot outputs. Migration 0074 enqueues
   the original and every retained correction with the knowledge available
   at migration. Backfill uses committed revision evidence without running
   the guest. The new execution fingerprint cannot issue further corrections
   for batches pinned to the previous fingerprint. A conflicting marker or
   incomplete proposal stops the migration. Preserve the accepted bytes,
   contexts, history and cursors.
2. Keep the [correction grants](#decoded-corrections). Triggers use invoker
   privileges. The normaliser and correction writer need SELECT on
   `ingestion.accepted_messages` and `ingestion.canrover_normalisations`,
   INSERT on `ingestion.decoded_message_results` and
   `ingestion.decoded_observations`, USAGE on `history` and INSERT on
   `history.semantic_work`. For position validation, all decoded observation
   writers need SELECT on the five result marker key columns,
   `canrover_message_id` and `observation_count`. Keep USAGE on `metadata`
   and EXECUTE on `metadata.is_valid_identifier(text)`. Both normalisation
   and correction require EXECUTE on `ingestion.canrover_frame_span(jsonb)`.
3. The correction writer also needs SELECT on `ingestion.canrover_corrections`,
   USAGE on `projection`, SELECT on `projection.current_properties`,
   SELECT and INSERT only on `tenant_id` of `projection.tenant_heads`,
   and INSERT on `projection.pending_changes`. The targeted conflict check
   requires SELECT on the pending primary key columns (tenant, message,
   package ID/version, output index, binding ID/revision and event basis).
   Identity generation requires no sequence rights. The queue trigger locks
   hot sources with `FOR SHARE`. Give the writer SELECT on
   `history.asset_property_changes` and UPDATE only on the generated
   `runtime_lock_guard` columns of this table and the tenant heads. Keep
   progress and history fields read-only. Verify these grants with
   [PUBLIC execution revoked](postgres-runtime-grants.md#scope-and-authority).
   Give applications no new access.
4. Rebuild the server and sibling workers from one lockfile. Start the
   matching replay worker, [semantic worker](semantic-worker.md) and
   [projector](current-property-state.md#privileges) before resuming
   writers. Commission a fresh synthetic assignment with the admitted
   combined guest and matching execution fingerprint for new inputs
   and corrections.
   Check [retained outcomes](semantic-worker.md#inspect-retained-outcomes)
   for missing or incompatible bindings. Do not infer the target from a
   payload identifier.
5. Run the [admitted worker tests](../../contracts/mqtt/canrover/v1/VERIFY.md#telemetry-custody).
   Check the [Inspect example](../../crates/server/src/mqtt_ingestion/canrover/tests/telemetry/inspect.rs)
   through the existing current and history routes with fresh
   `telemetry.read`. Raw `0x13f8` gives 5,112 × 0.01 V = 51.12 V, good.
   A separate frame six milliseconds later starts the new installation.
   Raw `0x2711` gives 100.01 V, uncertain. Deny a different tenant or a
   revoked grant.
6. For CANRover v1 use `1 + floor(source.output_index / 2048)` to read
   the decode revision. The remainder is the output ordinal.
   `binding_revision` identifies the installation decision. Compare the
   [late anchor](../../crates/server/src/mqtt_ingestion/canrover/tests/telemetry/publication/corrections/inspect.rs)
   before and after projection and rebuild. Keep both histories. Match
   tenant, message and decode revision to private normaliser evidence.
   For boot-relative time require null source UTC on both revisions.
   The event basis changes from `estimated` to `anchored`.
7. For recovery stop writers and preserve both ledgers and queues.
   Keep the previous image for recovery against its exact schema only.
   Resume with compatible readers and workers. Never rewrite a fingerprint,
   downgrade the schema, edit old interpretations or resend a batch as
   new input.
