# Standalone CANRover qualification server

## TL;DR

This server requires mutual TLS. The separate [plaintext engineering
bench](PLAINTEXT.md) has its own compile-time feature, journal and
operator confirmations. It cannot commission a trusted route.

Run the FleetIQ normaliser without an installation or another checkout.
The example uses a dedicated PostgreSQL database, an admitted isolated guest,
a persistent MQTT 5 subscriber and the existing post-commit receipt path.
Only `serve` starts the subscriber. The [software profile](../../../contracts/mqtt/canrover/v1/README.md)
and [commissioning rules](../../../docs/operations/protocol-route-commissioning.md#canrover-test-route)
still apply.

**Synthetic lab only.** An anonymous plaintext endpoint is suitable for
offline standby settings only. It cannot establish exclusive device and
receipt writers. Never bridge it to an authenticated assignment. A receipt
can release the board's only copy. The example catalogue covers one synthetic
battery on bus 0 in slot `a1`. Verify the actual firmware, both source lists,
CAN definitions and MQTT bytes before extending it. A CAN trace alone omits
topic, flags, original encoding, recovery wrapper and receipt digest.

## Rehearse locally

Use Linux with the pinned Rust toolchain, Python 3.11+, OpenSSL 3, psql,
a trusted local Docker Engine and Compose 5.5.1. The host needs access to
internal Docker bridge addresses. Preload the [pinned Mosquitto image](compose.yaml)
and `postgres:18.6-alpine3.23`. From the platform root build one matching set.
Keep the private directory outside the source tree.

```sh
umask 077
export JOINT_BIN="$(mktemp -d)"
mkdir "$JOINT_BIN/examples"
build="${CARGO_TARGET_DIR:-target}"
cargo build --locked --release --target wasm32-unknown-unknown -p fleetiq-canrover \
  --features application-records,battery-catalogue --target-dir target/telemetry-guest
cargo build --locked --release -p fleetiq-protocol-wasm --bins --example componentize
cargo build --locked -p fleetiq-server --bins --example boot_subscriber
cp "$build/release/examples/componentize" "$JOINT_BIN/examples/"
cp "$build/release/fleetiq-protocol-live" "$build/release/fleetiq-protocol-admission" \
  "$build/debug/fleetiq-server" "$build/debug/examples/boot_subscriber" "$JOINT_BIN/"
python3 -IB -m unittest discover -s harness/mqtt -p test_joint.py
python3 -IB harness/mqtt/joint_drill.py
```

The drill takes no endpoint. It creates a private internal broker with
temporary identities, checks actual broker rights and runs PostgreSQL on
a random loopback port. Its database and broker are disposable. Expect J1
through J4, the final controls line and exit zero. An interrupted or failed
drill is inconclusive. The separate historical `qualify.py` and `budget.py`
checks compare the entire runtime tree including examples. Run those checks
from the [compatible runner checkout](https://github.com/stanimirivanov/fleetiq-platform/commit/8b9ab90ec80bef65b9ec63a3d8096f5deca840b8)
with its own builds. Keep their runtime pins and assertions unchanged.

| Part | Accelerated exercise | Additional evidence for a physical run |
| --- | --- | --- |
| J1 | Retained state without receipts, blocked commit, then matching T and E receipts | 30 minutes of traffic, matching receipts, draining rings and no stuck alert |
| J2 | Verify ordered history including unanchored time, then detect a deliberately reversed gap fill | 10 minutes of modem outage, ordered backlog and full board ranges |
| J3 | Stop FleetIQ, receive publisher PUBACK alone, resume the same session and exercise recovery | 10 minutes without FleetIQ, flash retention and the real retry or recovery timeline |
| J4 | Send a new boot and retry old history under the original identity | Witness a board reset during traffic and reconcile both rings across boots |

The test peer checks the exact receipt topic, non-retained QoS 1, outcome,
identity and binary digest. Extra controls cover a second server, a QoS 0
winner followed by a QoS 1 repeat, a conflicting copy, a database lock
timeout with automatic reconnection and a changed grant inventory. The
persistent reader verifies the first decoded batch. The remaining outbox
checks establish broker progress only. No synthetic
result establishes hardware qualification or replaces the v2 evidence review.

## Prepare a separate private lab

Use a fresh dedicated broker with no retired identities and one fixed
assignment. Freeze the independently audited grants for the run, including
restored sessions, and exclude all other receipt writers. Keep any emulator
off. Never reuse a previous lab's credentials, queue or device topics for
another assignment.

The local drill uses a small RAM-backed broker queue and a short outage.
For a full interval verify on-disk broker queuing, at least 24 hours of
session expiry and capacity for peak backlog in both messages and bytes.
Measure and pace catch-up within the existing rolling one-second limits of
16 inputs, 32 KiB of input, eight receipts and 2 KiB of receipts. Rejection
ends the run. Establish the writer and reader grants with a separate broker
operator before sending anything.

1. In a new owner-only directory outside Git, set `PROFILE` to the absolute
   path of a mode 0600 JSON file. For standby, record an IPv4 host, port,
   transport (`plaintext` or `mtls`), org, did and catalogue. Unknown
   `max_payload` and `provisioned_ms` can be null. Running without arguments
   or running `standby` performs no network or database work.
2. For an active synthetic assignment use a private address, the verified
   provisioning instant in Unix milliseconds and the commissioned payload limit.
   The host must match the server certificate. The following example is illustrative.

```json
{
  "host": "192.168.10.2",
  "port": 8883,
  "transport": "mtls",
  "org": "demo",
  "did": "CR1-000017",
  "catalogue": "battery-a1-bus0",
  "max_payload": 1400,
  "provisioned_ms": 1798100000000
}
```

3. Place `ca.crt`, `probe.crt`, private `probe.key` and `inventory.json` next
   to the profile. Inventory is an independent JSON array of 21 effective
   `[principal, "publish" or "receive", literal_topic]` triples. Verify device
   and `probe` IDs bound to the corresponding certificate names, eight
   uplinks, reverse ack and three normaliser outputs. Independently audit
   and establish a persistent deduplicating reader limited to those three
   output topics before starting the server. Never manufacture inventory
   from the expected route.
4. Use a disposable loopback PostgreSQL cluster. Privately export a
   provisioning `DATABASE_URL` using `127.0.0.1`, explicit port and a fresh
   database name consisting of `mqtt_joint_` plus 32 random lowercase hex
   digits. The login needs database and role creation. Run preparation once.

```sh
python3 -IB harness/mqtt/joint.py standby "$PROFILE"
python3 -IB harness/mqtt/joint.py prepare "$PROFILE"
unset DATABASE_URL
```

Preparation creates the database, migrates it, registers one route for the
admitted artifact and writes a limited login. It never contacts MQTT or
drops a database. On failure inspect the partial state privately. Start
a new run with fresh names. Keep the keys, database, login, binding and
checkpoint under private custody.

Two lab triggers in the new disposable database observe claims and conflicts.
The subscriber processes one input per transaction. An insert attempt that
loses to an existing accepted key counts as a repeat only if the transaction
commits without a conflict. Rollback removes the markers. This adds test
instrumentation and records no payloads. Never install it on a shared database.

## Start only on the agreed signal

Verify synchronized clocks, an exclusive writer, backed-up evidence, safe
queue limits and the approved run window. In one terminal run
`python3 -IB harness/mqtt/joint.py serve "$PROFILE"`. In another run
`python3 -IB harness/mqtt/joint.py report "$PROFILE"`. Require an active
process and a **new** subscriber generation in state `subscribed` before
starting traffic. Historical status alone cannot prove readiness.

For J3 stop only the foreground process with SIGTERM or Ctrl-C. Wait for
exit zero and `disconnected`. Leave the broker, database and device running.
Restart `serve` with the same profile, binaries, policy and checkpoint.
The server retains one owner across transient retries with delays of 1, 2,
4, 8 and 16 seconds and a two-hour process limit. A stable 30-second
connection resets the delay. Stop and reconcile on any nonzero exit.
Fence both directions before policy changes or retirement. Preserve all
evidence and reconcile queued work before disposal.

Collect a final report with the owner stopped. Compare inclusive accepted
ranges by ring and creating boot with console and passive capture. Internal
gaps alone cannot show leading, trailing or cross-boot loss. Check
`order_reversals` for decreases in first-acceptance sequence within each
ring and boot. Verify zero `untracked_winners` before using order or repeat
counts. `accepted_repeats` includes matching QoS 0 copies and redeliveries.
Count quarantine separately. Check outstanding `pending_outputs` with the
reader. Receipt timings are best-effort broker observations. They can
miss attempts, including repeats. Compare duplicates and delivery with the
independent capture and actual board ring state. Do not infer a physical
pass from this report. Keep raw traffic, settings, credentials and identifiers
outside Git and review even aggregate evidence before sharing.
