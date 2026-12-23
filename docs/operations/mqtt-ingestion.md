# Synthetic MQTT ingestion

## TL;DR

Keep publishers fenced until a single Linux adapter, the private broker and
the gateway pass [commissioning](protocol-route-commissioning.md#mqtt-gateway-commissioning).
Run `fleetiq-server ingest-mqtt` explicitly. Normal server startup, TCP and
Compose do not enable MQTT. This pilot supports the [synthetic v1 profile](../../contracts/mqtt/v1/README.md)
only. It makes no hardware, HA or production capacity claim.

## Install and authorize

1. Fence all writers and follow the [fingerprint rollout](protocol-replay.md#mqtt-first-receipt-and-rollout).
   Install the server, live and decode executors from the same immutable build.
   Migrate separately. Startup checks the exact ledger without DDL or HTTP.
2. Use a dedicated database role via private `DATABASE_URL`. Grant schema usage,
   ledger read, tenant, communication device, identifier, route, release,
   admission and artifact reads. Grant SELECT and INSERT on accepted messages,
   replay sessions, replay work and MQTT origins. Migration 0061 requires
   SELECT, INSERT and UPDATE on `ingestion.mqtt_subscriber_evidence` for this
   adapter. See [MQTT adapter evidence](ingestion-diagnostics.md#mqtt-adapter-evidence)
   for the HTTP reader grants and freshness limits. Verify tenant and session
   row locking, the two [column-level lock grants](protocol-replay.md#mqtt-first-receipt-and-rollout)
   and access to PostgreSQL transaction advisory locks. Deny management,
   origin changes, decoded writes and schema changes. The separate replay
   role needs its existing claim/completion permissions plus SELECT on MQTT
   origins for MQTT work. It needs no broker credentials.
3. Isolate one tenant, channel, gateway and adapter in a dedicated broker
   trust domain. Bind each certificate to its fixed client ID. Independently
   establish the effective exclusive permissions at connection, publication,
   subscription and delivery, including restored sessions. Enforce all
   [broker and spool limits](../../contracts/mqtt/v1/README.md#pilot-limits-and-recovery)
   before connecting. A subscriber cannot attest publisher identity or
   detect all broker-side transformations.
4. Mount the audited snapshot and TLS files read-only, with private key
   access restricted to the service account. Provision a private persistent
   local directory owned by the account with mode 0700. Allow only one owner
   across hosts. Require locking, durable rename and fsync. Keep the directory
   across restarts. Do not mount it into guests or the replay process.

## Configuration

Set `FLEETIQ_MQTT_CONFIG` to an absolute JSON file path. Each file is a
nonempty regular file of at most 64 KiB. Supply all fields below exactly
once. Unknown fields are rejected. The [drill](../../harness/mqtt/README.md#run-the-opt-in-ingest-drill)
illustrates a synthetic configuration.

| JSON field | Required value |
| --- | --- |
| `host`, `port` | Broker DNS name or IPv4 address covered by the certificate and numeric TLS port |
| `ca_file`, `certificate_file`, `private_key_file` | Absolute paths to private CA, adapter certificate chain and key in PEM format |
| `session_dir` | Absolute directory path for the exclusive adapter checkpoint |
| `broker`, `adapter_principal`, `adapter_client_id` | Trusted domain label, authenticated adapter label and fixed CONNECT identifier |
| `retired_uplinks` | Complete audited array of retired paths, empty only on fresh deployment |
| `mapping` | Object with `principal`, `client_id`, `uplink`, `tenant_id`, `asset_id`, `channel_id`, `authority`, `identifier`, numeric `route_revision`, `package_id`, `package_version`, lowercase SHA-256 hex `digest`, `world` set to `identity-v1` and numeric `policy_version` set to 1 |
| `grant` | Independent broker evidence with `broker`, `principal`, `client_id`, `uplink`, `receipt`, `adapter_principal`, `adapter_client_id` and boolean `active` set to true |

Use registered strings verbatim. Have the broker administrator export the
grant independently. Never infer it from the desired mapping. The process
loads the snapshot once. For revocation or a changed binding, fence both
directions externally, stop the process, reconcile and rotate the generation
using the [revocation procedure](protocol-route-commissioning.md#delivery-and-revocation).

## Run and recover

Start `fleetiq-server replay-worker` separately. Start `fleetiq-server ingest-mqtt`
and require `MQTT subscription ready` after the exact QoS 1 grant in the
current connection. Disable the HTTP health probe for this process.
Enable the gateway only after its receipt subscription is confirmed.

One live child validates the identifying turn. The host checks the route
again, commits the entire frame, origin and replay work, then reauthorizes
before subscriber PUBACK and again before publishing the receipt. An exact
retry confirms the original work. The separate worker validates the count
and empty state under its lease and never issues transport replies.

The adapter enforces a five-second exchange deadline, 1,024-byte packets
and ten publications per second in each direction. At exactly five seconds
expiry takes priority over a simultaneously ready confirmation. See the
[recovery evidence and limits](../development/mqtt-recovery.md). It uses MQTT 5 with
Clean Start false, 3,600-second session expiry, Receive Maximum one and
one outbound publication in flight. Alert on process exit, reconnects,
backlog pauses and poisoned work. New MQTT events stop at 1,000 pending
tenant replay records, 1 MiB of pending frames or 60 seconds of age.
The adapter timestamps each inbound PUBLISH before waiting for a subscription
grant. PostgreSQL evaluates age after taking the tenant admission lock.
Drain with compatible workers before resuming. Existing events may still
be confirmed. Inspect poison separately through protected work diagnostics.

SIGINT or SIGTERM interrupts database startup or the active connection and
callbacks. Startup and shutdown each have a five-second budget. Pool connections
limit lock waits to two seconds and statements to four. A timeout draining
live execution and closing the pool exits with an error. Treat interrupted
commits as uncertain. Keep the exact gateway record until a matching
application receipt arrives. Retryable
failures back off with jitter for up to six attempts. A denied delivery
isolates the route. Stop on unilateral session loss, damaged storage or an
unresolved outgoing publication. The adapter replaces a single interrupted
SUBSCRIBE matching the exact profile with a fresh request and requires its
QoS 1 grant before delivery. Other unresolved exchanges stop the route.
Reconcile broker queues, gateway records and durable history under audit
before resetting either side. Never replay
a saved receipt automatically or discard unconfirmed work to restore service.
