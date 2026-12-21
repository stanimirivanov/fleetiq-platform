# A second device ingestion path over MQTT

## TL;DR

- **Pilot both MQTT 3.1.1 and 5.0 on an external Eclipse Mosquitto broker.** Use 5.0 for the
  FleetIQ subscriber and new devices, 3.1.1 only for qualified devices. Start on a private
  network with one broker, one tenant/channel subscriber and QoS 1. This is a deliberately
  non-HA experiment. Keep TCP working unchanged.
- **Check the device first.** Can it keep an event and its stable key until a FleetIQ
  application receipt arrives? If it deletes data on the broker's PUBACK, a subscriber cannot
  promise durable acceptance to that device. Keep such trackers on their proven path or qualify
  a gateway with a durable spool. A broker-custody-only service would need a separate explicit
  product decision.
- **Keep PostgreSQL authoritative.** Reuse the current raw frame plus replay-work commit and
  the separate fenced completion transaction. No NATS in either position for the pilot. Do not
  embed a broker, add broker access to Wasm, or make MQTT a command API.
- **No exception requested** to durable acceptance, immutable caller-assigned identity,
  independent admission/registration/activation/authentication, tenant and action checks, or
  dependency policy. New decisions requiring review are identified below. No code, installed
  service, contract, dependency or ADR status changes follow from this note.

