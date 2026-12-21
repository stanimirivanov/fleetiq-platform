# NATS for device MQTT and internal work

## TL;DR

- **Consider NATS for device MQTT** with a verified MQTT 3.1.1 fleet when
  an installation already operates JetStream or needs native NATS subscribers.
  Rule it out for MQTT 5 or MQTT shared subscriptions. Devices that require
  proof of FleetIQ acceptance need a separate application receipt.
- **Keep internal work in PostgreSQL** with the existing transactions and workers. A durable
  stream could serve independent readers of committed facts. It cannot
  replace the checks that authorize the next state transition.

Research snapshot, 21 December 2026. Platform revision `87aa443d90c9`.
This is a source review. No broker or hardware benchmark was run.

## Decision 1 — Device MQTT

The latest stable [nats-server v2.15.4](https://github.com/nats-io/nats-server/releases/tag/v2.15.4)
includes MQTT and JetStream under [Apache-2.0](https://github.com/nats-io/nats-server/blob/v2.15.4/LICENSE).
The [2025 CNCF and Synadia agreement](https://www.cncf.io/announcements/2025/05/01/cncf-and-synadia-align-on-securing-the-future-of-the-nats-io-project/)
kept NATS in CNCF. [CNCF records graduation on 2 November 2026](https://www.cncf.io/projects/nats/).
[Maintainers](https://github.com/nats-io/nats-general/blob/main/GOVERNANCE.md#project-decision-making-and-voting)
decide by public consensus with one vote per organization in formal votes.

| Device requirement | What the server offers |
|---|---|
| Protocol and QoS | The [native MQTT listener](https://docs.nats.io/learn/mqtt/) accepts 3.1.1 and rejects 5. [v2.10.0](https://github.com/nats-io/nats-server/releases/tag/v2.10.0) added QoS 2. The [publish path](https://github.com/nats-io/nats-server/blob/v2.15.4/server/mqtt.go#L4559-L4584) implements 0, 1 and 2. Check [reject and downgrade settings](https://docs.nats.io/reference/config/mqtt/). [Native NATS publishes reach MQTT devices at QoS 0](https://docs.nats.io/learn/mqtt/qos-sessions-and-retained), even for a QoS 2 subscription. |
| Shared subscriptions | No MQTT `$share/group/filter` distribution in the [tagged parser](https://github.com/nats-io/nats-server/blob/v2.15.4/server/mqtt.go#L5736-L5772) or [topic conversion](https://github.com/nats-io/nats-server/blob/v2.15.4/server/mqtt.go#L6626-L6705). See [feature request #6859](https://github.com/nats-io/nats-server/issues/6859). Backend NATS clients can use a [shared pull consumer](https://docs.nats.io/learn/jetstream/worker-pool). |
| Offline devices | [Non-clean sessions](https://docs.nats.io/learn/mqtt/qos-sessions-and-retained) resume subscriptions and pending QoS 1/2 deliveries by stable client ID. A clean session clears prior session state. RETAIN keeps one value per topic, cleared by an empty retained publish. Wills can signal abnormal disconnects. |
| Persistence | JetStream is required. [File streams](https://github.com/nats-io/nats-server/blob/v2.15.4/server/mqtt.go#L1462-L1558) hold session, retained and handshake state. The [internal delivery stream](https://github.com/nats-io/nats-server/blob/v2.15.4/server/README-MQTT.md#streams) uses interest retention. Provision a separate bounded application stream for replayable ingress. |

### What a device acknowledgement proves

[The broker](https://github.com/nats-io/nats-server/blob/v2.15.4/server/mqtt.go#L5028-L5068)
can send PUBACK or PUBCOMP even after dropping a publish on a permission
failure. The normal MQTT store acknowledgement also says nothing about a
separate ingress stream or PostgreSQL. [Core NATS](https://docs.nats.io/learn/core-nats/publish-subscribe)
can miss traffic while the adapter is down. Test stream-full and offline
adapter cases. If device firmware requires durable acceptance, have it retry
with a stable event ID until the adapter confirms the exact SQL commit.
Require an explicit device deduplication contract across reconnects.

### Isolation and operating cost

Use [TLS, per-device MQTT-only credentials and subject ACLs](https://docs.nats.io/learn/mqtt/auth-and-clustering).
Restrict each principal to its commissioned uplink and reply path. Bind the
authenticated account and allowed [converted subject](https://docs.nats.io/learn/mqtt/topics-and-subjects)
to a tenant/device route, then revalidate current admission in the host.
Treat payloads and client IDs as untrusted. Test wildcard expansion, retained
replay, credential rotation and cross-tenant denials, including the
[previous replay ACL defect](https://github.com/nats-io/nats-server/security/advisories/GHSA-7qmq-8cc4-hxwg).

One binary still needs persistent storage.
For one-node failure tolerance use three independently placed servers,
unique names and explicit `mqtt.stream_replicas: 3`. Verify effective replicas
on existing streams and separately on ingress. [Clustered retained reads and
client-ID eviction can lag](https://docs.nats.io/learn/mqtt/auth-and-clustering).
[R3 needs two votes](https://docs.nats.io/learn/clustering/replication-and-r3)
and stores three copies. Default file synchronization is every two minutes.
Test `sync_interval: always` against the power-loss budget and write latency.
Operate disk quotas, backups, restore drills, certificates, upgrades and
[quorum and consumer monitoring](https://docs.nats.io/learn/monitoring/jetstream-health).

The [official image manifest record](https://github.com/docker-library/repo-info/blob/master/repos/nats/remote/2.15.4.md)
lists Linux arm/v6, arm/v7 and arm64/v8 for `nats:2.15.4`. Its arm64 transfer
is 6.9 MB compressed. [Upstream sizing](https://docs.nats.io/learn/deployment/sizing-and-resources)
suggests a few hundred MB for hundreds of light connections. The default 75%
memory-store limit measures a storage allowance. FleetIQ MQTT peak RSS on ARM
remains unknown. Measure process RSS, container memory, disk growth and
acknowledgement latency with TLS, offline backlogs, mass reconnect and node loss.

## Decision 2 — Durable processing after acceptance

The [live TCP turn](../../crates/ingestion/src/live_session/session/turn.rs)
already validates proposed effects. Processing-ready replies can leave early.
[Raw acceptance and exact replay input](../../crates/postgres/src/ingestion/replay/enqueue.rs)
commit together before [held replies](../adr/0164-bind-deferred-replies-to-durable-frame-acceptance.md).
The live owner then claims and completes that frame. Historical recovery
sends no replies. A new broker after acceptance cannot close an earlier
device-to-platform delivery gap.

| Boundary | Durable work and completion today |
|---|---|
| [Replay](../adr/0115-persist-fenced-stateful-protocol-replay.md) | [Claim](../../crates/postgres/src/ingestion/replay/claim.rs) selects the next turn per tenant/session for the pinned execution identity. [Completion](../../crates/postgres/src/ingestion/replay/completion.rs) locks session and work, validates generation, lease and exact input, then commits the decoded marker, ordered batch (possibly empty), completion receipt and successor sequence/state together. Exact retries compare outputs and next state. |
| [Semantics](../adr/0118-run-durable-semantic-processing.md) | An [insert trigger](../../migrations/0035_durable_semantic_work.sql) queues each decoded observation with its time basis and knowledge cutoff. [The worker](../../crates/postgres/src/history/work/completion.rs) pins binding selection before append, checks active tenant and lease generation, then commits immutable history and completion together. Unresolved or exhausted work remains visible. |
| [Current properties](../adr/0121-materialize-durable-current-property-state.md) | [History insertion queues interpretation references](../../migrations/0037_current_property_projection.sql). Under a tenant lock, up to 100 are removed atomically with event-time and full-identity winner arbitration and checkpoint advancement. Rebuild uses a consistent snapshot. [SSE](../operations/property-live-updates.md) reads latest state on demand and can coalesce revisions. |
| [Calculators](../operations/analytics-worker.md) | [Scheduling](../../crates/postgres/src/calculator_work.rs) inserts up to 32 finalized windows with cursor advancement. [Analytics](../../crates/server/src/analytics_worker.rs) claims one, reuses pinned preparation and commits the terminal evaluation and outputs with fenced completion. One-shot calculation is separate. |
| [Alerts](../adr/0131-evaluate-durable-alert-lifecycles.md) | An independent [selection loop](../../crates/postgres/src/alerts.rs) finds unreceipted evaluations under rule and tenant locks. There is no per-event alert lease. Receipt, checkpoint, optional transition and notification intent commit together. Historical, one-shot or out-of-order evidence cannot trigger live notifications. [Destination-specific incidents](../../crates/postgres/src/alert_delivery.rs) have separate fenced retries, refresh and resolution [reconciliation](../adr/0134-deliver-durable-alert-notifications.md). |

### Where crashes matter

Publishing before SQL commit can expose rolled-back
facts. Publishing afterward can lose work on a crash. [Atomic batch publish](https://docs.nats.io/release-notes/upgrade-to-2.12)
covers a stream only. Acknowledging a delivery before SQL commit can skip an
effect. Committing first allows redelivery if the worker dies before ACK.
[Double ACK](https://docs.nats.io/learn/jetstream/delivery-and-acknowledgment)
confirms broker progress. [Message ID deduplication](https://docs.nats.io/learn/jetstream/publishing)
defaults to two minutes. Neither protects an external transaction across retries.

If independent readers justify a log, first mirror one type of committed fact
to a reader with no production effects. Insert a versioned, tenant-scoped
[outbox reference](https://docs.aws.amazon.com/prescriptive-guidance/latest/cloud-design-patterns/transactional-outbox.html)
in its owning transaction.
Relay unsent rows with a stable event ID, wait for PubAck, then mark sent.
On ambiguous failure retry the same ID. Use [Limits retention](https://docs.nats.io/learn/jetstream/retention-policies)
and a durable pull consumer per reader. WorkQueue removes acknowledged items
and disallows overlapping consumers. Bound retention to a tested outage
budget and reconcile gaps from SQL. Commit a unique consumer/tenant/event
receipt with each effect, compare content on conflict, then ACK.

Stream order cannot substitute for session sequence, event time or rule
activation. Parallel deliveries can finish out of order. Recheck tenant
authority, ownership, predecessor and [generation fences and pause controls](../operations/work-recovery.md)
in PostgreSQL. Keep sensitive bytes out of subjects. Test late commits, duplicate
delivery after the deduplication window, stale leases and tenant suspension.
Keep existing workers authoritative so the shadow reader can be stopped safely.

### When to reconsider

In the [warm synthetic PostgreSQL fixture](../operations/alert-selection-measurements.md),
the pending selector median rose from 0.214 to 114.947 ms at 32,768 historical
rows. A consuming turn took 685.185 ms there. Investigate receipt scans first.
The [diagnostic samples](../operations/work-diagnostics.md) cannot establish
total lag. Compare sustained arrival and drain rates, oldest eligible age,
p99 stage delay, lock waits, WAL and recovery time at target load. Revisit
only if SQL tuning still misses the agreed budget or multiple readers need
independent replay. Charge the comparison for outbox writes, replicas,
reconciliation and a second recovery procedure.
