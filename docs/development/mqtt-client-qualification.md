# MQTT 5 subscriber qualification

## TL;DR

Select the pinned Rust client for the next synthetic integration in
[#730](https://github.com/stanimirivanov/fleetiq-platform/issues/730), subject to
the repository gates. The [runner](../../harness/mqtt/README.md) qualifies only
the subscriber transport. It grants no production dependency, hardware support,
database durability, application receipt or installation approval.

## Observations on 22 December 2026

The [harness example](../../harness/xtask/examples/mqtt/main.rs) used opaque
three-byte messages with the unmodified deployment #211 Mosquitto 2.1.4
fixture at commit `54bb44e1324962f99537307d3e5025df7d17f2e0`.
The separate synthetic runner gives the Rust process control over each
confirmation and restart. It uses public test material only. It neither changes
swap settings nor attests to the private capture host requirements.

1. The same TLS endpoint failed with Rustls `UnknownIssuer` for the wrong CA
   and `NotValidForName` for the wrong name. Mutual TLS succeeded with the
   issued identities and IP SAN. Clean Start was false, Session Present false,
   requested expiry 600 seconds. A second request before polling hit the
   one-slot channel limit. Draining the first yielded a QoS 1 SUBACK.
2. All three publisher PUBACKs preceded subscriber confirmation. Delivery 1
   had QoS 1 and DUP clear. The subscriber polled through PINGREQ and PINGRESP
   while the confirmation barrier remained closed, without PUBACK or delivery 2.
   With Receive Maximum 2 an earlier trial saw two deliveries despite the
   broker's configured one-message limit. Set Receive Maximum **1** explicitly.
3. After client exit and graceful broker restart, a new process loaded its
   checkpoint and observed Session Present true. It received packet 1 again
   with DUP set and identical topic and bytes. The old owner's completion
   failed. A second ping round trip preceded release. PUBACK 1 unlocked
   delivery 2 and PUBACK 2 unlocked delivery 3, both with DUP clear. The final
   PUBACK was observed locally only. Deleting the checkpoint then produced
   `SessionStateMismatch` on a fresh process. Stop for reconciliation on loss.
4. The runner verified project cleanup. This covers one broker and MQTT 5
   peers. Repeat with the [gateway contract](../../contracts/mqtt/v1/README.md),
   durable handoff and mixed publishers at integration. The confirmation
   barrier stands in for storage completion. Never infer acceptance from it.

## Limits and failure behavior

[Deterministic tests](../../harness/xtask/tests/mqtt_window.rs) also exercise
two outstanding tickets with reversed completions, duplicate and stale
confirmations, saturation and packet ID reuse. Only the owner releases the
confirmed prefix. The lab uses distinct fixed epochs for its two owners.
A service would need a new generation on every replacement and exclusive
control of the client and checkpoint. Drop the whole loop on failure.

The request queue, outgoing in-flight limit and read batch are each one.
The packet decoder rejects a 4,097-byte frame from its header alone. The
4,096-byte limit includes framing. A private directory lock covers one
broker and client, with one 4 KiB checkpoint and at most one equally bounded
temporary file. Writes sync and rename on the same filesystem. Oversized or
malformed checkpoints, wrong keys, lock contention and storage errors fail
closed. The trial does not detect alterations that still decode as valid
session data. Local synchronous
tmpfs operations and the two-byte trace ID are lab-only. A 30-second async
deadline and independent 60-second process timeout bound each phase. This
does not qualify disk latency, power loss, multi-host fencing or failover.

## Dependency decision for the subscriber trial

The platform harness owns the trial through development dependencies of
`fleetiq-xtask`. Select [rumqttc-v5-next 0.35.0](https://docs.rs/crate/rumqttc-v5-next/0.35.0/source/Cargo.toml)
for qualification only. Its [manual ACK API](https://github.com/thehouseisonfire/rumqtt/blob/5768b1ead1d632c932dd83b28b6fdaf83f5d2d97/rumqttc-v5/src/client.rs#L1157-L1241)
lets the poller continue while confirmation waits. The [checkpoint](https://github.com/thehouseisonfire/rumqtt/blob/5768b1ead1d632c932dd83b28b6fdaf83f5d2d97/rumqttc-v5/src/session.rs#L47-L80)
covers protocol state only. The caller still owns pending work, storage bounds
and fencing. The client, [codec](https://docs.rs/crate/mqttbytes-core-next/0.35.0/source/Cargo.toml)
and [core](https://docs.rs/crate/rumqttc-core-next/0.35.0/source/Cargo.toml)
are Apache-2.0 crates.io releases with Rust 1.88 minimum, within the pinned 1.100.1.
This independent fork [fixed keepalive and changed synchronous APIs on 19 December](https://github.com/thehouseisonfire/rumqtt/blob/5768b1ead1d632c932dd83b28b6fdaf83f5d2d97/CHANGELOG.md).
Pin the release and retest upgrades. Set an outgoing limit before construction
because the [default allocates 65,536 slots](https://github.com/thehouseisonfire/rumqtt/issues/19)
even for a subscriber.

Disable defaults and select only `use-rustls-ring`. This avoids AWS-LC, native
TLS, WebSockets, proxy and SCRAM. The feature pulls native certificate discovery,
but the [explicit CA configuration](https://github.com/thehouseisonfire/rumqtt/blob/5768b1ead1d632c932dd83b28b6fdaf83f5d2d97/rumqttc-core/src/tls.rs#L123-L171)
starts with an empty trust store and uses the supplied laboratory CA and client
identity. The [RustSec inventory](https://github.com/RustSec/advisory-db/tree/29d9e4e844651b31bd6068413007e75158cdb6e4/crates)
on 22 December 2026 had no direct entry for the three MQTT crates. Both locked
graphs still require the repository supply-chain gate.

[Tokio 1.54.2](https://docs.rs/crate/tokio/1.54.2/source/Cargo.toml) (crates.io,
MIT, Rust 1.85) supplies the runtime, sockets and deadlines. Request only
`rt`, `net` and `time` directly with defaults off. The MQTT path also enables
`io-util`, `sync` and `macros`. This version includes the
[Interval](https://rustsec.org/advisories/RUSTSEC-2026-0384.html) and
[AsyncFd](https://rustsec.org/advisories/RUSTSEC-2026-0386.html) fixes.
The existing ISC selectors cover ring 0.17.14, untrusted 0.9.0 and
[rustls-webpki 0.103.16](https://rustsec.org/advisories/RUSTSEC-2026-0382.html).
The [0.103.17 changes](https://github.com/rustls/webpki/compare/v/0.103.16...v/0.103.17)
add issuer and certificate timestamp APIs. No new exception is needed for these packages.

The harness lock grows from 63 to 129 package records, adding 66 and updating
libc from 0.2.189 to 0.2.192. The all-target Cargo tree excludes locked optional
async-tungstenite. Its normal and build edges exclude both MQTT and Tokio.
The application lock remains unchanged, so the [replay fingerprint](../../crates/protocol-sdk/src/replay_wire.rs#L17-L28)
is unchanged.

- [rumqttc 0.25.1](https://docs.rs/crate/rumqttc/0.25.1/source/Cargo.toml)
  (Apache-2.0, Rust 1.64) supports manual ACKs but keeps [reconnect work in memory](https://github.com/bytebeamio/rumqtt/blob/rumqttc-0.25.1/rumqttc/src/v5/eventloop.rs#L100-L171).
  Both Rustls paths require webpki 0.102.x, below the [0.103.10 security fix](https://rustsec.org/advisories/RUSTSEC-2026-0049.html).
- [Paho 0.14.2](https://docs.rs/crate/paho-mqtt/0.14.2/source/Cargo.toml)
  (Rust 1.75) still uses EPL-2.0 outside current policy and defaults to bundled
  C and SSL. Its [callback returns handled and the bounded stream drops on overflow](https://docs.rs/crate/paho-mqtt/0.14.2/source/src/async_client.rs#1523).
  That stream cannot defer PUBACK until confirmation.

Stop adoption on a failed or incomplete qualification. Retire the trial by
removing the harness example, its development edges and ownership entries, then
prune the harness lock and rerun architecture and supply-chain checks. A
production adapter needs a separate decision and fresh broker evidence.