| Research question | Evidence and detail |
| --- | --- |
| A. Which versions, devices and Rust clients? | [Protocol comparison, device evidence and client selection](mqtt-protocol-research.md) |
| B. Which broker and at what cost? | [Broker editions, licences, HA, delivery, resources, ARM and managed pilot costs](mqtt-brokers-research.md) plus [NATS MQTT](mqtt-nats-research.md) |
| C. Does NATS belong at the edge or inside the platform? | [NATS MQTT and JetStream transaction analysis](mqtt-nats-research.md) |
| D. How would FleetIQ change? | [Port](#the-common-ingestion-port), [identity](#exact-identity-through-a-crash), [code changes](#repository-change-map) and [rollout](#deployment-qualification-and-recovery-plan). Names and budgets are illustrative. |

Research snapshot, 21 December 2026, platform source `87aa443` (PR #720).
This is a design proposal. ADRs 0111–0117 and 0164 are marked Proposed.
References describe existing code or design context, without changing their
status. No broker tests, client builds, hardware qualification or production
changes were performed.

### Why start here?

| Requirement | First choice | Change the decision if… |
|---|---|---|
| Current TCP devices | Leave the bounded TCP path in service. | A tested MQTT profile meets the same required device-loss budget. Firmware support alone is insufficient. |
| New mixed fleet | Mosquitto with its SQLite persistence plugin, private TLS and explicit ACLs. | Replicated queues are mandatory, or native device receipts require control of the publisher handshake. |
| HA required from day one | Compare managed AWS IoT Core with self-hosted RabbitMQ quorum queues for a few stable adapter subscriptions. | Durable shared subscriptions are essential. Price licensed EMQX and test failure behavior before adoption. |
| Internal worker handoff | Existing PostgreSQL leases and transactions. | Tuning fails a measured backlog/recovery target or independent replay consumers justify an outbox. |

## Where acknowledgement ends

The [glossary](../../GLOSSARY.md) separates protocol acknowledgement, durable acceptance and
processing.
[MQTT 5 §§3.3–3.4, 4.3–4.4](https://docs.oasis-open.org/mqtt/mqtt/v5.0/os/mqtt-v5.0-os.html)
and [3.1.1 §§4.3–4.4](https://docs.oasis-open.org/mqtt/mqtt/v3.1.1/os/mqtt-v3.1.1-os.html)
describe transfers between adjacent peers. A broker independently accepts an inbound PUBLISH
and delivers a new PUBLISH to each subscriber. The two packet identifiers have independent
lifetimes. Even QoS 2 cannot join those exchanges to a database commit.

```mermaid
sequenceDiagram
    participant D as Device or gateway with spool
    participant B as External broker
    participant M as MQTT adapter
    participant I as Trusted ingestion host
    participant P as PostgreSQL
    D->>B: QoS 1 telemetry, stable event key K
    B-->>D: PUBACK for broker hop only
    B->>M: QoS 1 delivery, manual ACK enabled
    M->>I: Scoped delivery and exact frame
    I->>I: Authenticate binding, resolve route, validate isolated proposal
    I->>P: First receipt, immutable frame and replay input
    P-->>I: Committed exact work or matching original
    I-->>M: Invoke bound post-commit callback
    M-->>B: PUBACK for subscriber hop
    M->>B: Non-retained application receipt for K
    B-->>D: FleetIQ accepted K, device may clear spool
    Note over I,P: Recoverable decoding and fenced completion are separate
```

The first PUBACK **can precede** FleetIQ delivery, including when there are no subscribers.
Arrows illustrate one ordering, never a cross-connection happens-before guarantee. A broker
acknowledgment means only what that broker promises, potentially in memory. Configure and
verify the subscriber and its persistent subscription before permitting publishers. QoS 1 on
**both** hops, verified SUBACK grant, no silent downgrade. Reject unsupported delivery
profiles. Use a fixed receipt topic and a versioned, bounded receipt containing the event key,
original payload SHA-256 and a closed outcome such as `accepted`. The sender must match both
key and bytes against its outstanding record, including after a lost response. No raw data,
tenant IDs or arbitrary response addresses. Trust the broker to protect receipt origin using
ACLs. If a broker administrator is outside that trust boundary, require independently
authenticated, replay-bound receipts and publisher envelopes before use.

A lost receipt is recovered by **republishing the same application event**, potentially as a
new MQTT packet. Reissue the receipt on a newly authorized exact retry. Each callback runs once
per live delivery, with no promise of exactly-once receipt delivery. Neither TCP replies nor
MQTT receipts come from historical replay. This avoids an outbound database queue in the first
profile. If delivery without publisher retry becomes mandatory, add a transactional receipt
outbox with target reauthorization, idempotent recipient, expiry, retry and revocation
semantics. It still cannot guarantee a device read the receipt.

### Topology decision

| Option | Who is trusted and what fails? | Decision |
| --- | --- | --- |
| Separate broker and outbound subscriber | Broker terminates device TLS, authenticates the publisher, enforces both sides of ACLs and can see, suppress, delay or forge data. FleetIQ authenticates the broker, validates its own scope and owns PostgreSQL writes. Broker gets no database role, package admission authority or operator token. | Pilot. Reuse an existing managed broker only after testing the same controls. Mosquitto keeps the local Compose path small and the protocol portable. |
| Embed a full broker in the backend process | The server now owns untrusted MQTT parsers, Internet-facing sockets, certificates, session state, retained data, quotas, patching and recovery alongside database credentials. Library auto-ACK still might precede commit. Replica changes become session failovers. | Reject for now. This expands the [trusted host](../architecture/README.md#trust-boundaries) and couples failure domains without solving receipt semantics by itself. |
| Dedicated MQTT termination service controlling publisher PUBACK | A trusted server-side handler could delay success until the exact FleetIQ commit. Requires demonstrable control of the **publisher** handshake, persistent sessions, packet reuse, timeout/disconnect behavior and load shedding. A broker hook that runs after ACK is insufficient. | Reconsider if required hardware treats PUBACK as its only deletion signal and cannot use a gateway. Assess maturity and availability before designing this much server functionality. |

The choice is conditional. If broker-node loss must be transparent, **do not promote the
standalone pilot**. Test a managed or licensed clustered option from the matrix with a real
node loss, including queued messages, subscriptions, credentials and authorized failover.
Multiple independent pods behind a Service, bridges or a shared database file are not proof of
replicated session state. The [product scope](../product/README.md) calls for measured
justification before expanding infrastructure.

## Commissioning and tenant isolation

Keep [device registration](../operations/metadata-registration.md),
[admission](../operations/protocol-package-admission.md),
[route activation](../operations/protocol-route-commissioning.md) and **credential binding** as
separately auditable decisions. MQTT adds an authenticated channel alongside the
identifier-only TCP mode in [ADR 0116](../adr/0116-accept-bounded-durable-tcp-sessions.md). It
does not upgrade the assurance of existing TCP sessions.

1. With current tenant `metadata.manage`, register the communication asset and exact
   issuer-scoped external identifier. Require a pre-existing, unique match. With
   `protocol.manage`, store and admit an exact release, digest, world and policy per
   [ADR 0112](../adr/0112-store-and-isolate-protocol-admission.md). Select that release on the
   device's dedicated MQTT channel with the revisioned GET/PUT of
   [ADR 0113](../adr/0113-activate-revisioned-device-protocol-routes.md). Registration and
   admission alone never permit traffic.
2. Provision a separate reviewed mapping of broker trust domain, unique principal, fixed client
   ID, opaque topic segments, tenant, channel, asset, issuer/identifier, binding generation and
   route revision. Start with deployment-managed, audited configuration and a read-only mount.
   No secrets in mapping history. Use a dedicated CA and unique, tightly constrained
   certificate identity per device, or unique rotated per-device credentials over
   hostname-verified TLS. Verify client-ID ownership on CONNECT, including Will and persistent
   session takeover. A password shared by a tenant cannot identify a device.
3. Use a pair such as `fiq/v1/t/T/c/C/d/D/g/G/up` and `fiq/v1/t/T/c/C/d/D/g/G/receipt`.
   Uppercase segments stand for bounded opaque tokens from the mapping, not display names. G
   changes on reassignment, route change or revocation. Never reuse a retired path. Require
   exact ASCII grammar, no empty levels, wildcard injection, aliases to a different effective
   name, normalization or percent decoding. If hardware hardcodes an IMEI topic, use a
   separately authenticated namespace and trusted ingress mapping with equivalent controls, or
   reject that profile. Do not place an IMEI in shared logs.
4. Deny by default. The device may publish only its own uplink and receive only its own
   receipt. A distinct non-retained status topic may be authorized for a Will. The adapter may
   subscribe/read only mapped uplinks for one configured tenant and channel and publish only
   their receipts. Prefer explicit filters first. No cross-tenant wildcard, system/control
   topics, bridge bypass, anonymous fallback, device-to-device traffic, commands or operator
   API access. Separate broker administration, adapter and publisher identities. Apply controls
   at subscription **and** delivery, including restored sessions.
   [Mosquitto Dynamic Security](https://mosquitto.org/documentation/dynamic-security/)
   distinguishes publish-send, receive and subscribe and supports binding a username to a
   client ID. Explicitly close permissive defaults. For mTLS qualify the
   [certificate-to-username and client-ID rules](https://mosquitto.org/man/mosquitto-conf-5.html)
   with the actual listener and plugin combination.
5. The ordinary forwarded PUBLISH does **not** carry verified publisher credentials. The
   subscriber infers an authorized source only from the authenticated broker connection and an
   exclusively writable topic whose mapping it independently checks. A broker allowing two
   writers, arbitrary bridges or a client-supplied identity property breaks this argument.
   Resolve the bounded payload identifier through the selected issuer and compare it to the
   mapped asset. Mismatch, ambiguity, inactive tenant, stale mapping, unsupported profile or
   absent evidence fails closed. Never accept tenant, asset authority, decoder, topic
   permissions or receipt destination from payload or user properties.
6. Install deny rules first, validate the mapping and subscription and run negative probes,
   then grant uplink. On revocation fence publishing, disable the mapping, disconnect prior
   sessions, remove subscriptions and queues under audited policy, rotate credentials and
   quarantine stale deliveries. Do not redirect old messages to a new owner. Revalidate tenant,
   binding and route for each delivery and before external effects, including duplicate
   receipts. Existing validation has a point-in-time boundary. Prevent later turns and suppress
   acknowledgements to a revoked principal without undoing already committed history.

If a future control plane manages credentials, use a separate exact action and audited grants
in [access](../../crates/access/src/lib.rs) per
[ADR 0042](../adr/0042-establish-per-action-tenant-authorization-boundary.md), no implicit new
grants to `protocol.manage`. Keep browser exact Origin and `X-FleetIQ-CSRF: 1`, workload
identity separation and fresh checks on each operation. Protected APIs remain off MQTT.

## The common ingestion port

Share a **validated frame and durable confirmation operation**. TCP owns incremental input and
session advancement. MQTT owns topic resolution, one complete application payload per delivery
and the broker connection. The operation belongs in
[fleetiq-ingestion](../../crates/ingestion/src/lib.rs). The following is a proposed contract,
with no public constructor for confirmation.

```text
accept_frame(validated_turn, bound_delivery, on_confirmed)
    -> first | exact_retry | conflict | ineligible | unavailable_or_uncertain
    -> separately record callback delivery or failure after confirmation
```

- A trusted caller supplies the host-assigned deterministic ID, admitted scope, immutable first
  receipt time, exact bytes and [PendingReplayWork](../../crates/ingestion/src/replay.rs).
  Delivery is a one-shot, generation-bound capability held outside persistence. MQTT packet
  handles and socket references never enter domain types, storage or guest inputs.
- Keep the existing [append-only path](../../crates/ingestion/src/frame_acceptance/pending.rs)
  for its callers. For live traffic, extract the narrow shared sequence from
  [LiveSession::process](../../crates/ingestion/src/live_session/session/turn.rs). Validate all
  effects through [FrameProcessingGate](../../crates/protocol-host/src/processing_gate.rs),
  bind to tenant/message, durably enqueue the raw frame **with** its replay context, compare
  the complete returned work and only then mint private confirmation and invoke the bound
  callback outside the transaction. An append followed by a separate queue write leaves a crash
  gap. A constructed `AcceptedMessage`, packet number or successful function return alone is
  insufficient.
- Keep [ADR 0164](../adr/0164-bind-deferred-replies-to-durable-frame-acceptance.md) issuance
  local to the operation that verifies the exact durable work. Do not expose `ConfirmedEnqueue`
  or replace [settlement](../../crates/ingestion/src/reply_settlement.rs) with a generic
  success flag. Distinguish committed-but-undelivered from uncommitted. No callback on unknown
  commit, mismatch or cancellation before confirmation. Suppress stale connection callbacks
  even if a new connection reuses a packet ID.
- **TCP** retains `tcp.<session>.<sequence>`, fragmentation, coalescing and the existing
  [reply release conditions](../../crates/protocol-sdk/src/reply.rs). Send only leading
  processing-ready replies before enqueue. After confirmation release the held suffix in order,
  claim exact work, fence completion and advance state/input only after success. No new
  cross-reconnect deduplication claim. Preserve cancellation invalidation and the
  [current budgets](../operations/tcp-ingestion.md).
- **MQTT** requires a fully validated, stateless, reply-free frame. The transport callback
  acknowledges the subscriber delivery and publishes the host-generated receipt. Historical
  [replay](../../crates/ingestion/src/replay/worker.rs) can own completion, avoiding a
  live-claim race. Loss after commit does not undo acceptance. A raw acceptance receipt says
  nothing about successful decode, semantic binding, projections or alerts. Monitor backlog and
  poison independently.

Preserve the distinction between [the raw input fact](../adr/0004-accepted-message-contract.md),
[atomic proposal validation](../adr/0019-atomic-frame-processing-validation.md),
[durability-gated effects](../adr/0032-gate-processed-frame-effects-on-durable-acceptance.md)
and [complete decoded batches](../adr/0033-append-decoded-message-results-atomically.md).
In particular, an empty decoded batch still needs its success marker. Reuse
[the recovery failure boundaries](../adr/0037-verify-ingestion-recovery-at-durability-boundaries.md)
for both paths. The current [ingestion overview](../architecture/ingestion.md)
and [live TCP runbook](../operations/tcp-ingestion.md) describe the behavior
to characterize before extraction.

### Exact identity through a crash

For the first pilot require a publisher-generated, persisted 128-bit event key K unique per
communication asset, included in a versioned fixed payload envelope and unchanged on retries.
For example, a one-byte profile version, 16 opaque key bytes, bounded external identifier and
application body, all inside the original frame. Define byte order, lengths and conformance
vectors before implementation. A durable producer epoch plus monotonic counter can be a
separate profile once reset, wrap and cloning rules are proven. No key means **no entry into
the strong profile**. Identical stationary samples can be distinct legitimate events.

Proposed ID in [AcceptedMessageId](../../crates/telemetry/src/identifier.rs), 72 ASCII
characters including the prefix:

```text
mqtt.v1. + lowercase_hex(SHA-256(
    ASCII("fleetiq/mqtt/event/v1") || 0x00 ||
    length_prefixed(tenant_id) || length_prefixed(device_asset_id) || K
))
```

Use a four-byte unsigned big-endian byte length followed by exact registered UTF-8 bytes for
each text field. The ingestion caller computes the ID with its existing
[sha2 dependency](../../crates/ingestion/Cargo.toml). The namespace assumes **one event-key
space per device across MQTT channels**. It deliberately omits route generation, topic, runtime
fingerprint, payload digest and arrival clock. Changing any of those must not turn conflicting
reuse into a new identity. Store the key and scope as well as the derived ID. Never derive it
solely from body hash, clock, DUP bit, MQTT Client ID, packet ID, delivery count or optional
User Properties. Do not dual-feed the same real device via TCP and MQTT and expect these
namespaces to merge.

| Delivery | Required result |
| --- | --- |
| New K, valid binding, body A, time t1 | One immutable acceptance, one replay input and one origin record. |
| Same K and A at t2 after a crash, new packet ID | Recover t1 and original context, authorize current delivery, return original acceptance. No second work, checkpoint or observation. |
| Same K but B, changed original provenance, or a proposed append that substitutes t2 for t1 | Refuse as divergent. Never re-key, overwrite or send success. A stale/retired binding fails eligibility before disclosing a previous receipt. |
| Different K with identical measurements | Two facts. An untrusted sender can still generate new keys, so enforce quotas. |
| Two simultaneous first deliveries | Serialize or resolve the committed winner under a fresh snapshot, compare all inputs and converge. Losing a race must not overwrite the winning clock. |

[PendingAcceptedMessage::has_same_content_as](../../crates/ingestion/src/accepted_message_log.rs)
includes `received_at`. [PendingReplayWork::matches](../../crates/ingestion/src/replay.rs) also
includes the execution context. A deterministic ID **alone** therefore fails on redelivery.
Design a first-receipt resolver before constructing a new append from a network retry:

1. Under a freshly authorized binding, look up the event by tenant/device/K. Verify original
   scope, exact body bytes, profile, immutable route revision and release, world, digest and
   binding. Recover the recorded host time, replay session, sequence, pre-state and
   fingerprint. Use original values only after full source comparison. Never repair arbitrary
   supplied append candidates. A lost commit response requires this same lookup or retry of the
   unchanged pending candidate.
2. On absence, stage one candidate. Add a tenant-owned immutable origin relation in a **new**
   migration, keyed by tenant/device/K with a unique tenant/message reference. Bind the asset,
   channel and revision to [route history](../../migrations/0032_protocol_device_routes.sql),
   and the work and accepted identity to
   [0033](../../migrations/0033_durable_protocol_replay.sql) and
   [0006](../../migrations/0006_accepted_message_log.sql). Enforce consistent cross-row
   device/release attribution and prohibit edits/deletes. Retain the origin with the fact. No
   secrets, packet numbers or raw MQTT headers. The exact application PUBLISH payload,
   including its envelope, is the wire frame for replay. Topic metadata affecting meaning must
   be captured immutably or prohibited.
3. Extend the
   [PostgreSQL enqueue operation](../../crates/postgres/src/ingestion/replay/enqueue.rs) within
   **one** transaction. Preserve active-tenant lock ordering, recheck current route and
   binding, serialize the deterministic replay session, then read the winner before deciding to
   insert. If a competitor committed while waiting, reconstruct from that row in a new
   statement. A conflict on the auxiliary key requires rollback and reread, never a partial
   acceptance. Preserve [ADR 0045](../adr/0045-handle-all-accepted-message-unique-arbiters.md),
   which supersedes 0031. Do not add a competing unique meaning to accepted messages. Compare
   full bytes, not just digests.
4. A retry of already committed work after a binary upgrade needs a **read-only confirmation**
   path. [ReplayContext validation](../../crates/ingestion/src/replay.rs) expects the running
   fingerprint. Compare immutable stored evidence without claiming or reinterpreting another
   runtime's input. If that cannot be established, fail closed and use the original compatible
   runtime. Never rewrite context just to satisfy the new worker.

### Guest contract and ordering

Use the existing [0.1.0 runtime](../../crates/protocol-wasm/wit/protocol-package.wit) and
[optional identity world](../../crates/protocol-wasm/wit/identity.wit). Implement a separately
admitted **payload** package for the selected profile. Every message must be independently
identifiable through `identity-v1`, including a bounded claim the
[routing service](../../crates/ingestion/src/protocol_routing/service.rs) can resolve. The host
validates the envelope key and compares the resolved device with broker scope. The isolated
[live turn](../../crates/protocol-wasm/src/live.rs) already receives
[unread bytes, state and identify](../../crates/protocol-sdk/src/live_wire.rs). Require a
nonempty payload of at most 65,536 bytes, exactly one complete frame consuming all bytes, empty
initial and successor state, no proposed replies and at most 1,200 outputs. Fail incomplete,
trailing, multi-frame, stateful or reply-producing proposals. Preserve existing independent
Wasm, child, IPC, fuel, admission and output limits. Never concatenate adjacent PUBLISH
packets.

For a bounded pilot, use the deterministic message ID as a distinct replay session with
sequence 1 and empty pre-state. This fits
[the session schema](../../migrations/0033_durable_protocol_replay.sql) and isolates a poison
event. **Cost** is one additional session row per event. At one event per second that is 86,400
sessions per day. Measure rows, WAL, index size, recovery and retention before scaling. This
profile promises neither global ordering nor per-device completion order. Preserve source time
and sequence evidence, detect gaps and late records, and let downstream policies handle
out-of-order observations. If strict order or stateful decoding is required, use a separately
reviewed per-device stream with a persisted producer epoch/sequence, single fenced owner, exact
predecessor and checkpoint, bounded gap handling, poison policy and explicit rollover. A broker
session, a shared subscription or sorting by host receipt time cannot supply that contract.

No WIT, SDK, generated glue or import changes are required for that restricted profile.
Existing [Teltonika TCP](../../packages/teltonika/README.md) and
[custom binary](../../examples/custom-protocol/README.md) guests remain ABI-compatible but
**wire-incompatible** with this new envelope. Do not fake a TCP login, prepend a synthetic
frame or assume vendor JSON contains the needed identity. If the payload lacks an identifier, a
later **host-bound route** needs a reviewed commissioning mode distinct from
`RegisteredIdentityChannel` and an explicit live child path for it. If the decoder genuinely
needs topic-derived semantics, add a separate opt-in versioned WIT world, bounded trusted
metadata persisted for replay, new admission and execution policy, IPC and released-guest
compatibility tests. Changing the existing invocation record in place would break components.
This follows [0022](../adr/0022-versioned-protocol-package-component-contract.md),
[0111](../adr/0111-add-opt-in-protocol-identity-handoff.md) and
[0114](../adr/0114-add-bounded-teltonika-protocol-component.md).

## Overload, retries and liveness

Use a private dedicated listener, a fixed **adapter** Client ID with one owner, Clean Start
false and finite nonzero Session Expiry (initial drill value 1 hour, separately cap at broker).
Verify negotiated limits, Session Present and SUBACK. On session loss, resubscribe before
declaring readiness, raise an evidence gap and reconcile publisher spools. Never discard an
existing session for convenience. For the shortlisted Rust client, provision its atomic,
single-owner protocol session store separately from the acceptance log. If the broker resumes
state that the client lost, fail closed and explicitly reconcile before resetting either side.
Begin with one non-shared subscriber, one isolated executor and MQTT 5 Receive Maximum 1. Keep
the network event loop polling for keepalive independently of the bounded worker. Account for
queued bytes as well as messages. Disable automatic ACK **before** polling. Label pending
deliveries with a connection generation and ignore late completions for replaced connections.
If concurrency is raised, release PUBACKs in receive order per connection
([MQTT 5 §4.6](https://docs.oasis-open.org/mqtt/mqtt/v5.0/os/mqtt-v5.0-os.html)).

| Situation | Required behavior |
| --- | --- |
| PostgreSQL stalls or commit is uncertain | Bound the operation and retry the exact pending work. Withhold subscriber ACK and acceptance receipt. On deadline, close and resume with backoff and jitter. An MQTT 5 error PUBACK completes the exchange, it does not request another delivery. Do not expect timer retransmission on the live link (§4.4). |
| PostgreSQL commits, adapter dies before either acknowledgement | Recover the original receipt on redelivery. A callback can fail after commit. Never roll back durable progress or send an ACK on a recycled packet ID. |
| Subscriber ACK succeeds, receipt or its delivery fails | Device retries K from its spool. Return the original authorized outcome without duplicate work. Bound publisher retries and surface unresolved events, including offline receipt subscribers. |
| Permanent format, ACL or identity failure | No success receipt. Use broker rejection where possible. After classification, record a bounded redacted rejection and terminate the subscriber delivery using a supported negative reason or explicit transport-only disposal. If the client cannot do this safely, isolate the offending route and alert. Never acknowledge infrastructure errors as invalid input. |
| Zero QoS, retained telemetry, expired event, missing key, invalid scope | Unsupported by the profile. Require a dedicated broker with retained messages disabled, publish caps and QoS policy. Do not rely on a forwarded RETAIN flag alone. Enforce payload and expiry policy independently. Do not feed stale retained traffic into acceptance. |
| Slow replay, poison or a noisy tenant | Throttle on age, work budget and backlog **after** the commit as well as connection pressure. Apply per-principal rate/byte limits and tenant quotas, no unbounded task spawning. Work already accepted remains recoverable. Never mark poison decoded to open the next slot. |

A small window controls only broker-to-subscriber QoS 1/2 traffic. It does not throttle QoS 0
or the device-to-broker hop. Bound concurrent connections, inflight count, maximum packet size
(including topic, packet ID and properties), payload, outbound queues, session lifetimes,
retained data, disk, memory and restore time. Disable aliases initially where possible. No
application dependency on optional properties. Use a broker-side profile for QoS 0 abuse and
unexpected Wills. Require proof the broker can prevent or contain Will injection into
telemetry, including CONNECT-time ACL checks and delayed release. Standard subscriber packets
cannot prove the original publish was not a Will. Do not authorize a general command channel.

[Mosquitto's configuration manual](https://mosquitto.org/man/mosquitto-conf-5.html) documents
per-client `max_queued_messages` and `max_queued_bytes`, silent drops on saturation,
`max_inflight_messages`, `max_packet_size`, `retain_available` and periodic built-in
persistence. Configure finite limits explicitly. Verify actual drop/disconnect, broker restart
and disk-full behavior. No claim of per-PUBACK disk sync. A device can see success at the
broker while a subscriber queue overflows.

**Example for sizing, not a throughput estimate.** At the
[managed pilot](mqtt-brokers-research.md#managed-pilot-prices) rate of 50 devices sending one 1
KiB payload per minute, a 30-minute stall adds 1,500 messages or 1.46 MiB of payload before
metadata, TLS, broker overhead or retries. That exceeds the documented 1,000-message default
for one offline subscriber. Example test limits of 3,000 messages and 8 MiB exercise the count
limit for small frames and the byte limit for larger ones. They do not cover a sustained burst
of 64 KiB frames. For backlog B and measured service rate μ above input rate λ, catch-up time
is approximately B / (μ − λ). At 5/s and 0.833/s, allow another 6 minutes. Otherwise the queue
never recovers. Provision expiry, per-device durable storage and replay windows for outage
**plus** drain and reconnect. Record acceptance latency, drop counts, duplicate ratio,
per-tenant backlog age, worker throughput, WAL, disk and peak RSS under faults.

### Connection evidence and its limits

Keep the bounded [ADR 0117](../adr/0117-publish-bounded-ingestion-evidence.md) sample and
[diagnostic API](../operations/ingestion-diagnostics.md) intact. Receipt age, accepted, queued,
leased, expired, poisoned and decoded outcomes remain independent. Existing `not_observed`
stays until a separately reviewed collector supplies actual evidence.

- Separate broker-observed device connection/disconnection and cause, adapter-to-broker session
  and subscription readiness, FleetIQ acceptance and worker progress. Store observer,
  tenant/device, connection epoch, observed time, expiry and source quality. Only trusted
  broker events can attest to the device connection, and even they cannot establish asset
  health.
- Keepalive is a peer timeout signal. An adapter PINGRESP says nothing about a particular
  tracker. A Will is client-authored and can be delayed, suppressed on reconnect, spoofed by
  its owner or absent on clean shutdown/broker failure. Correlate with the current epoch,
  discard stale events and degrade to unknown on observation loss. No retained online truth.
  See
  [MQTT 5 §§3.1.2, 3.1.3 and 3.14](https://docs.oasis-open.org/mqtt/mqtt/v5.0/os/mqtt-v5.0-os.html).
- A later read model must retain current tenant `protocol.manage`, bounded indexed queries,
  explicit truncation and no-store/redaction. Version any closed HTTP DTO or enum and update
  the published OpenAPI bundle and UI consumer tests together. Never include full topics,
  device claims, message keys, credential material, payloads, response properties, subject DNs
  or guest text in routine logs, labels or errors.

## Repository change map

| Owner and current location | Proposed delta, requiring its own implementation review |
| --- | --- |
| [Workspace](../../Cargo.toml), [composition root](../../crates/server/src/command.rs), [TCP adapter](../../crates/server/src/tcp_ingestion.rs) | Add an opt-in Linux `ingest-mqtt` process mode in the same backend image per [0041](../adr/0041-establish-single-backend-composition-root.md). Own configuration, mounted credentials, checked schema, quotas, shutdown and supervision in server. Keep disabled by default. Share the isolated child adapter currently under [tcp_ingestion/executor.rs](../../crates/server/src/tcp_ingestion/executor.rs). Keep Wasmtime out of the server. |
| New `crates/mqtt` / `fleetiq-mqtt` | Adapter owns broker TLS, client event loop, reconnect, scoped topic grammar, manual ACK handles and receipt writes. Normal internal edges `server → mqtt → ingestion`. Server injects configured ingestion services, PostgreSQL and executor implementations. No MQTT types in ingestion, domain, telemetry or SDK. No direct adapter edge to PostgreSQL, server, Wasm or vendor code. |
| [Dependency rules](../architecture/dependency-rules.md), [internal policy](../../harness/xtask/src/architecture/policy.rs), [external policy](../../harness/xtask/src/architecture/external_dependencies/policy.rs) | Add member, adapter role, exact server and adapter edges and inherited workspace lints. Proposed normal external owners for `fleetiq-mqtt` are workspace `tokio` and **one** reviewed MQTT 5 client. Evaluate `rumqttc-v5-next` in isolation first, with only required TLS features. No build dependencies. If tests use Hegel, list `hegel` as development-only and `fleetiq-test-support` on the internal development edge. Register any direct TLS or test-only dependency separately by actual kind. No unused placeholders or blanket exceptions. |
| [Ingestion](../../crates/ingestion/src/live_session.rs), [storage](../../crates/postgres/src/ingestion/replay.rs) | Own new typed profile, trusted binding, decision service, first-receipt lookup and transactional persistence port in ingestion. Implement in PostgreSQL. Reuse existing SHA-256, SQLx and tenant-safe keys. New migration, SQLx metadata, upgrade/race/rollback tests, command privilege analysis, no historical migration edits. |
| [Protocol host](../../crates/protocol-host/src/processing_gate.rs), [Wasm worker](../../crates/protocol-wasm/src/bin/live.rs) | Preserve closed IPC, admission and exact-artifact checks per [0038](../adr/0038-bind-admitted-components-to-release-and-artifact.md). New payload guest requires its own owner, generated-binding review and conformance. Keep the [released guest](../../crates/protocol-wasm/tests/released_guest.rs) and [live TCP compatibility](../../crates/server/src/tcp_ingestion/tests/released_guest.rs) fixtures. |
| [Security policy](../../SECURITY.md) | The existing policy already covers external connectivity and sensitive telemetry. Before enablement, document broker and ACL compromise, private CA custody, credential lifecycle and incident isolation, subscription takeover, tenant crossing, replay, queue exhaustion and redacted reporting in the ingestion security/runbook material. Add an MQTT-specific reporting pointer and safe diagnostic examples to SECURITY.md. Preserve private reporting, no raw capture uploads and no change to command authority. |

Validate with `cargo xtask architecture`, policy negative fixtures, `cargo deny`,
`cargo machete`, SQLx prepare checks, full [acceptance](../../CONTRIBUTING.md) and application
isolation. The [client review](mqtt-protocol-research.md) identifies concrete dependency risks.
Do not waive [deny.toml](../../deny.toml) to adopt a convenient client. Require manual
acknowledgement, packet and event queue limits, certificate validation, controlled session
resume, private failure diagnostics and independent socket traces against the pinned broker
**before** selection.

**Upgrade trap.** [replay_fingerprint](../../crates/protocol-sdk/src/replay_wire.rs) hashes the
exact root `Cargo.lock` with a policy tag. Adding a dependency can strand old TCP and MQTT work
even when WIT is identical. Inventory pending work by execution identity, drain before cutover
or retain the matching immutable worker and its admitted bytes until drained. Test rollback
with both fingerprints, including ambiguous retries. Never broaden the claim filter to make a
rollout pass. A policy change needs separate version and compatibility review per
[0115](../adr/0115-persist-fenced-stateful-protocol-replay.md).

## Deployment, qualification and recovery plan

These are future owner handoffs. No other repository needs an edit to evaluate this proposal.

| Stage and owner | Deliverable and exit test |
| --- | --- |
| 0. Hardware owner and simulator | Pick a real SKU/firmware and a programmable gateway. Record CONNECT level, TLS/CA and client-ID rules, QoS, deletion trigger, batching, exact frame, key retention and reboot behavior under the [hardware contract](../../contracts/hardware/README.md) and [0160](../adr/0160-qualify-hardware-with-scoped-evidence.md). Treat the initial simulator-only profile separately. Stop if the target cannot meet the intended guarantee. |
| 1. Platform and simulator, private laboratory | Add an independent MQTT sender alongside [simulator TCP](https://github.com/stanimirivanov/fleetiq-simulator/blob/096354ea294c9e8ecc5544544d5b27fa773680c7/src/transport/tcp.ts). Extend [spooling](https://github.com/stanimirivanov/fleetiq-simulator/blob/096354ea294c9e8ecc5544544d5b27fa773680c7/src/session/spool.ts) and CLI scenarios to persist K and bytes across restart. Use synthetic identities, explicit local target allowlists and certificate files. Report broker PUBACK, FleetIQ receipt and observed durable row separately. Capture matching v3.1.1 and v5 traces, including an offline adapter. Preserve TCP fixtures and no silent network fallback. |
| 2. Platform | Extract the common port with TCP characterization tests first. Introduce the new origin schema, scoped database access and matching compatible replay worker before enabling a new writer. Add an opt-in profile beside [local TCP Compose](../../deploy/local/compose.yaml) with a pinned broker, private TLS, dedicated data volume and disabled HTTP health probe for the subscriber. Verify untrusted guest and real PostgreSQL boundaries in isolation. |
| 3. Deployment and infrastructure | [fleetiq-deploy local Compose](https://github.com/stanimirivanov/fleetiq-deploy/blob/583874f7fbad03ab259bf6c166df7b79e9495fc3/local/compose.yaml) and [runtime chart](https://github.com/stanimirivanov/fleetiq-deploy/tree/583874f7fbad03ab259bf6c166df7b79e9495fc3/charts/fleetiq-runtime) own the installation. Pin configuration and images, provision ACLs and private keys, persistent volumes, backups, restore, quotas, fencing, probes, monitoring and restricted network paths. Broker reaches no PostgreSQL or operator plane. Subscriber gets only its broker scope and a [scoped database identity](https://github.com/stanimirivanov/fleetiq-deploy/blob/583874f7fbad03ab259bf6c166df7b79e9495fc3/docs/operations/workload-database-identities.md). No DDL or ledger writes. Keep the [historical platform grant fixture](../operations/postgres-runtime-grants.md) frozen. Infrastructure supplies product-neutral storage, DNS, policy and certificate capabilities. Qualify one tenant end to end before broader activation. |
| 4. Operations | Provision subscriber and verify readiness before enabling a single publisher. Never move a device while its old spool is unaccounted for. For rollback stop new publications, preserve spools and queues, reconcile IDs and ambiguous commits, revoke new access and drain accepted work with its pinned worker. Restore the earlier compatible route via a new revision. Do not delete durable rows, downgrade schema blindly or reinterpret MQTT bytes as TCP. |

**Container defaults need review.** The
[Mosquitto 2.1.4 Alpine configuration](https://github.com/eclipse-mosquitto/mosquitto/blob/v2.1.4/docker/2.1-alpine/mosquitto.conf)
permits anonymous access on 1883 and starts an HTTP API listener on 9883. Supply a reviewed
replacement before starting it. Expose only the approved TLS listener, restrict management to a
separate private path, run with minimal privileges and encrypt sensitive spool/backup storage.
Include broker plus client protocol state in deletion, recovery and retention policy.

**Multi-architecture is a separate release change.** An ARM broker does not confer ARM support
on FleetIQ. The current [tools](../../scripts/images/tools.json),
[policy](../../scripts/images/policy.mjs), [OCI selector](../../scripts/images/oci.mjs) and
[Dockerfile](../../Dockerfile) encode Linux AMD64 assumptions, including a Debian AMD64
overlay. Start on the qualified platform. For ARM64 require architecture-specific base/overlay
checksums, native builds of server and sibling workers, tag-independent index and child
digests, per-platform SBOM, provenance, scans, TLS and sandbox/replay checks on actual nodes.
Verify
[deployment evidence selection](https://github.com/stanimirivanov/fleetiq-deploy/blob/583874f7fbad03ab259bf6c166df7b79e9495fc3/tools/releases/evidence.mjs)
and
[simulator image](https://github.com/stanimirivanov/fleetiq-simulator/blob/096354ea294c9e8ecc5544544d5b27fa773680c7/README.md)
independently. Pin scheduling to proven architectures until then. No publication is required
for the investigation.

### Proof required before an ADR decision

- **Two-hop loss drill.** Trace with synthetic data. Publish with the subscriber absent and
  again during a PostgreSQL outage. Prove a broker PUBACK can exist with zero SQL rows. Fail
  the pilot on any premature FleetIQ success or early subscriber success for a valid
  uncommitted frame. Kill the adapter before commit, after commit before PUBACK, after PUBACK
  before receipt and during receipt send. Validate one immutable winner and no recovery
  replies.
- **Deterministic tests.** Extend
  [first-receipt traces](../../harness/model-based-testing/first-receipt/README.md) with stable
  keys, changed bytes, reconnect, callback cancellation, revocation and stale packet IDs.
  Generate schedules with Hegel and a logical clock. Assert a model of accepted keys and
  exposed effects, independently of SQL/client internals. Include mutation controls for early
  ACK, reconstructed time, wrong binding and lost fence. Keep all existing tests. Run
  [real races](../../crates/postgres/tests/replay.rs), guest conformance and real broker traces
  as separate evidence.
- **Isolation drill.** Two tenants use the same local identifiers. Test forged properties,
  duplicate IDs, alternate topic spellings, expired CA, wrong hostname, client takeover,
  wildcard reads, forged receipts, Wills, retained data and stale queued delivery after
  reassignment. Verify denial at the broker and independently at the host. Require bounded
  diagnostics, identity rotation and no plaintext fallback.
- **Recovery budget.** Reconnect under queue saturation, session expiry, broker crash, disk
  exhaustion, lost local client state and slow/poisoned replay. Measure the sizing variables
  above, including the backlog during restore. Explicitly agree on tolerated loss and recovery
  times. Any unsatisfied HA or end-to-end requirement blocks rollout. A passing client library
  test is insufficient.

Take separate **proposed** decisions for the broker trust and device receipt contract,
first-receipt and replay persistence, and only if needed a new guest world. A general internal
event bus requires independent evidence from the [NATS analysis](mqtt-nats-research.md). Do not
combine it with the first device pilot.
