# MQTT versions, tracker compatibility and Rust clients

## TL;DR

- Qualify MQTT 3.1.1 and 5.0 publishers on a mixed-version broker. Prefer one
  MQTT 5 FleetIQ subscriber implementation. Start with **QoS 1 on each hop**,
  a non-shared persistent subscription and explicit acknowledgement after
  durable raw acceptance. Verify the granted QoS and actual incoming QoS.
- A device can receive PUBACK while FleetIQ is offline. For an end-to-end
  guarantee, the publisher must retain and retry a stable submission until it
  receives a separate FleetIQ receipt. Treat stock firmware without this
  capability as a weaker delivery profile.
- Trial `rumqttc-v5-next` 0.35.0 behind a transport adapter. Its manual ACK
  and restart APIs address concrete failure modes, but need qualification.
  No client, broker or hardware was tested or approved in this research
  (21 December 2026).

## What devices can publish

The [current host](current-state.md#protocol-contracts-and-host-policy)
supports TCP ingestion. The [Teltonika component](../../packages/teltonika/README.md)
expects an IMEI handshake, TCP framing and a record-count reply. A matching
codec name alone establishes none of those MQTT wire details. Capture one
whole PUBLISH payload and verify its envelope, batch, identity and response
contract before reusing any parser.

| Published evidence | Consequence for onboarding |
|---|---|
| [Teltonika FTC305, MQTT settings](https://wiki.teltonika-gps.com/view/FTC305_Mobile_network#MQTT_settings) list 3.1, 3.1.1 and 5, IMEI Client ID and configurable topics including `%imei%/data`. Through 3.7.X the guide describes plaintext Codec 8 Extended. From 3.26.0-rc.19 it documents MQTT TLS and optional Codec JSON. | Verify the installed image and the CONNECT protocol level. The guide leaves a firmware gap and does not specify the publish QoS or durable receipt behavior. Do not extrapolate release-candidate features. |
| [FTC920, MQTT settings](https://wiki.teltonika-gps.com/view/FTC920_Mobile_network#MQTT_settings) list the same versions and IMEI Client ID, with non-TLS TCP, Codec 8 Extended only and testing limited to Mosquitto. [ATC700 settings](https://wiki.teltonika-gps.com/view/ATC700_Mobile_network#MQTT_settings) explicitly offer QoS 0, 1 or 2, defaulting to 0. | Do not expose a plaintext tracker to a public listener. Require a reviewed protected path or exclude it. Confirm each model’s QoS independently. |
| [FMC130](https://wiki.teltonika-gps.com/view/FMC130_Getting_Started_with_AWS_IoT_Core) and [FMB920](https://wiki.teltonika-gps.com/view/FMB920_Getting_Started_with_AWS_IoT_Core) AWS guides name evaluation firmware `03.27.10.Rev.520`. The FMC130 example uses TLS certificates, AWS IoT Custom, JSON and `<IMEI>/data`, which also carries command responses. | Verify general-broker support, firmware availability, version and QoS. Distinguish replies from observations. An AWS example cannot qualify a fleet. |
| [RAKwireless WisGate OS](https://docs.rakwireless.com/product-categories/software-apis-and-libraries/wisgateos/) offers 3.1 and 3.1.1 in the documented gateway MQTT configuration. | A 5-only listener excludes this gateway mode. Use 3.1.1 and qualify the specific uplink and gateway identity separately from downstream sensor identity. |
| [MikroTik KNOT](https://manual.mikrotik.com/docs/internet-of-things/bluetooth/user-guides/bluetooth-tag-tracking-mqtt-thingsboard/) scripts publish GPS and Bluetooth JSON separately. [RouterOS MQTT](https://manual.mikrotik.com/docs/internet-of-things/mqtt/) offers QoS 0–2 with 0 as default. [Digital Matter](https://support.digitalmatter.com/the-mqtt-json-connector) republishes JSON from Device Manager with a serial-derived client ID. | Identify the principal as a gateway or server connector where applicable. Verify its protocol level and upstream buffering separately. Neither guide establishes a FleetIQ receipt loop. |

These are capability examples, with no evidence of deployed version shares.
Record model, firmware, configuration, TLS trust, topic grants, payload
fixtures, packet traces and the exact device deletion trigger. Check offline
buffering, reconnect and reboot both before and after broker PUBACK. Keep
MQTT 3.1 outside the initial profile unless a commissioned device requires it.

## Protocol choices and failure behavior

Section numbers below refer to the OASIS standards for
[MQTT 3.1.1][v3] and [MQTT 5.0][v5]. Each client negotiates independently.
[AWS IoT Core](https://docs.aws.amazon.com/iot/latest/developerguide/mqtt.html)
documents cross-version delivery and shared subscriptions on both versions,
but disallows resuming sessions across versions. Verify the chosen broker’s
behavior, including any stripped properties, before relying on mixed clients.

| Concern | MQTT 3.1.1 | MQTT 5.0 and recommended boundary |
|---|---|---|
| Session recovery | Clean Session 0 resumes or creates persistent state. There is no client-specified expiry interval (§§3.1.2.4, 3.2.2, 4.1). | Use a stable, exclusive Client ID, Clean Start 0 and an explicit positive Session Expiry Interval covering the outage budget. Omission defaults to zero. Check the broker’s effective expiry and Session Present. Re-subscribe on a new session and signal unexpected loss. A client lacking state must close on unexpected resume (§§3.1.2.4, 3.1.2.11.2, 3.2.2, 4.1). |
| Scaling | Shared filters are broker extensions. Standard subscriptions fan out across sessions (§§3.8, 4.7). | Check Shared Subscription Available and SUBACK before using `$share/group/filter`. Selection can change per message. A broken QoS 1 delivery may wait for the same subscriber or move to another. Losing the last session deletes pending shared work. Require tests for ordering, reassignment and offline queue survival (§§3.2.2.3.13, 4.6, 4.8.2). |
| Database stalls | Use broker-specific in-flight and queue limits. No negotiated Receive Maximum (§§3.1–3.2). | CONNECT Receive Maximum bounds broker → subscriber outstanding QoS 1/2 publishes. CONNACK bounds client → broker. Both default to 65,535 and exclude QoS 0. Choose a small window within bounded work capacity. Set packet, byte, rate and broker backlog limits independently (§§3.1.2.11.3–4, 3.2.2.3.3, 3.2.2.3.6, 4.9). |
| Freshness | Put source time and deadlines in the payload (§3.3). | Message Expiry can discard a queued copy before onward delivery starts. Omit for required history. Use explicit deadlines for stale commands and check them at execution. Session expiry is separate (§3.3.2.3.3). |
| User Properties | No protocol field. Carry the stable event key in a versioned payload (§3.3). | Repeated key/value pairs can carry an idempotency key or tenant/device hints. Bound their number and size. Reject ambiguous duplicates or disagreement with the payload. Never trust a hint as authority. A standard forwarded PUBLISH carries no authenticated publisher Client ID (§3.3.2.3.7). |
| Topic aliases | Send the topic each time (§3.3). | Aliases can save bandwidth on repeated long topics. Disable initially. If enabled, bound mappings, expand before routing and ACL checks, and clear them on every network reconnect. They are directional and cannot identify an event (§3.3.2.3.4). |
| Request/response | Use a fixed authorized receipt topic and correlate by the payload key. | Response Topic and Correlation Data support portable request/reply, without forcing a response. Avoid a confused deputy by deriving the destination from the binding. Bound and validate any correlation bytes. Do not require these properties to survive a 3.1.1 hop (§§3.3.2.3.5–6, 4.10). |
| Refusals | PUBACK carries only a packet ID. A disconnect cannot explain a permanent rejection (§3.4). | PUBACK can distinguish not authorized (0x87), quota exceeded (0x97) and invalid indicated payload format (0x99). A negative subscriber ACK terminates that hop. It cannot revoke the device's earlier PUBACK (§§3.4.2, 4.4). |
| Liveness | Keep Alive and a Will indicate connection behavior. With a nonzero interval the server closes after 1.5 intervals without client control packets (§3.1.2). | Honor Server Keep Alive. Will Delay can mask a brief loss if the same session resumes before publication. Track last accepted telemetry and pipeline progress separately (§§3.1.2.10, 3.1.3.2.2, 3.2.2.3.14). |

## Where acceptance happens

1. **Publisher to broker.** QoS 1 transfers ownership to the receiving peer.
   The broker may ACK before onward delivery, even with no subscriber. MQTT 5
   can optionally report `0x10` in that case. Neither QoS 2 nor persistence
   specifies PostgreSQL durability. Delivery uses the lower of publish and
   granted subscription QoS. A QoS 0 source remains best effort
   ([3.1.1][v3] and [5.0][v5] §§3.8.4, 4.1, 4.3, plus 5.0 §3.4.2).
2. **Broker to FleetIQ.** Keep polling during database stalls. Withhold PUBACK
   until [durable acceptance or exact retry](../architecture/ingestion.md#durability-and-retries)
   of the authorized immutable frame and replay context. Return ACKs in
   receive order per connection even when writes complete out of order.
   Fence late workers after reconnect. A crash after commit can redeliver.
   Retry ambiguous writes with the original identity, receipt time and bytes.
   For permanently invalid data, record a bounded rejection before settling
   the transport. Never issue an application success receipt for a rejection
   ([3.1.1][v3] and [5.0][v5] §§4.3–4.6).
3. **Overload and recovery.** Let the receive window fill. If recovery exceeds
   the bounded wait, close and resume with backoff. Both versions require
   retransmission of unresolved QoS flows on session resume. MQTT 5 prohibits
   ordinary in-session retransmission. An error PUBACK/PUBREC (`≥ 0x80`)
   ends that transfer and prevents shared redelivery. MQTT 3.1.1 PUBACK has
   no reason code. Slow consumption can exhaust broker queues while publishers
   still receive PUBACK. Test actual broker behavior under expiry and overflow
   ([3.1.1][v3] §§3.4, 4.4 and [5.0][v5] §§3.4, 4.4, 4.8.2).
4. **FleetIQ to capable publishers.** Use a device-scoped stable submission ID
   and retry until a matching authenticated application receipt arrives.
   Persist the mapping to the first accepted frame atomically with that frame.
   Derive a receipt from this evidence on exact retry and reject conflicting reuse.
   Only add a transactional receipt outbox if autonomous resend is required.
   Packet IDs are reusable, DUP is hop-local and equal payloads may be distinct
   observations. Without a stable producer key, report possible duplicates
   ([3.1.1][v3] §§2.3.1, 3.3.1 and [5.0][v5] §§2.2.1, 3.3.1).

## Rust client shortlist

**First trial.** The independent [`rumqttc-v5-next` 0.35.0][next]
and [3.1.1 sibling](https://github.com/thehouseisonfire/rumqtt/blob/rumqttc-v5-next-0.35.0/rumqttc-v4/Cargo.toml)
inherit [Apache-2.0 and Rust 1.88](https://github.com/thehouseisonfire/rumqtt/blob/rumqttc-v5-next-0.35.0/Cargo.toml).
Evaluate only the v5 client first, with defaults off and `use-rustls-ring`.
The [19 December release](https://github.com/thehouseisonfire/rumqtt/blob/rumqttc-v5-next-0.35.0/CHANGELOG.md)
includes keepalive fixes and synchronous API changes. Pin the version for the
trial and review maintenance history before adopting this recent release.

- Set [`AckMode::Manual`](https://github.com/thehouseisonfire/rumqtt/blob/rumqttc-v5-next-0.35.0/rumqttc-v5/src/lib.rs#L127-L148).
  [`prepare_ack` and `manual_ack`](https://github.com/thehouseisonfire/rumqtt/blob/rumqttc-v5-next-0.35.0/rumqttc-v5/src/client.rs#L1157-L1241)
  support deferred responses. Success queues a request. It cannot prove a
  network write. Drive the event loop separately to avoid self-blocking when
  the bounded request channel is full.
- Strict restart needs an [application-backed SessionStore](https://github.com/thehouseisonfire/rumqtt/blob/rumqttc-v5-next-0.35.0/rumqttc-v5/README.md#L286-L350)
  with atomic checkpoints and one fenced owner per broker/session key.
  Its [protocol checkpoint](https://github.com/thehouseisonfire/rumqtt/blob/rumqttc-v5-next-0.35.0/rumqttc-v5/src/session.rs#L47-L80)
  excludes queued application work. Bound store latency and test failures.

**Alternatives.** [`rumqttc` 0.25.1](https://docs.rs/crate/rumqttc/0.25.1)
has a longer release history, [3.1.1 ACKs](https://docs.rs/rumqttc/0.25.1/rumqttc/struct.AsyncClient.html#method.ack)
and [v5 ACKs](https://github.com/bytebeamio/rumqtt/blob/rumqttc-0.25.1/rumqttc/src/v5/client.rs#L180-L199).
Enable manual mode explicitly. Its [v5 reconnect queue](https://github.com/bytebeamio/rumqtt/blob/rumqttc-0.25.1/rumqttc/src/v5/eventloop.rs#L100-L171)
is in memory. Both Rustls feature paths in its [Apache-2.0 manifest](https://docs.rs/crate/rumqttc/0.25.1/source/Cargo.toml)
pull `rustls-webpki ^0.102.8`, outside the patched range for
[RUSTSEC-2026-0049](https://rustsec.org/advisories/RUSTSEC-2026-0049).
Avoid that dependency graph.

[`paho-mqtt` 0.14.0](https://github.com/eclipse-paho/paho.mqtt.rust/blob/v0.14.0/README.md)
wraps Paho C with both versions, file persistence and OpenSSL support.
Its [Rust manifest](https://github.com/eclipse-paho/paho.mqtt.rust/blob/v0.14.0/Cargo.toml)
declares EPL-2.0, outside [current policy](../../deny.toml).
The [callback](https://github.com/eclipse-paho/paho.mqtt.rust/blob/v0.14.0/src/async_client.rs#L333-L378)
returns handled and [bounded get_stream](https://github.com/eclipse-paho/paho.mqtt.rust/blob/v0.14.0/src/async_client.rs#L1271-L1293)
can drop on saturation. This path lacks a post-commit ACK handle.

Before adoption, approve the [adapter dependency and kind](../architecture/dependency-rules.md),
run the [locked supply-chain checks](dependency-management.md) and test
mixed-version delivery, invalid certificates, broker restart, lost local
checkpoints, full queues, stalled commits, out-of-order completions and lost
receipts against the selected broker and PostgreSQL. Verify the wire trace
shows no early PUBACK and exact replay produces one accepted frame.

[v3]: https://docs.oasis-open.org/mqtt/mqtt/v3.1.1/os/mqtt-v3.1.1-os.html
[v5]: https://docs.oasis-open.org/mqtt/mqtt/v5.0/os/mqtt-v5.0-os.html
[next]: https://github.com/thehouseisonfire/rumqtt/blob/rumqttc-v5-next-0.35.0/rumqttc-v5/Cargo.toml
