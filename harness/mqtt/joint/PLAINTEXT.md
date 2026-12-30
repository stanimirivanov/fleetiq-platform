# CANRover plaintext engineering bench

## TL;DR

Use only for an agreed J1–J4 experiment with disposable synthetic traffic.
The [adapted J3 exception](#adapted-j3-on-a-dedicated-listener) permits
deferred network isolation for a single subscriber outage experiment.
All other runs use the restricted procedure below.
A receipt can delete the board's only copy. An anonymous listener cannot
authenticate the device, the receipt writer or a forwarded publication.
For the original anonymous mode isolate network access to the participants.
In both modes exclude all other receipt writers, including the emulator.
Never bridge this experiment
into a commissioned assignment or use real equipment data or positions.

The feature builds a separate example. The [private server](README.md)
still requires mutual TLS. This bench exercises the same MQTT 5 subscriber,
manual acknowledgement ordering, persistent checkpoint and rate limits
with a dedicated raw frame journal. It does not run the synthetic battery
guest or application normaliser, emit trusted readings, authenticate senders
or qualify an installation. No result counts as [hardware evidence v2](../../../contracts/hardware/mqtt/v2/README.md).

## Build and rehearse offline

Follow the [private lab prerequisites](README.md#rehearse-locally) for
Rust, Python, PostgreSQL tools and preloaded local Docker images. The drill
takes no broker profile. It uses an internal Docker network and a disposable
loopback database. On Linux run from the platform root.

```sh
umask 077
cargo build --locked -p fleetiq-server --features plaintext-bench --example plaintext_bench
export BENCH_BIN="${CARGO_TARGET_DIR:-$PWD/target}/debug/examples/plaintext_bench"
cargo test --locked -p fleetiq-canrover --features plaintext-bench --test bench
python3 -IB -m unittest discover -s harness/mqtt
python3 -IB harness/mqtt/bench_drill.py
```

Expect four original J lines, an adapted J3 line, controls and exit zero.
An internal password-protected broker on a separate port exercises a
3.1.1 device and the MQTT 5 subscriber across a shortened offline interval.
The loopback peer also checks CONNECT credentials and refusal handling.
The test peer checks
the exact receipt topic, QoS 1, non-retention, original identity, outcome
and digest. Tests include a locked transaction, missing and reversed
history, two sources, a restarted subscriber, an old-boot repeat, QoS 0
followed by QoS 1, changed stable bytes, both recovery forms, damaged input,
exclusive local ownership and configuration changes. A loopback MQTT 5
peer holds a receipt PUBACK during shutdown and then tests the unresolved
checkpoint guard. Separate controls exercise stored recovery in both arrival
orders and reversed history after live copies. Each broker drill starts on
a fresh network and publishes its own metadata. The regression cases cover
cross-boot reversals, late ring resets, incomplete journal transactions and
a non-directory session path.

## Prepare a new run without connecting to MQTT

Use a new owner-only directory and a fresh disposable database outside Git
for each assignment. Keep previous evidence intact. This version adds
evidence constraints and ring reset markers to the bench schema. Do not reuse
an earlier build's database or checkpoint with this build. Set
`PROFILE` to its absolute `bench.json` path. Make the file mode 0600.
The profile, login and binding must be regular files of at most 4,096 bytes.
The example uses a documentation address. Never copy a previous session.
The MQTT 5 broker must support persistent sessions of at least 24 hours,
retention, independent exact QoS 1 grants, and on-disk queuing with room
for the outage and backlog. The device may use MQTT 3.1.1.

```json
{
  "host": "192.0.2.1",
  "port": 1883,
  "transport": "plaintext",
  "org": "demo",
  "did": "CR1-000017",
  "catalogue": "es3000-enersys-v1",
  "max_payload": 1400
}
```

```sh
python3 -IB harness/mqtt/bench.py standby "$PROFILE"
```

Before preparation, privately export a provisioning `DATABASE_URL` for a
dedicated PostgreSQL 18.6 cluster on 127.0.0.1 with an explicit port and
a fresh database name of `mqtt_joint_` plus 32 random lowercase hex digits.
Use a login allowed to create roles and databases. Keep fsync and
synchronous commit enabled. Keep the executable fixed throughout the run.

```sh
python3 -IB harness/mqtt/bench.py prepare "$PROFILE"
unset DATABASE_URL
python3 -IB harness/mqtt/bench.py report "$PROFILE"
```

Preparation creates a database, the isolated `bench` schema, a restricted
login and a binding to the profile, database and executable. No active
permission is saved. Keep `bench-session` as a private directory. Both the
launcher and server reject a non-directory before MQTT startup. Existing
checkpoint and temporary checkpoint files must be regular files.
After a partial failure inspect the local resources
before preparing a fresh run. The report queries only local PostgreSQL.

## Adapted J3 on a dedicated listener

The qualification owner deferred network isolation for this engineering
test. Use separate disposable accounts on a dedicated broker. Disable
anonymous access. Allow the device to publish only its own eight uplinks
and to read its own `ack`. Give FleetIQ the inverse grants and make the
recorder read-only. Exclude the emulator. Only FleetIQ may publish receipts.
Use a persistent FleetIQ client ID and keep its session and queued QoS 1
messages on disk for at least 24 hours. The device may use MQTT 3.1.1.
FleetIQ requires MQTT 5 on the same broker.

The public listener is plaintext. Credentials and traffic can be intercepted.
Keep all data and backlog synthetic and disposable. Use test-only passwords,
revoke them after the run and record this limitation in the evidence.
Matching a passive capture cannot authenticate publishers.

Use the fresh private directory and database procedure above. In `bench.json`,
add `"mode": "adapted-j3"`, keep `"transport": "plaintext"` and set `port`
to the operator's TCP port (integer 1–65535, for example 1884).
Omit `mode` for the original
restricted port 1883 procedure. Never reuse that run's session or binding.

Before standby, create `mqtt-login.json` alongside `bench.json` using a
private editor. Use a regular owner-only file (0600, at most 4,096 bytes)
containing a UTF-8 JSON object with exactly two fields, `username` and
`password`. Both values must be nonblank printable strings. Do not put
credentials in the profile, shell arguments, environment or evidence.
Standby validates both files locally. Preparation binds their exact bytes.
A changed login requires a new run. The offline report remains available
after removal of the login and identifies `adapted-j3-plaintext-engineering-only`.

Agree on starting counts, clocks, safe stop thresholds and logging.
Wait for a separate start signal. Confirm the grants, emulator state and
disposable data again at restart. Use this command for **both** starts,
without claiming restricted network access.

```sh
python3 -IB harness/mqtt/bench.py serve "$PROFILE" \
  --start --adapted-j3 --emulator-off --sole-writer --disposable
```

Drain and reconcile the opening backlog first. Follow step J3 below, timing
600 seconds from clean exit. Keep the board, recorder, broker and database
online. Correlate publisher PUBACK totals, retained records, receipt timeouts
and retries with the board log. Require no application receipts during the
outage, `resumed` increasing on restart, one durable effect per original,
and matching receipt hashes including repeats. Reconcile both ring positions.
Stop on changed access rules, unexpected receipts or unsafe queue growth.
Record any unobserved behavior as inconclusive. This exception does not
change the private mTLS server or qualify deployment.

## Confirm the restricted start window separately

Agree on safe stop thresholds, initial T/E counts, clocks and console
capture. Ensure the board has no valuable backlog. Verify exclusive
network access, no other publishers of receipts and the emulator off.
Only after the explicit start signal, acknowledge these conditions afresh
for every start. The flags express operator confirmation. They cannot
verify remote controls.

```sh
python3 -IB harness/mqtt/bench.py serve "$PROFILE" \
  --start --restricted --emulator-off --sole-writer --disposable
```

Wait for a new `subscribed` line. Only the eight exact uplinks are read.
Only `ack` may be published. Require a matching retained `meta` before
queued records. On restart a previously validated snapshot remains in
this same database. Invalid retained snapshots or metadata outside the
two-source profile stop the run. Compatible metadata changes can pass.

| Slot | Bus | Changed v1 list and CRC | Standard IDs and byte lengths |
| --- | --- | --- | --- |
| a1 | 0 | es3000-loco, `8b96bd0c` | 1A7–1A9, 226, 26E, 2A7–2A9, 36E, 46E, all 8 |
| a2 | 1 | enersys-battery, `dea2a3f8` | 1AA and 2AA use 8, 3AA uses 7, 72A uses 1 |

A telemetry batch must contain both nonempty sources. Preserve all bytes
in wire order. Signal interpretation awaits the effective definitions.
The first committed key in `bench.winners` fixes the form, stable bytes
and outcome. Stored recovery reserves the key as quarantined and never
adds an accepted record. At commit PostgreSQL requires a matching first
delivery for every winner and a record for each accepted winner. A key
cannot have both an accepted and a stored first delivery. A repeat
cannot substitute for that delivery. A matching repeat gets the original outcome
without a second effect. A conflicting supported record or verified
stored recovery receives a quarantine receipt only after durable capture.
Unsupported queued data is retained for investigation without an application
receipt. Status, metadata and QoS 0 never earn receipts. The server paces
receipt attempts below eight per rolling second. Excess traffic still
trips the transport limits.

## Run and reconcile

1. **J1** — Run normally for 30 minutes. Compare committed T/E ranges and
   receipt outcomes with the board. Require draining queues and no stuck alert.
2. **J2** — Disconnect the modem for 10 minutes, then reconnect. Verify
   ordered catch-up, source counts and complete board ranges. Check
   `qos1_order_reversals` and `history_order_reversals` independently of
   first arrivals. Each counts only the first matching send per key.
   Compare sequences across creating boots. Only an accepted `queue.reset`
   starts a new sequence for the affected ring, from the event's creating
   boot even if the event arrived late. Check gaps between the reported
   boot ranges against those resets and the device journal.
   Investigate every entry in `awaiting_qos1` and `awaiting_history`.
   The latter lists live QoS 0 winners still missing matching `tlm/hist`.
   Recovery alone cannot prove history delivery.
3. **J3** — Stop only the foreground server with SIGTERM or Ctrl-C. Wait
   for `stopping` and exit zero. Allow the current exchange to finish
   within its original deadline. A nonzero exit means stop and reconcile
   before restarting. Leave the database, broker and board running for 10 minutes.
   Show publisher PUBACK while the board keeps its records. Start the same
   server with the same profile and fresh confirmations. Check session
   resumption, delivery, retries and recovery against the board log.
4. **J4** — Reset the board once during sending. Reconcile T and E across
   creating boots. Require one durable winner per original.

Stop on any nonzero exit, expired permission, changed access conditions or unsafe
queue growth. The server allows five seconds for startup and two hours
total, including startup and shutdown. Only transient failures
retry with bounded backoff. Preserve uncertain checkpoints and reconcile
before restarting. Never discard an active queue to force a clean start.

Run `report` again after stopping. Check ranges by ring and creating boot,
internal gaps, first-arrival reversals, repeats, exceptions, per-bus counts
and missing receipt PUBACKs. Counts include QoS 0 winners. For timing,
`received_us` records host arrival in UTC microseconds since the Unix epoch.
`observed` records the later database insertion. Broker confirmation
cannot prove device release. Compare with the board's unconfirmed journal,
independent timing and capture. Keep the database, executable, run files and
raw data private. Retire the isolated broker session and database only after
reconciling both rings and securing the evidence.
