# MQTT brokers for FleetIQ device traffic

## TL;DR

- Pilot **Eclipse Mosquitto with SQLite** on a single host. Keep a separate
  application receipt if losing an acknowledged event is unacceptable. Its
  default SQLite batching leaves a crash window.
- For replicated queues, test **RabbitMQ** if one long-lived subscriber is
  sufficient, or **licensed EMQX** if shared subscriptions also need durable
  storage. VerneMQ clusters do not replicate offline messages by default.
- For a managed pilot, **AWS IoT Core** costs about **$13.14** for the
  example month below. **EMQX Cloud Serverless** costs **$3.16** at the
  specified traffic volume, with a fixed queue limit and no Durable Session
  feature. Neither price buys proof of a FleetIQ commit.

Research snapshot, 21 December 2026. These are candidate releases and
documented capabilities. No broker, image, cloud account or ARM board was
run. See [NATS and internal work](mqtt-nats-research.md) for the separate
JetStream decision.

## What the broker must protect

Assume MQTT 3.1.1 and 5 devices publishing at QoS 1 to an external broker.
Use one ordinary MQTT 5 subscription at QoS 1, stable client ID, Clean Start
false and a nonzero Session Expiry Interval covering the expected outage.
Check Session Present on reconnect. Recreate a missing subscription and
report a possible gap. [MQTT 5 §§3.1, 3.2 and 4.3.2](https://docs.oasis-open.org/mqtt/mqtt/v5.0/os/mqtt-v5.0-os.html)
allow the broker to send PUBACK before onward delivery. A resumable session
can still live entirely in RAM. A retained value cannot replay an event log.

Have the adapter acknowledge delivery after
[raw acceptance and replay work commit](../../crates/postgres/src/ingestion/replay/enqueue.rs).
Where the device needs confirmation, have it keep and retry the event until
it receives an authenticated application receipt. Bind a stable event key
to the admitted tenant and device, reject changed content under the same key
and reissue a lost receipt for an exact retry. This requires a
[deduplication contract](../adr/0029-append-accepted-messages-idempotently.md)
across reconnects. A packet ID alone is insufficient. Verify
[reply gating](../adr/0164-bind-deferred-replies-to-durable-frame-acceptance.md)
before enabling the receipt. Shared subscribers also need a plan to preserve
per-device sequence and state ownership.

## Self-hosted choices

The comparison below summarizes the linked release evidence in each section.
The [NATS research](mqtt-nats-research.md) covers the separate MQTT listener.

| Candidate | MQTT | QoS | Shared subscriptions | What survives a node loss? |
|---|---|---|---|---|
| Mosquitto | 3.1.1, 5 | 0–2 | Yes | No native community failover. Recover the volume up to its last durable write. |
| EMQX | 3.1.1, 5 | 0–2 | Yes | Cluster licence and replicated durable sessions required for the proposed HA use. |
| NATS Server | 3.1.1 | 0–2 | No | JetStream quorum if configured. Native NATS to MQTT is QoS 0. |
| VerneMQ | 3.1.1, 5 | 0–2 | Yes | Cluster routing can continue while a failed node's queue is unavailable. |
| NanoMQ | 3.1.1, 5 | 0–2 | Yes | No verified replicated subscriber queue. |
| HiveMQ CE | 3.1.1, 5 | 0–2 | Yes, at most 1 | No CE cluster. Recovery depends on the local store. |
| RabbitMQ | 3.1.1, 5 | 0–1 | No | Quorum queues can survive minority loss. Retained values are separate. |
| rumqttd | 3.1.1, 5 handlers | 0–2 | Yes | No verified replicated or restart-safe session store. |

The licenses below apply to the named
broker source. A registry tag identifies a distribution, which can include
other licensed components. Check its notices before redistribution. Two
particularly consequential commercial restrictions are called out below.

### Eclipse Mosquitto 2.1.4

[EPL-2.0 or EDL-1.0 / BSD-3-Clause](https://github.com/eclipse-mosquitto/mosquitto/blob/v2.1.4/LICENSE.txt).
[MQTT versions](https://mosquitto.org/), [QoS 0–2](https://mosquitto.org/man/mqtt-7.html)
and [shared subscriptions](https://github.com/eclipse-mosquitto/mosquitto/blob/v2.1.4/src/subs.c#L111-L125)
are available. [Cluster failover belongs to Pro](https://www.cedalo.com/documents/mosquitto-os-pro-feature-comparison.pdf#page=2).
One process and one volume make this the simplest local trial.

Replace the [anonymous listener and HTTP configuration](https://github.com/eclipse-mosquitto/mosquitto/blob/v2.1.4/docker/2.1-alpine/mosquitto.conf)
with private TLS, authentication and [topic ACLs](https://mosquitto.org/documentation/plugins/acl-file/).
The [Alpine build ships the SQLite plugin](https://github.com/eclipse-mosquitto/mosquitto/blob/v2.1.4/docker/2.1-alpine/Dockerfile#L79).
Mount its database on persistent storage. Select **one** persistence method.
[Built-in snapshots](https://mosquitto.org/man/mosquitto-conf-5.html) default
off and save every 1,800 seconds when enabled. The alternative
[SQLite plugin](https://mosquitto.org/documentation/persistence/sqlite/)
defaults to five-second batches and normal sync. Test abrupt power loss
under the chosen settings. The default queue holds 1,000 pending QoS 1/2
messages per client above those in flight.

### EMQX 6.3.3

[BSL 1.1](https://github.com/emqx/emqx/blob/6.3.3/LICENSE) applies to the
unified edition. The ordinary production grant covers a single node and
excludes hosted or embedded provision to third parties. The version converts
to Apache-2.0 after four years. A source build does not waive the restriction.
Confirm commercial terms before bundling FleetIQ or offering it as a service.
[Clustering requires a license file](https://github.com/emqx/emqx/blob/6.3.3/README.md#license-requirement-for-clustering-v590)
and [commercial licensing for the normal business case](https://www.emqx.com/en/content/license-faq).

[QoS 0–2](https://docs.emqx.com/en/emqx/latest/get-started/messaging/mqtt-concepts.html)
and [shared subscriptions](https://docs.emqx.com/en/emqx/latest/get-started/messaging/mqtt-shared-subscription.html)
are supported. Ordinary sessions live in RAM. Enable
[`durable_sessions.enable`](https://docs.emqx.com/en/emqx/latest/guides/durability/durability_introduction.html)
for disk-backed sessions. Durable Storage supports shared sessions from 6.0.
Budget for local disks, RocksDB, replica placement, Raft quorum, retention
and [replica management](https://docs.emqx.com/en/emqx/latest/guides/durability/managing-replication.html).

### VerneMQ 2.2.1

[Apache-2.0 source](https://github.com/vernemq/vernemq/blob/2.2.1/LICENSE.txt)
includes [QoS 0–2, sharing, clustering and offline storage](https://github.com/vernemq/vernemq/blob/2.2.1/README.md).
[Official binaries and Docker images](https://vernemq.com/downloads/) carry
an EULA and require a paid subscription for production. A source build
puts reproducible packaging and updates on the operator.

[LevelDB is the default](https://github.com/vernemq/vernemq/blob/2.2.1/apps/vmq_generic_msg_store/priv/vmq_generic_msg_store.schema#L11).
The [cluster guide](https://github.com/vernemq/vmq-docs/blob/969f421b71be19aeed5731249c596f4c8f989d93/clustering/introduction.md#L89)
warns that removing a stopped node loses its unreplicated offline queues.
Drain before removal. Align [offline and online queue bounds](https://github.com/vernemq/vmq-docs/blob/969f421b71be19aeed5731249c596f4c8f989d93/configuration/options.md#L39-L61)
to avoid drops on reconnect.

### NanoMQ 0.25.7

[MIT source](https://github.com/nanomq/nanomq/blob/0.25.7/LICENSE.txt).
The [protocol notes](https://github.com/nanomq/nanomq/blob/0.25.7/README.md)
exclude MQTT 5 AUTH and server redirection. The
[subscription handler](https://github.com/nanomq/nanomq/blob/0.25.7/nanomq/sub_handler.c#L221-L324)
handles sharing and QoS 0–2. Select [Slim or Full](https://github.com/nanomq/nanomq/blob/0.25.7/docs/en_US/installation/docker.md)
for TLS and SQLite. The basic image lacks both.

The documented SQLite uses include [retained messages](https://github.com/nanomq/nanomq/blob/0.25.7/docs/en_US/tutorial/retain-msg-persistence.md)
and [bridge caching](https://github.com/nanomq/nanomq/blob/0.25.7/docs/en_US/config-description/broker.md).
I found no corresponding guarantee for restoring a subscriber's complete
queue after restart or replicating sessions across nodes. Treat it as a
single edge bridge until those tests pass. Operating a second bridge also
adds a second queue and reconnect policy.

### HiveMQ Community Edition 2026.6

[Apache-2.0](https://github.com/hivemq/hivemq-community-edition/blob/2026.6/LICENSE),
[MQTT 3.1.1 and 5 with QoS 0–2](https://github.com/hivemq/hivemq-community-edition/blob/2026.6/README.adoc).
[Shared subscriptions](https://github.com/hivemq/hivemq-community-edition/wiki/Shared-Subscriptions)
downgrade QoS 2 to 1. [CE has no clustering](https://community.hivemq.com/t/error-9010-port-already-in-use/1591).
Keep the [default file persistence](https://github.com/hivemq/hivemq-community-edition/blob/2026.6/src/main/java/com/hivemq/configuration/entity/PersistenceEntity.java#L38-L44)
on a volume. [In-memory mode](https://github.com/hivemq/hivemq-community-edition/wiki/Configuration)
loses queued state on shutdown. Budget for [Java 21 or later](https://github.com/hivemq/hivemq-community-edition/blob/2026.6/src/distribution/bin/run.sh),
heap and native memory, garbage collection and access-control extensions.

### RabbitMQ 4.4.2 with rabbitmq_mqtt

[MPL-2.0 server and core plugins](https://github.com/rabbitmq/rabbitmq-server/blob/v4.4.2/LICENSE)
include [clustering](https://www.rabbitmq.com/docs/clustering). Enable the
[MQTT plugin](https://www.rabbitmq.com/docs/mqtt). It supports QoS 0/1
and lacks shared subscriptions. QoS 2 publishes downgrade to 1 for 3.1.1
and disconnect a 5 client. Retained values are node-local.

For long-lived, nonzero-expiry subscribers set
[`mqtt.durable_queue_type = quorum`](https://www.rabbitmq.com/docs/mqtt#quorum-queues)
before creating queues. Default classic queues lack replication. Provision
at least three replicas, monitor disk and majority availability and test
node loss. [Quorum queues](https://www.rabbitmq.com/docs/quorum-queues)
are a stronger fit for a few long-lived adapters than a large population of
short-lived device subscriptions. Check MQTT slash-to-dot topic conversion
against authorization rules.

### rumqttd 0.20.0

[Apache-2.0](https://github.com/bytebeamio/rumqtt/blob/rumqttd-0.20.0/LICENSE).
The [broker](https://github.com/bytebeamio/rumqtt/blob/rumqttd-0.20.0/rumqttd/src/server/broker.rs)
has v4 and v5 handlers. Its cluster startup is commented out.
The [router](https://github.com/bytebeamio/rumqtt/blob/rumqttd-0.20.0/rumqttd/src/router/routing.rs#L578-L697)
handles QoS 0–2 and [shared groups](https://github.com/bytebeamio/rumqtt/blob/rumqttd-0.20.0/rumqttd/src/router/shared_subs.rs).
Disconnected [session state](https://github.com/bytebeamio/rumqtt/blob/rumqttd-0.20.0/rumqttd/src/router/graveyard.rs#L8-L31)
and [bounded log segments](https://github.com/bytebeamio/rumqtt/blob/rumqttd-0.20.0/rumqttd/src/segments/mod.rs#L20-L31)
live in memory. Do not count on restart recovery. A Rust operator would
own ARM packaging and recovery engineering. Keep it out of the durable
subscriber pilot.

## ARM distribution and memory evidence

Links below point to Docker Hub tag metadata. Platforms are Linux entries
in `images[]` checked on the snapshot date. All six matched tags also list
amd64. Record the full digest before deploying. A build target or a registry
entry alone cannot verify operation on a specific board.

| Published image | Linux ARM platforms | RAM evidence and sizing limits |
|---|---|---|
| [eclipse-mosquitto:2.1.4-alpine](https://hub.docker.com/v2/repositories/library/eclipse-mosquitto/tags/2.1.4-alpine) | arm/v6, arm64/v8 | 23.13 MiB idle resident set size (RSS) in the external test below. [Heap and queue caps](https://mosquitto.org/man/mosquitto-conf-5.html) control different resources. Include SQLite and TLS in the test. |
| [emqx/emqx:6.3.3](https://hub.docker.com/v2/repositories/emqx/emqx/tags/6.3.3) | arm64 | [Vendor sizing, p. 10](https://assets.emqx.com/resources/datasheet/EMQX%20Platform%20Datasheet.pdf#page=10) gives 4 GB for functional validation and 32 GB in its recommended configuration. These size hosts. |
| [vernemq/vernemq:2.2.1](https://hub.docker.com/v2/repositories/vernemq/vernemq/tags/2.2.1) | arm64 | 128.54 MiB idle in the earlier unpinned test only. Include [LevelDB's separate memory budget](https://github.com/vernemq/vmq-docs/blob/969f421b71be19aeed5731249c596f4c8f989d93/configuration/storage.md#L5-L16), [per-connection buffers and kernel sockets](https://github.com/vernemq/vmq-docs/blob/969f421b71be19aeed5731249c596f4c8f989d93/guides/not-a-tuning-guide.md#L7-L17). |
| [emqx/nanomq:0.25.7-slim](https://hub.docker.com/v2/repositories/emqx/nanomq/tags/0.25.7-slim) | arm/v7, arm64 | [Vendor test](https://nanomq.io/docs/en/latest/test-report.html) reports roughly 1,400 kB at startup for an old 0.2.5 configuration with 16 workers. 13.89 MiB idle in the newer Slim test below. |
| [hivemq/hivemq-ce:2026.6](https://hub.docker.com/v2/repositories/hivemq/hivemq-ce/tags/2026.6) | arm64/v8 | [HiveMQ staff](https://community.hivemq.com/t/dimensioning-of-a-hivemq-ce-broker/1248) suggested an 8 GB host for a 2022 case with 500 publishers and 500 subscribers. 475.98 MiB idle in the external test below. |
| [rabbitmq:4.4.2](https://hub.docker.com/v2/repositories/library/rabbitmq/tags/4.4.2) | arm/v7, arm64/v8 | [Production minimum](https://www.rabbitmq.com/docs/production-checklist) is 4 GiB per node. A three-node trial at that floor needs 12 GiB across hosts. |
| [bytebeamio/rumqttd:0.19.0](https://hub.docker.com/v2/repositories/bytebeamio/rumqttd/tags/0.19.0) | amd64 only | No ARM manifest or matching [0.20.0 release](https://github.com/bytebeamio/rumqtt/releases/tag/rumqttd-0.20.0) image found in the [tag list](https://hub.docker.com/v2/repositories/bytebeamio/rumqttd/tags). 65.79 MiB idle in an earlier unpinned test only. The [example](https://github.com/bytebeamio/rumqtt/blob/rumqttd-0.20.0/rumqttd/rumqttd.toml#L6-L19) sets a retention limit of ten 100 MiB segments. |

**How to read the memory numbers.** The [Serengeti authors' comparison](https://github.com/rodneyosodo/serengeti/blob/c0616a075a6f9418760ff8a264e17381ea6c80ea/README.md)
reports process VmRSS at 1,000 connected idle clients on a Ryzen 7 5700U
with authentication disabled and memory-backed tests. See their
[container selection](https://github.com/rodneyosodo/serengeti/blob/c0616a075a6f9418760ff8a264e17381ea6c80ea/benchmark/compose.yaml).
The newer run failed to establish that idle load for VerneMQ and rumqttd.
Their two figures come from the [earlier run](https://github.com/rodneyosodo/serengeti/blob/648a5d2e164a7aaa74f606d9e2645e00fb683141/README.md)
and do not establish footprints for the named releases. These are measurements
from a competing broker project. Treat them as planning clues only. Do not rank
them against vendor host requirements or budget for production from idle RSS.

Measure each finalist on the target ARM board with the same TLS, disk
sync and queue settings. Record idle and peak process RSS, container
memory including cache, CPU, disk growth, p99 receipt delay, duplicate
count and missing event IDs. Repeat while the subscriber is offline, on
reconnect, after abrupt restart and during a node failure. At 50 events
per minute a 30-minute outage creates 1,500 pending uplinks before retries.
A 1,000-message queue covers only 20 minutes at that rate. Reconcile from
device IDs through committed rows and returned receipts.

## Managed pilot prices

These are commercial subscriptions under the [AWS service terms](https://aws.amazon.com/service-terms/)
and [EMQX Cloud service agreement](https://www.emqx.com/en/policy/legal-terms).
The provider controls the deployed version, upgrades and cluster topology.
There is no customer broker image, ARM platform or broker
RAM allocation to size. Verify TLS client compatibility on the device.

**Example billing month**. Assume 30 days, 50 continuously connected
devices, one FleetIQ subscriber and one subscription per client. Stagger
one 1 KiB uplink per device per minute. Each yields one 256-byte application
receipt. Both use QoS 1 and have one receiver. This gives 2,203,200 client
minutes, 2,160,000 events and 8,640,000 PUBLISH transfers counting both
directions through the broker. All individual packets fit one 5 KB unit.
The payload alone totals 5,529,600,000 bytes. Treat **6 GiB total metered
traffic** as an explicit scenario input including overhead, to be replaced
with actual meter readings.

| Service and region | USD calculation for this month |
|---|---|
| AWS IoT Core, US East (N. Virginia), `us-east-1` | [Regional rates](https://pricing.us-east-1.amazonaws.com/offers/v1.0/aws/AWSIoT/current/us-east-1/index.json) are $0.08 per million connection minutes and $1 per million messages at this tier. [Metering](https://aws.amazon.com/iot-core/pricing/additional-details/) adds 4,320,000 client PUBACKs, 51 CONNECTs and 51 SUBSCRIBEs. Service PUBACKs are exempt. `2.2032 × 0.08 + 12.960102 × 1` = **$13.14** before AWS credits. |
| EMQX Cloud Serverless, North America | [Pricing](https://docs.emqx.com/en/cloud/latest/price/pricing.html) includes one million session minutes and 1 GiB of public traffic, then $2 per million minutes and $0.15 per GiB in both directions combined. `(2.2032 − 1) × 2 + (6 − 1) × 0.15` = **$3.16**. Allow paid usage or the deployment can stop at the free limit. |

Exclude taxes, paid support, other network and compute charges, rule
actions, integrations, storage outside the broker, extra subscribers,
retained publishes, retries and reconnects. [AWS bills in 5 KB increments](https://aws.amazon.com/iot-core/pricing/).
[EMQX](https://docs.emqx.com/en/cloud/latest/price/pricing.html) includes
offline persistent sessions in session minutes. Reprice the actual device
connection pattern and billable traffic before committing.

- **AWS IoT Core** offers a [99.9% regional commitment](https://aws.amazon.com/iot-core/sla/).
  [MQTT 3.1.1 and 5](https://docs.aws.amazon.com/iot/latest/developerguide/mqtt.html)
  support QoS 0/1, sharing and queued persistent sessions. A normal
  subscriber drains up to ten stored messages per second. Check the
  [3,600-second default expiry quota](https://docs.aws.amazon.com/general/latest/gr/iot-core.html)
  and request a nonzero MQTT 5 expiry. Operate per-device
  [certificates and policies](https://docs.aws.amazon.com/iot/latest/developerguide/certificate-policy-examples.html)
  and test offline delivery against account limits.
- **EMQX Cloud Serverless** lists [multi-zone operation, 99.9% uptime,
  MQTT 3.1.1/5, QoS 0–2 and sharing](https://docs.emqx.com/en/cloud/latest/price/plans.html).
  That plan explicitly excludes Durable Session. Ordinary
  [offline queues](https://docs.emqx.com/en/cloud/latest/deployments/deployment_settings.html)
  drop older messages when full. [Fixed limits](https://docs.emqx.com/en/cloud/latest/create/restriction.html)
  include 1,000 queued messages and ten publishes per second per client.
  Throttle receipt bursts and test recovery. The example 30-minute outage
  exceeds this queue, even with no broker failure.
