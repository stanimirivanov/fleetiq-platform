# Provisional MQTT software gateway profile v1

## TL;DR

Keep the exact event on durable storage until a matching application receipt
arrives. A broker PUBACK proves only a hop. FleetIQ confirms the immutable
frame and replay input together. Decoding and downstream effects can still fail.

These are engineering requirements for [simulator #110](https://github.com/stanimirivanov/fleetiq-simulator/issues/110)
and deployment drills. [ADR 0167](../../../docs/adr/0167-authorize-mqtt-delivery-and-receipts.md)
and [ADR 0168](../../../docs/adr/0168-preserve-mqtt-first-receipt.md) remain
Proposed pending owner review. The [examples](examples.json) describe synthetic
traffic only. No listener, decoder, database change or hardware support ships here.

## Connect and authorize

Use one private, non-HA external broker over hostname-verified TLS with
distinct client certificates and fixed principal-to-client-ID assignments.
The gateway speaks MQTT 3.1.1 or 5.0. The FleetIQ adapter speaks MQTT 5.0.
Both use QoS 1 for publishing and subscribing. Verify the exact SUBACK grant
and delivered QoS on both legs of telemetry and both legs of receipts.
Disable retained publications, Wills (including delayed Wills), topic aliases,
bridges and application PUBLISH properties at ingress. Require explicit full
topics. No response address, command path, shared filter or wildcard.

Use exactly `fiq/v1/t/T/c/C/d/D/g/G/up` and `fiq/v1/t/T/c/C/d/D/g/G/receipt`.
Substitute opaque tenant, channel, device and generation tokens respectively,
each matching ASCII `[a-z0-9]{1,16}`. Compare bytes without decoding or
normalization. A dedicated read-only deployment mapping binds both names
to the broker trust domain, unique gateway principal and client ID, tenant,
channel, communication asset, issuer, identifier kind and value, generation,
route revision and admitted release. Audit changes separately from secrets.

1. Independently register the asset and unique issuer-scoped identity, admit
   the exact package version, artifact digest, world and policy, activate its
   revisioned device route, and provision the credential binding. Preserve
   existing tenant/action checks. No implicit credential grants.
2. Deny by default at CONNECT, publish, subscribe and delivery, even for
   restored sessions. Only that gateway writes up and reads its receipt.
   Only the distinct single-owner adapter for that tenant/channel reads
   explicit mapped uplinks and writes corresponding receipts. Prevent ID
   takeover. Test denials and establish the adapter subscription before
   enabling uplink. The gateway subscribes to receipts before sending.
3. Trust the broker and administrators to enforce exclusivity. They can see,
   forge, reorder or suppress traffic. A subscriber sees the authenticated
   broker and topic, never verified publisher credentials. If this trust or
   enforcement is unavailable, stop. The host checks the active tenant,
   mapping, admission and route on each delivery, resolving the isolated
   identifier claim to exactly the mapped asset before revealing prior work.
   Payload fields confer no authority.
4. On revocation, reassignment or route change, fence publishing and disable
   the mapping, disconnect old sessions, purge subscriptions and queues under
   audit, rotate credentials and issue a fresh G. Never reuse retired paths.
   Quarantine outstanding old records for reconciliation without rerouting.
   Recheck authority before commit and each live effect. Suppress stale
   callbacks and receipts even on exact retries. Preserve committed history.

## Frozen bytes

One non-retained PUBLISH contains exactly one binary frame. No separators,
padding or additional fields. All lengths are in octets.

| Offset | Width | Value |
| --- | --- | --- |
| 0 | 1 | Version `01` hex |
| 1 | 16 | Opaque event key K in original byte order |
| 17 | 1 | Unsigned N from 1 through 32 |
| 18 | N | Registered ASCII identifier matching `[a-z0-9]{1,32}` |
| 18 + N | 4 | Signed two's-complement big-endian synthetic count |

The 23–54 byte frame includes the envelope in storage, hashing and replay.
Reject other versions, partial, trailing, concatenated or malformed frames.
For [decoder #727](https://github.com/stanimirivanov/fleetiq-platform/issues/727),
require one `identity-v1` claim of kind `gateway` with that exact identifier,
and one output with endpoint `gateway`, signal `count`, integer value from
the frame, quality `good`, no unit and no device timestamp. Empty pre-state
and successor state, full consumption and no guest replies are mandatory.
Reject mismatched claims, state or effects atomically. Preserve the existing
65,536-byte outer frame and 1,200-output ceilings and all stricter isolated
child, Wasm, fuel, IPC, admission and host validation limits.

The gateway allocates K once per event across all MQTT channels for the same
tenant and device. Persist the allocation and exact bytes with their binding
atomically before first send. Use a unique durable producer epoch and
monotonic counter (eight bytes each, big-endian) or equivalent non-reuse
guarantee. Fence concurrent writers. Stop on wrap, rollback, cloning or lost
allocation history until a fresh unique epoch is provisioned. Never recycle
a deleted key. Equal readings with different keys are distinct.

The only application receipt is exactly 50 bytes on the bound receipt topic.
Concatenate hex `01` (version), hex `01` (accepted), raw K and the 32 raw
SHA-256 bytes of the entire original PUBLISH payload. No MQTT headers,
timestamps or tenant information. A gateway may atomically remove only the
outstanding record matching current authorized topic, generation, K and
recomputed digest. Reject malformed, retained, stale, wrong or unsolicited
receipts. Ignore repeats after deletion. A matching receipt can arrive before
broker PUBACK. Neither PUBACK nor timeout, cancellation or reboot clears work.

## First receipt and exact retry

The trusted host computes the 72-character accepted-message ID as follows.

```text
field(s) = u32be(byte_length(UTF8(s))) || UTF8(s)
id = "mqtt.v1." || lowercase_hex(SHA256(
    ASCII("fleetiq/mqtt/event/v1") || 0x00 ||
    field(tenant_id) || field(communication_asset_id) || K))
```

Use exact registered strings. Neither topic, channel, generation, clock,
runtime, digest, packet ID nor DUP contributes. Store K and scope as well as
the ID. Assign replay session ID equal to this ID, sequence 1, empty state.
There is no cross-event completion order or TCP/MQTT deduplication.

- After authorization and validation, lock the active tenant, recheck route
  and binding and serialize the session. For an unseen tenant/asset/K,
  atomically commit the original host receipt time, accepted frame, immutable
  origin and pinned replay input in PostgreSQL. Require tenant-scoped unique
  origin and tenant/message reference with consistent route and work history.
  Preserve origin with the fact. Retain no credentials or packet handles.
- Resolve a competing winner with a fresh statement, rolling back partial
  attempts on origin conflicts. Preserve [ADR 0045](../../../docs/adr/0045-handle-all-accepted-message-unique-arbiters.md).
  Compare exact bytes, scope, key, profile, immutable binding, route revision,
  release, artifact, world and policy. Divergence or an ID collision means
  conflict. Never overwrite, re-key or send success. Missing proof fails closed.
- For an authorized exact redelivery recover the winning time, session,
  sequence, pre-state and execution fingerprint. Compare complete work
  without replacing its clock or repairing a conflicting append candidate.
  Across upgrades use read-only confirmation with original evidence and
  retain a compatible worker. Never enqueue, advance or decode a second time
  because of a retry.
- Only a private confirmation of the exact committed work permits a one-shot
  live callback outside the transaction. Bind it to the connection epoch and
  delivery, send subscriber PUBACK then publish the receipt. Discard callbacks
  after cancellation or reconnect even if packet IDs recur. Failure after
  commit leaves durable work intact. Historical replay fences completion
  separately and never sends either response.

## Pilot limits and recovery

These are ceilings for the synthetic drill, subject to tighter installed
limits. Stop admission if they cannot be enforced. Use one gateway and one
adapter connection per test tenant/channel, one non-shared subscriber, one
isolated executor, one outstanding QoS 1 transfer per direction and one
active spool head. Set MQTT 5 Receive Maximum to 1. Enforce equivalent limits
at the broker for 3.1.1. Disable automatic subscriber ACK before polling.
Keep network and keepalive polling independent of bounded processing.

| Resource | Limit and action |
| --- | --- |
| Traffic | 1,024 bytes per MQTT packet including headers. Per principal and test tenant, at most 10 publications and 10 KiB per second per direction, including retries. Reject excess at ingress. |
| Storage | Per gateway spool and per broker session queue, stop at 1,000 records or 1 MiB of queued packet data, whichever comes first. Bound disk and memory separately at commissioning. On failed durable write or exhaustion, stop intake and alert. Never evict unconfirmed gateway records. |
| Replay | Pause new admission at 1,000 pending events, 1 MiB of pending frame bytes or oldest age 60 seconds per tenant. Isolate poison and alert. Recover accepted work independently without fabricating completion. |
| Time | Five-second acceptance deadline and ten-second receipt wait per attempt. Retry with jitter between half and all of a 1, 2, 4, 8 then 16 second delay. After six attempts per event, park durably and alert for authorized recovery. Persist attempt count across reboot. |

Gateway connections use Clean Session true (3.1.1) or Clean Start true and
Session Expiry zero (5.0). Recover from the spool, resubscribe and republish
exact bytes as a new exchange after disconnect or timeout. Never depend on
timer retransmission of an outstanding MQTT packet. Track broker PUBACK
separately, including errors and no matching subscribers.

The adapter uses Clean Start false, Session Expiry 3,600 seconds and a durable
single-owner client session store. Check negotiated limits and Session
Present. On session loss, mark unready, reestablish subscriptions and
reconcile spools. If the broker resumes state the client lost, stop for
explicit reconciliation before resetting either side. Use the same capped
backoff for reconnects and alert after six failures.

On timeout, infrastructure failure or uncertain commit, withhold subscriber
ACK and receipt, close and resume. Resolve the original winner or retry the
unchanged pending candidate. A fresh delivery after proven rollback may
establish a new first time. Permanent malformed or unauthorized traffic
gets no success. Reject at broker or terminate classified invalid deliveries
with MQTT 5 negative PUBACK and bounded redacted diagnostics. An error
PUBACK ends that exchange. If safe disposal is unavailable, isolate the
route. Keep credentials, raw captures and identifiers out of diagnostics.

## Run the examples

Pin the reviewed platform commit and [examples.json](examples.json) in each
consumer. All binary values are lowercase hex. From the platform root run

```sh
sha256sum contracts/mqtt/v1/examples.json
cargo test --manifest-path harness/Cargo.toml --locked --test mqtt_contract
```

Expected file SHA-256 is
`547af6474d11003a0ebf73a1cf491cf7715a9b4b456d38f53a38576f37127fb4`.
The harness independently constructs frames, IDs and receipts and checks
the outcome table. This verifies vectors only. Broker, crash, isolated guest
and database behavior require implementation tests.

Run each row independently for both gateway versions with the given binding.
Start with the named pending spool event. If `prior_a` is true, A is already
committed at t1. Otherwise the store is empty. The live attempt is at t2,
later than t1. Each accepted set counts one raw fact, origin and replay
input. `stored_time` names the durable winner for the attempted identity,
visible to the test observer only. `subscriber_success` means a positive
adapter PUBACK. `emit` selects the exact matching receipt bytes or null for
silence. `keep` is the final pending state. A candidate receipt in the events
table is never permission to send it.

| Walk | Injection and observation |
| --- | --- |
| First submission | Send A. Commit one set at t2. Only its matching receipt clears A. Send C after A to prove identical readings can create two facts. |
| Duplicate | Redeliver A using a fresh packet ID with DUP clear. Return identical receipt bytes and keep t1. |
| Divergent reuse | Inject B against committed A. Same key and ID, different count. Keep A immutable and park B. |
| Cross-tenant | Attempt A on `foreign_uplink` with the original principal. Deny at the broker and independently when injected at the wrong adapter. Also deny a revoked binding even with prior A. |
| Interrupted commit | Interrupt before rollback or lose the commit response after durability. Neither permits success. On restart use the first path if absent, duplicate path if present, treating the original committed time as t1 for that retry. |
| Lost receipt | Drop the emitted receipt after subscriber ACK. Reboot and repeat the duplicate walk. Only the delivered match clears A. |

For each fault in `substitutions`, replace the emitted response at the
gateway test boundary with the specified topic and payload. Each delivery
differs from A's valid response in exactly one field. `wrong-topic` carries
A's unchanged bytes on the foreign receipt path. `wrong-key` combines C's
key with A's digest. `wrong-digest` uses B's digest with A's key. Both
payload substitutions use the bound topic. All three leave A pending.

For reboot cases hold subscriber delivery,
disconnect immediately before or after broker PUBACK, then inspect the
reopened spool. Cancel before publish in the cancellation case. Resume with
the same bytes and resolve any queued copy as an exact retry.

For decoder negatives, truncate A by one byte, append hex `00`, concatenate
A twice, change version to `02` or set N to zero. Expect format rejection.
Replace `gw01` with `gw02` to obtain a well-formed mismatched claim and expect
authorization denial. All leave durable counts unchanged and emit no success.

## Compatibility and rollout

Keep [TCP](../../../docs/operations/tcp-ingestion.md), its session IDs,
fragmentation, reply ordering and checkpoint rules unchanged. Use existing
0.1.0 runtime and optional identity world. Existing Teltonika and custom
guests retain their ABI and cannot be assumed to parse this envelope. Any
new WIT world or weaker guarantee needs separate explicit review. Preserve
all application isolation, tests, mutation thresholds and security gates.

Before device-specific work compare each exact target against
[deployment #212](https://github.com/stanimirivanov/fleetiq-deploy/issues/212)
using the separate [hardware evidence contract](../../hardware/mqtt/v1/README.md).
Record the comparison under [platform #722](https://github.com/stanimirivanov/fleetiq-platform/issues/722).
Neither CANRover nor the Teltonika tracker is presumed compatible. Independently
qualify any gateway's upstream durable transfer, including power loss.
Record **no-go** if neither direct nor gateway delivery meets the guarantee.

Publish deltas in a new version, update consumer pins and repeat affected
checks before device-specific implementation. Deployment must recheck the
exact comparison under [#214](https://github.com/stanimirivanov/fleetiq-deploy/issues/214)
with current authorization, [#210 review](https://github.com/stanimirivanov/fleetiq-deploy/issues/210)
and matching reviewed decoder derivatives. Keep publishers disabled until
the selected route, broker restrictions and end-to-end recovery pass.
