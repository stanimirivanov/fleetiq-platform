# Synthetic MQTT 5 broker trial

## TL;DR

Run the locked harness example against a disposable broker. Read the
[qualification record](../../docs/development/mqtt-client-qualification.md)
for the observed trace and limits.

For accelerated CANRover J1 through J4 with only this repository, use the
[standalone qualification server](joint/README.md).
For a disposable two-bus experiment under separately confirmed network
isolation, see the [plaintext engineering bench](joint/PLAINTEXT.md).

## Compare CANRover retry bytes offline

Use this check before the broker drills to compare two observations from
one independently verified device assignment. It needs the platform checkout,
the pinned Rust toolchain and Python 3.11+. It uses no broker, database,
simulator, deployment checkout or hardware. Run from the repository root.

```sh
cargo build --locked -p fleetiq-canrover --example retry_pair
python3 -IB harness/mqtt/retry_pair.py
```

The Python checks use the [pinned synthetic vectors](../../contracts/mqtt/canrover/v1/README.md).
They cover live-to-history retries, normal recovery, changes to stable
content and identity, and invalid input. Keep real data out of this suite.

### Comparing authorized observations

Follow the [v2 authorization and custody rules](../../contracts/hardware/mqtt/v2/README.md)
before collection. For a live source use an independently approved read-only
observer on exact device topics. Use an isolated client ID, a clean session
and no Will. Publish nothing. Verify which other consumers can send receipts.
A broker can redeliver the same message to the observer. Confirm distinct
device sends independently before calling them retries. A subscriber alone
cannot establish the publisher's QoS, retain flag, PUBACK or queue release.

In a private workspace outside Git and CI, supply exactly three ASCII lines
on standard input. Use single spaces, decimal numbers and uninterrupted hex.
The first line gives the approved scope and payload limit in bytes. Use the
original publications, including their outer fields. Do not re-encode CBOR.

```text
ORG DEVICE MAX_PAYLOAD
1 0 FIRST_FULL_TOPIC FIRST_CBOR_HEX
1 0 SECOND_FULL_TOPIC SECOND_CBOR_HEX
```

The first two columns are QoS and RETAIN. Only non-retained QoS 1 queue
records and normal recovery are comparable. The limit must be 512–16,384.
Keep QoS 0 copies, stored recovery and retained snapshots separate. Feed
the already built binary through a private pipe, never through arguments.
The example reads at most 65,857 bytes and reports one fixed result.

```sh
"${CARGO_TARGET_DIR:-target}/debug/examples/retry_pair" < "$PRIVATE_PAIR"
```

| Result | Exit | Interpretation |
|---|---|---|
| `same-record` | 0 | Same scope, ring, creating boot, sequence and all stable bytes |
| `different-key` | 1 | The two identities differ within the approved scope |
| `changed-content` | 1 | Same key with different stable bytes |
| `incomplete` | 2 | Input unreadable, unsupported, outside scope or insufficient to compare |

Treat any missing output or unexpected exit as incomplete. Equality is a
byte comparison only. Even two identical damaged application records can
share a key. This check grants no admission, generates no receipt and makes
no hardware verdict. Record the source, transformation and chronology
privately for independent review. Physical interruption, reboot and
withheld-receipt cases still require a separately authorized bench.

## Run the trial

Use an ordinary Linux account with Python 3.11+, OpenSSL 3, a trusted local
Docker Engine on the default Unix socket, Compose 5.5.1, writable tmpfs at
`/dev/shm` and direct host access to internal bridge addresses. From the
platform repository root, point `FLEETIQ_DEPLOY` at a local deployment clone
containing [the merged #211 fixture](https://github.com/stanimirivanov/fleetiq-deploy/commit/54bb44e1324962f99537307d3e5025df7d17f2e0).

```sh
cargo build --manifest-path harness/Cargo.toml --locked --example mqtt
export FLEETIQ_DEPLOY=../fleetiq-deploy
python3 -I harness/mqtt/run.py harness/target/debug/examples/mqtt
```

Adjust the binary path when using a custom Cargo target directory. The runner
reads only the pinned Compose model, ACL and broker configuration from Git.
No deployment instance, application, physical devices or field credentials
participate. Treat all generated identities and payloads as public test data.
Never reuse the one-day CA or trust it outside the disposable project.

The runner creates a private directory and a fresh internal network without
published ports. Each phase runs a new client process in the same directory.
Between start and resume it gracefully stops Mosquitto, checks the database
exists and restarts the broker while the keeper retains its address and RAM
volume. This checks graceful restart only. The final phase exercises lost
local state. Require the exact completion line from every phase, exit zero
and an empty project inventory after cleanup. For a negative control substitute
`/usr/bin/true` for the binary and expect `Incomplete MQTT start` with exit 1.

On cleanup failure use the reported project label to inspect only this run's
containers, networks and volumes. Verify ownership before removing them.
Never prune shared Docker state. A failed or interrupted run is inconclusive.

## Run the opt-in ingest drill

Use the Linux and deployment prerequisites above, the pinned Rust toolchain
with `wasm32-unknown-unknown`, and `psql`. Set `DATABASE_URL` privately to a
disposable local PostgreSQL cluster with permission to create databases. Use
a TCP URL with an explicit user and loopback host, without query options.
The build needs a fully migrated development database. The drill connects
to the maintenance database `postgres`, migrates a fresh `mqtt_<uuid>`
database and drops only that database on exit.

```sh
export FLEETIQ_DEPLOY=../fleetiq-deploy
cargo build --locked -p fleetiq-mqtt-gateway --target wasm32-unknown-unknown --release --target-dir target/mqtt-guest
cargo build --locked -p fleetiq-protocol-wasm -p fleetiq-server --bins
cargo build --locked -p fleetiq-protocol-wasm --example componentize
python3 -IB harness/mqtt/ingest.py "${CARGO_TARGET_DIR:-target}/debug"
```

The drill keeps the pinned image and isolated Compose topology. It lowers
the broker packet ceiling to 1,024 bytes and replaces the lab ACL with one
exact contract topic pair for `alpha` and `probe`. It admits the freshly
componentized guest through the isolated identity child before seeding
synthetic metadata, release and route. An independent Python MQTT 5 client
verifies a foreign-topic denial and subscribes before sending example A.
The drill signals the subscriber during a blocked schema check and again
during a blocked replay insert. It requires graceful exit with the locks
still held, no premature success and broker redelivery on restart. It then
releases the replay lock and compares the receipt
and durable frame with the [contract vectors](../../contracts/mqtt/v1/examples.json).
It starts a separate replay worker, verifies a single decoded count and no
replay receipt, retries A, then requires positive denial and route isolation
for conflicting B with the original history intact.

Require exit zero and the final cleanup line. On cleanup failure inspect
only the reported database or project. This tests the synthetic path, not
broker policy qualification, field hardware or a durable publisher spool.
The publisher sees broker PUBACK and application receipts. Subscriber
PUBACK ordering is covered separately by the adapter transport tests.

## Run the recovery workload

First run the deterministic socket-pair regressions with Python 3.11+.
They check both PUBACK orders, disconnect reporting, an expired offline wait
and a discarded match completing at 10,000.1 ms.

```sh
python3 -IB -m unittest discover -s harness/mqtt -v
```

For the live run use the ingest drill prerequisites and all three build commands above.
Use Python 3.11+ with SQLite 3.35+ and a disk-backed local `target/`.
Run both checks from the platform root with the same private environment.

```sh
python3 -IBu harness/mqtt/ingest.py "${CARGO_TARGET_DIR:-target}/debug"
python3 -IBu harness/mqtt/recovery.py "${CARGO_TARGET_DIR:-target}/debug"
```

Require zero exits, three JSON records and the final recovery cleanup line.
Records precede cleanup. A failed phase reports the exception class, sent
but outstanding counters and IDs, and missed budgets without logging payloads.
A failure leaves the run inconclusive even when a record looks complete.
On failure use the same project and database cleanup rules as above.
Run the unchanged queue limits first (32 messages, 524,288 bytes), then
change only the count or only the byte limit. Each case uses a separate
database and broker project with one tenant,
one gateway, one subscriber, MQTT 5 over mutual TLS and six 26-byte frames.
Keys are ASCII `trial731` followed by the eight-byte big-endian counter 1–6.
Each count equals the counter. Each run has a fresh synthetic identity space.

1. Persist the six bound frames in a single-writer SQLite file under
   `target/`. Commit attempts before sending. Reopen on every operation.
   With the subscribed adapter stopped, send 1–4 sequentially, awaiting
   each broker PUBACK. This intentionally exceeds the **single active
   spool head** rule to force queue pressure. Never do this in service.
2. Gracefully stop Mosquitto, measure its saved database and restart.
   The control requires receipts 1–4, then live event 5 as an ordering
   barrier and exact history 1–5. It ends here. Both reduced queues must
   restore only 1 and 2. Use the same live event 5 as a barrier.
   Consume its matching receipt at the wire boundary and discard it before
   updating the spool. Check the exact accepted set, origins and replay work.
3. Reconnect both clients. Recover outstanding sent frames from disk with
   fresh QoS 1 exchanges, including reused packet IDs. Require the original
   first receipt times and one durable set per key. Recovery is triggered
   by the drill operator. This does not qualify retry jitter or parking.
4. Queue 6. With the adapter stopped, the injector resumes its session,
   observes Session Present and the unacknowledged copy, then sends
   DISCONNECT with Session Expiry zero. Require a terminal session mismatch
   on adapter restart, silence and outstanding 6. Under the drill's exclusive
   ownership, clear the broker session with Clean Start and archive the
   local checkpoint. Even a failed reconnect can leave new broker state.
   Reconcile 6 and require an empty spool.
5. Truncate 6 by one byte. Require terminal rejection, silence and unchanged
   history. Drain through the separate replay worker. Require exactly one
   correct decoded count per accepted identity and no replay receipt.

### Observed synthetic run

2026-12-22, debug server, release Wasm guest, Linux, disposable PostgreSQL
and the pinned Mosquitto fixture. The successful ingest and recovery
runs exited zero with cleanup. The unchanged queue restored all four offline
events in 4,566, 5,526, 6,369 and 8,330 ms from their respective publishes.
The live barrier took 1,277 ms. Its saved broker database was 679 bytes.

A separate control run during concurrent tests exited 1 in the restored
receipts phase. Event 3 timed out after 10,002.726 ms. Events 3 and 4 were
still outstanding. Only 3 had exceeded budget at the measurement point.
This interrupted run cannot establish which broker copies survived.

| Queue messages / bytes | Receipt ms for 1–6 | Discarded 5 ms | Spool drain ms | Replay drain ms | Adapter peak KiB |
| --- | --- | ---: | ---: | ---: | ---: |
| 2 / 524288 | 4262, 5147, 930, 885, 1071, 980 | 853 | 3184 | 7124 | 32176 |
| 32 / 52 | 4401, 5208, 1343, 816, 905, 998 | 1099 | 3340 | 6392 | 31828 |

For every expected receipt, including discarded 5, use one ten-second
deadline from PUBLISH through validation and transport ACK. This includes
offline queuing and broker restart. PUBACK and receipt can arrive in either
order for live exchanges. The JSON `wire_attempts` retain nanoseconds before
rounding. `elapsed_ns` measures a match, `observed_ns` measures time to
establish a lost copy and `waited_ns` measures an incomplete wait.
A late match or receipt timeout fails the run. `late_receipts` lists late
matches and `missed_budgets` also includes receipt timeouts.
Spool drain includes reconnect and confirmation of 3–5. Replay drain includes
worker startup and polling through six first-generation completions. Memory
is Linux VmHWM on the reconciling adapter only, excluding isolated children,
broker and database. Both reduced queues measured a 12,288-byte SQLite file on ext4
and a 411-byte saved Mosquitto database on tmpfs. These are logical file
sizes, excluding temporary journals, filesystem overhead and PostgreSQL.
This does not test host power loss or a broker crash.

The accepted IDs from both pressure runs follow by counter (omit the common
`mqtt.v1.` prefix). The runner reports full IDs and compares the sets with
the independent spool, including the exact payload and key. The control
accepted 1–5 only. It never published 6.

```text
1 ecea8938a07b6d7fb779e9ea0d0ffebfbfff0d0232d2e631b419c81478ff9a08
2 5a9394e40476e975f49283390428e319679bc38aec7232450bfd2302d3584a33
3 49e8afc5aad253f72ae1d07e19563fa2b00bba30bf588495cbca0347f494f0e5
4 7bcd16fa256f33c0844f669a60e1be02d5dc2fa4497f855d169ef573faa4b918
5 4519ddb84f9b35af8e623f8047111d27c363e5a40b01a97519d23c8d082ba1d0
6 73e8fa972455f42aa751b75432e7990c38fceb2ac86a7bb90d2a36955102ccef
```

Per reduced queue, the broker acknowledged all four offline sends. Copies 3 and 4
were lost under pressure, session expiry discarded 6 and the injector
discarded receipt 5. Those **four first attempts lacked usable receipts**.
All four recovered on attempt two. Zero valid events remained lost,
zero duplicate accepted IDs or decoded effects occurred and the poison
frame produced no success. No delivered match exceeded the ten-second wait.
The harness does not time the adapter's internal five-second deadline or
qualify deployment memory, disk, sustained throughput or full queue capacity.
Keep intake fenced on session loss and retain unconfirmed records through
reconciliation. Enforce one active head and separately establish deployment
resource limits before enabling traffic.

## Run the real simulator interoperability drill

Use the [ingest prerequisites and builds](#run-the-opt-in-ingest-drill), Linux
procfs, disk-backed writable `/var/tmp`, tar, Node 24.18.0 and pnpm 12.30.1.
Pre-cache the locked simulator production dependencies in the local pnpm
store on the checkout filesystem. Use a disposable cluster whose connecting
role can terminate its own backends. Run without other workloads competing
for the ten-second exchange budget.

The runner reads [simulator #111's reviewed head](https://github.com/stanimirivanov/fleetiq-simulator/commit/22270c09200db788c60df5bb237c87bb21d9b5c1)
and [deployment #211](https://github.com/stanimirivanov/fleetiq-deploy/commit/54bb44e1324962f99537307d3e5025df7d17f2e0)
directly from Git. It extracts the CLI source and lockfile into a disposable
directory under `target/`, installs offline with scripts disabled, and runs
`node src/cli.ts mqtt` with the exact loopback port approved. It leaves the
peer checkouts untouched. Keep the independent broker trial, ingest drill,
recovery workload and simulator controlled-responder tests as separate checks.

```sh
export FLEETIQ_DEPLOY=../fleetiq-deploy
export FLEETIQ_SIMULATOR=../fleetiq-simulator
python3 -IB -m unittest discover -s harness/mqtt -v
python3 -IBu harness/mqtt/interop.py "${CARGO_TARGET_DIR:-target}/debug"
# Negative control, expect exit 1 and "MQTT drill failed: Inspect decoded observation".
python3 -IBu harness/mqtt/interop.py "${CARGO_TARGET_DIR:-target}/debug" --omit-replay
```

Require exit zero and `Both MQTT simulator versions and cleanup passed` for
the normal run. The negative control stops on the first version, deliberately
leaving the replay worker off and applying the same Inspect assertion to the
queued message. Any other failure is inconclusive. Both paths close children,
drop the UUID database, remove the Compose project and verify its inventory,
then remove the private source, TLS and sender directories. Follow the
[cleanup guidance](#run-the-trial) for reported failures. After a hard kill
also check ownership of residual `mqtt-spool-*` directories under `/var/tmp`.
Never attach private files, payloads, credentials or packet captures to results.

### What the drill proves

Each version starts with a new spool, database, CA, broker, network and
subscriber session. A test-only fault gate terminates loopback mTLS with a
`localhost` SAN and pins the exact gateway certificate. It re-encrypts the
same packets to the internal broker with that identity and verifies its IP
SAN. No broker port is published. The simulator sends `gateway-a` on CONNECT.
Mosquitto enforces `use_username_as_clientid`, so the commissioned effective
ID and principal are both `publisher-a`. Only `probe` may publish receipts.
Both grants are exact. The gate permits one reviewed QoS 1 exchange at a
time. Four simulator publications and three independent probes per version
stay within the profile traffic limits even if combined in one second.

1. Before commit, block the replay insert and terminate only its waiting
   PostgreSQL backend. Require publisher PUBACK, rollback, silence, subscriber
   reconnect and redelivery against the held lock. Release it and intercept
   the exact application receipt. Stop the subscriber after commit, close the
   gateway connection without forwarding the receipt and kill the simulator
   after its durable PUBACK update.
2. Restart the subscriber and drain the isolated Wasm replay. Restart the
   CLI against its original spool on each retry. Compare every frame to
   [vector A](../../contracts/mqtt/v1/examples.json) and require fresh packet
   IDs. Substitute the wrong key then wrong digest on the return hop. Each
   must leave the durable head intact. Forward the fourth match unchanged
   and require gateway PUBACK, successful CLI exit and an empty pending slot.
3. Check both authenticated Inspect and MQTT diagnostics for the first
   receipt timestamp, message ID, package, decoded count and source.
   Inspect exposes no telemetry values. Independently require the sole
   stored observation to be the good integer `gateway/count = -7`.
   Require 403 for the other tenant on both endpoints. Check missing client
   certificate denial and use a separate MQTT 5 client to require denial
   of a foreign uplink and forged receipt, then inject conflicting B. Require
   subscriber isolation, no success and unchanged original history.

### Local evidence for deployment follow-up

2026-12-23, Linux, PostgreSQL 18.6, debug platform binaries from
`63b85b51d94881951a81342fe08fc624e19c6890`, release guest and the pins above.

| Publisher | PUBACKs | Pending after attempts | Cleared | Accepted / completed / observed | Cross-tenant | Cleanup |
| --- | ---: | --- | --- | --- | --- | --- |
| 3.1.1 | 4 | 1, 2, 3 | 4 | 1 / 1 / 1 | 403 twice | passed |
| 5.0 | 4 | 1, 2, 3 | 4 | 1 / 1 / 1 | 403 twice | passed |

Both versions passed the rollback, restart, substitution, denial and conflict
checks. Omitting replay failed at the expected Inspect assertion. This
software-only result covers the specified synthetic route. Installed rollout,
broker policy qualification, TCP/UDP changes and physical Teltonika or
CANRover qualification remain outside this drill.

## Run the isolated CANRover transport drill

Use the [trial prerequisites](#run-the-trial), the pinned Rust toolchain and
a Linux account with access to the disposable internal Docker network. Set
`FLEETIQ_DEPLOY` to the deployment clone. The driver reads the same pinned
Compose model and configuration from Git. It edits only temporary copies.

```sh
python3 -B harness/mqtt/canrover.py
cargo test --locked -p fleetiq-mqtt --test transport
cargo build --locked -p fleetiq-mqtt --example canrover
python3 -IBu harness/mqtt/fms.py "${CARGO_TARGET_DIR:-target}/debug/examples/canrover"
```

Require exit zero, both publisher levels and the final cleanup line. Follow
the [project cleanup procedure](#run-the-trial) on failure. Keep the independent
gateway trial and its 1,024-byte ingest packet ceiling unchanged.

Each publisher gets a new lab, CA and distinct device and normaliser certificates
with fixed effective client IDs. The synthetic DID repeats only across isolated
brokers. The [Dynamic Security plugin](https://mosquitto.org/documentation/dynamic-security/)
checks literal subscriptions separately from send and delivery rights. Deny
all three by default. A static read ACL alone can return successful SUBACK
for a filter whose deliveries it blocks. Require explicit denial of missing
client certificates, foreign and reversed rights, shared and wildcard filters.

1. Connect the [MQTT 5 subscriber](../../crates/mqtt/src/canrover.rs) with
   Clean Start false, 86,400-second expiry, manual ACK and Receive Maximum
   one. Require all eight fresh QoS 1 grants. Preserve the published retain
   flag and request snapshots only on new subscriptions. Treat all retained
   state as snapshots for this drill. No liveness inference is possible.
2. Connect a clean MQTT 3.1.1 or 5.0 publisher with a retained status Will.
   Subscribe to the exact acknowledgement topic at QoS 1. Compare every
   delivery with the scripted topic, flags and bytes. Check retained metadata
   and status and a QoS 0 live copy without receipts. Roll back the boot event
   behind a commit barrier. Require silence through a PINGRESP, disconnection
   and identical DUP redelivery after graceful broker restart and session
   resumption.
3. Commit under the controlled handler, authorize the immediate QoS 1
   non-retained CBOR receipt and require its successful broker PUBACK before
   separately authorizing subscriber PUBACK. Check exact receipts for the
   boot, telemetry, alarm, diagnostics and recovery examples. The loopback
   peer observes both outgoing packets directly and tests interrupted replies,
   revoked settlement, partial grants and overload.
4. Exercise 1,133-byte normal and 1,103-byte stored recovery envelopes with
   opaque synthetic bodies. Check 1,400 bytes at level 4 and 16,384 at level 5,
   rejecting one extra payload byte. Reject a retained event at the subscriber.
   Separately queue an event, stop Mosquitto and remove only the diagnostic
   subscription grant. After restart require failure before any callback.
   With the owner stopped, inspect the disposable session for both the
   specific refusal and the unsettled event.

### FMS software limits and recovery

| Boundary | Qualification limit |
|---|---|
| Device payload | 512–16,384 configurable bytes |
| Whole MQTT packet | 16,489 bytes including up to 105 bytes framing. A 16,490-byte frame must receive disconnect reason 0x95 |
| Per subscriber, rolling second | 16 incoming publications and 32,768 payload bytes |
| Per subscriber, rolling second | 8 receipt attempts and 2,048 payload bytes, at most 512 bytes each |
| Local work | One active callback, one waiting input, one request, two control events and one outgoing publication in flight |
| Time | Five seconds for connection and subscription, five seconds per delivery from arrival |
| Broker | One in flight, 32 queued messages and 524,288 queued bytes, persistent database on the lab RAM volume |

The host accepts no optional PUBLISH properties. Non-retained records require
QoS 1 except for the extra live copy. Both windows survive reconnects on the
same subscriber object and reset on process restart. These are test limits.
Do not infer sustained capacity or crash survival.

For [#755](https://github.com/stanimirivanov/fleetiq-platform/issues/755),
compose the handler with [commissioning](../../docs/operations/protocol-route-commissioning.md#canrover-test-route)
on each connection. Check the original assignment before opening a session,
commit through the pinned route and hold a fresh permit through each effect.
Cancel the entire connection on authority loss. Bound retries to transient
failures. Isolate mismatched checkpoints, interrupted exchanges, denials and
overload for reconciliation. Never replay a saved receipt automatically.
Fence both directions and retire the assignment on rollback.

This [#753](https://github.com/stanimirivanov/fleetiq-platform/issues/753) drill
uses a scripted commit decision and precomputed responses. It establishes
transport behavior only. Decoder validation, PostgreSQL custody, simulator
integration, deployment and hardware qualification remain separate.

## Prove the first CANRover receipt

Run [boot.py](boot.py) from the platform root on Linux. Use the
[private trial prerequisites](#run-the-trial), Node 24.18.0, pnpm 12.30.1,
the cached production dependencies, OpenSSL, tar, psql, the pinned Rust
toolchain and its Wasm target. Use disk-backed, executable `/var/tmp`.
Supply `DATABASE_URL` privately for a disposable PostgreSQL 18.6 cluster
on IPv4 loopback with database creation rights. Migrate the build database
first. Do not use shared brokers, existing sender state or field credentials.

The driver reads [simulator 54ba891688e06854f1173b5b67725a9a2dd21897](https://github.com/stanimirivanov/fleetiq-simulator/commit/54ba891688e06854f1173b5b67725a9a2dd21897)
and the [deployment lab fixture](https://github.com/stanimirivanov/fleetiq-deploy/commit/54bb44e1324962f99537307d3e5025df7d17f2e0)
from local Git objects. Both checkouts stay untouched. Each version gets
a fresh internal broker, private CA, session, migrated database and spool.
The driver installs the pinned CLI offline with lifecycle scripts disabled.

```sh
export FLEETIQ_DEPLOY=../fleetiq-deploy
export FLEETIQ_SIMULATOR=../fleetiq-simulator
cargo build --locked -p fleetiq-canrover --target wasm32-unknown-unknown --release --target-dir target/mqtt-guest
cargo build --locked -p fleetiq-protocol-wasm -p fleetiq-server --bins
cargo build --locked -p fleetiq-protocol-wasm --example componentize
cargo build --locked -p fleetiq-server --example boot_subscriber
python3 -B harness/mqtt/canrover.py
python3 -IB -m unittest discover -s harness/mqtt -v
python3 -IBu harness/mqtt/boot.py "${CARGO_TARGET_DIR:-target}/debug"
python3 -IBu harness/mqtt/boot.py "${CARGO_TARGET_DIR:-target}/debug" --omit-receipt
```

The exact sender invocation inside the extracted simulator is
`node src/cli.ts canrover-boot --config "$state/config.json" --allow-test-target "127.0.0.1:$port"`.
The harness chooses the bound ephemeral port. The private config carries
the same port, version, fresh CA and device key pair. Only `action` changes
from `publish` to `resume`. The fault gate authenticates the exact device
certificate, verifies the internal broker certificate and forwards the
same identity, clean CONNECT, exact QoS 1 subscription and unaltered E1
publication. The broker has no published port.

1. Admit the freshly wrapped guest, register the device and pin its route
   and artifact. Probe denials and audit the lab ACL before using the
   [real subscriber](../../crates/server/examples/boot_subscriber.rs).
   The [single-event sender](https://github.com/stanimirivanov/fleetiq-simulator/blob/54ba891688e06854f1173b5b67725a9a2dd21897/docs/canrover-boot.md)
   omits birth traffic. Before each attempt the independent publisher sends
   synthetic retained metadata and status using the same device identity
   while the sender is stopped. On MQTT 5 require reason 0x10 before the
   first subscription. Check both snapshots in the lab table before E1.
2. Forward the real broker PUBACK. Check the exact single-entry accepted
   receipt against the [pinned fixture](../../contracts/mqtt/canrover/v1/VERIFY.md)
   and query committed history independently. Drop this reply. Require
   sender exit 3, accepted PUBACK and the original pending checkpoint.
   With one message in flight, a subsequent status marker reaching the
   subscriber establishes settlement of the boot before shutdown.
3. Restart both processes with their original checkpoints. Alter one digest
   byte on the return hop and require the record to stay pending. Restart
   again and forward the matching reply unchanged. Require receipt PUBACK,
   sender exit 0 and a cleared pending slot. A further resume must recover
   acceptance without a new PUBACK. At each step compare the original
   publication, stable bytes, arrival time, route and execution fingerprint.

### Synthetic result and cleanup

On 2026-12-27 both 3.1.1 and 5.0 returned three successful broker PUBACKs.
The sender stayed pending twice and released on the third application
reply. Each database held one raw message, one accepted event, one pending
application delivery and zero protocol replay items. No application consumer
ran. This establishes software custody only. Keep the independent transport,
controlled responder and gateway drills separate. Installation, physical
qualification, device state interpretation and later processing remain open.

Require both cleanup lines, exit 0 and `Both CANRover simulator versions and cleanup passed`.
The negative control drops the third receipt too. Both versions must remain
pending and clean up before exit 1 with
`MQTT drill failed: missing boot receipt after restart`. Any other failure
is inconclusive. The driver stops owned children, removes the lab project
and checks its inventory, drops the UUID database and deletes temporary
source, certificate and state directories. After interruption follow the
[project cleanup guidance](#run-the-trial). Inspect only this run's reported
database and owned `fms-state-*`, `fms-boot-*` or `mqtt-source-*` directories.
Never publish private files or captures.

## Verify CANRover recovery

Use the [boot drill](#prove-the-first-canrover-receipt) database, lab and
Rust build prerequisites. The [recovery driver](recover.py) uses the
independent synthetic publisher. No simulator checkout or Node tools are
needed for this check.

```sh
python3 -IBu harness/mqtt/recover.py "${CARGO_TARGET_DIR:-target}/debug"
```

On MQTT 3.1.1 and 5.0 expect two attempts and cleanup per version. The
test peer acknowledges MQTT but discards the first application results.
After subscriber restart it resends the same recovered E1 boot and the
99-byte stored example. Check the exact accepted and quarantined receipts,
one immutable boot and pending work item, no replay, and one pending alert
per stored arrival. A subsequent snapshot confirms subscriber progress.
This models loss at the peer and does not qualify firmware or a live device.

## Verify CANRover state

Use the [boot build and private lab prerequisites](#prove-the-first-canrover-receipt)
with a writable executable temporary directory. The state drill uses the
independent synthetic publisher. It needs no simulator checkout. Keep the
original opaque boot and recovery drills separate.

```sh
python3 -IBu harness/mqtt/state.py "${CARGO_TARGET_DIR:-target}/debug"
```

Require exit zero and both publisher cleanup lines. The driver verifies
the [six synthetic examples](../../contracts/mqtt/canrover/v1/state-examples.json)
against the independent encoder. It restores a retained Will, publishes
metadata, a newer birth and a stuck queue, then resumes the durable session.
A duplicate, delayed Will and a mismatched claim precede the heartbeat
that clears the alert. Check subscriber generations, stored evidence,
quarantine and receipt silence. Follow the [cleanup guidance](#run-the-trial)
for the disposable project and database. Remove only owned temporary
`fms-state-*` and `fms-worker-*` directories after interruption.

## Verify CANRover normaliser delivery

Use the [boot drill prerequisites](#prove-the-first-canrover-receipt)
with PostgreSQL 18.6, a writable executable temporary directory and the
private broker lab. Build the combined telemetry guest separately. Run
from the repository root with synthetic inputs only.

```sh
cargo build --locked --release --target wasm32-unknown-unknown -p fleetiq-canrover \
  --features application-records,battery-catalogue --target-dir target/telemetry-guest
cargo build --locked -p fleetiq-protocol-wasm -p fleetiq-server --bins --example componentize --example boot_subscriber
python3 -IBu harness/mqtt/normaliser.py "${CARGO_TARGET_DIR:-target}/debug"
cargo test --locked -p fleetiq-mqtt --test transport canrover::
cargo test --locked -p fleetiq-server --lib -- canrover::tests::telemetry::publication \
  canrover::tests::telemetry::projection canrover::normaliser::wire
```

The [driver](normaliser.py) uses a separate mutual TLS reader restricted
to three literal outputs and a private SQLite database. Check exact CBOR,
topic, QoS and retain flags. Before attaching the reader, interleave
heartbeats and telemetry. Require the initial snapshot exclusion, one
eligible receipt and a confirmed loss on one connection with broker
receive maximum one. The normaliser drill alone allows a 16,384-byte
device payload. Keep the other private drills at their existing limits.

Block database progress after a broker PUBACK and kill the subscriber.
Stop Mosquitto and attempt delivery offline. Resume both sessions. Queue
a new owner while the sender holds its pre-publication authority, then
commit that replacement while the post-PUBACK check waits. Expect no
progress by the old owner. Verify the telemetry resend before the
equipment alarm and unknown-ID group, then repeat the crash on the
confirmed loss. Check [four logical results](../../contracts/mqtt/canrover/v1/VERIFY.md#normaliser-delivery),
one device receipt and no extra application work.

Expect `normaliser output and cleanup passed` for both 3.1.1 and 5.0
device publishers and exit zero. The separate Rust transport peer
injects a delayed duplicate PUBACK during the next exchange and
checks the single in-flight limit during reader outage. PostgreSQL tests
exercise the populated 0071 to 0072 upgrade, UTC exhaustion, changed
authorities and 1,200-sample revisions. Keep all existing drills.
After interruption follow [project cleanup](#run-the-trial) for the owned
project and database. Inspect only this run's `fms-*` and `fms-worker-*`
temporary directories and keep private files out of reports.

## Qualify the CANRover v1.0 software path

Use the [boot prerequisites](#prove-the-first-canrover-receipt) and the
[reviewed profile](../../contracts/mqtt/canrover/v1/README.md) at CANRover
`cd8a61068cdb5c573c13933947fbb4cfdf6633b9`. Keep the approved live QoS 0
exception. Use a disposable loopback PostgreSQL 18.6 cluster with rights to
create roles and databases and terminate the connecting role's own backends.
Reserve an idle Linux host. Run from a clean platform checkout containing
this runner and [the reviewed runtime](https://github.com/stanimirivanov/fleetiq-platform/commit/1a2882230682e9e51df73977543eb3d64c336c54).
Set `FLEETIQ_DEPLOY`, `FLEETIQ_SIMULATOR` and the private `DATABASE_URL`
as in the boot drill. Use only the approved synthetic fixture.

Build and stage the compatible server, examples and release workers
together. Use Bash. Keep the stage private and remove it after the checks.

```bash
set -euo pipefail
umask 077
cargo build --locked --release --target wasm32-unknown-unknown -p fleetiq-canrover \
  --features application-records,battery-catalogue --target-dir target/telemetry-guest
cargo build --locked --release -p fleetiq-protocol-wasm --bins --example componentize
cargo build --locked -p fleetiq-server --bins --example boot_subscriber --example application_consumer
build=${CARGO_TARGET_DIR:-target}
stage=$(mktemp -d /var/tmp/fms-stage-XXXXXXXX)
mkdir "$stage/examples"
cp "$build"/release/fleetiq-protocol-{live,admission,decode} "$build/debug/fleetiq-server" "$stage/"
cp "$build"/debug/examples/{boot_subscriber,application_consumer} "$build/release/examples/componentize" "$stage/examples/"
python3 -B harness/mqtt/canrover.py
python3 -IB -m unittest discover -s harness/mqtt -v
python3 -IBu harness/mqtt/qualify.py "$stage"
```

[The runner](qualify.py) requires its own clean checkout as the working
directory. Before the lab and again after cleanup it checks HEAD, the
whole checkout for reviewable changes, runtime inputs against the reviewed
commit, the profile tree and hashes of every staged executable and the
guest module. The manifest distinguishes the runner commit from the
runtime and peer pins. Hashes identify supplied builds. They cannot
attest how the binaries were built. Require ten passing JSON cases,
confirmed cleanup, the final completion line and exit zero. The live
exercise has a 180-second ceiling per case. Setup and cleanup have their
own command deadlines. The sender reports incomplete transport with exit
3 and cancellation with exit 130. Both mark the case incomplete. Unexpected
quarantine, malformed results, mismatched exits and incorrect receipt
counts fail the case. Either status invalidates the run.
Continue independent cases only after cleanup. Stop on uncertain setup,
cleanup or interruption. Follow the [cleanup procedure](#run-the-trial)
for this run's project, database, matching disposable role and private
directories. Never share credentials, payloads, journals or captures.

Each case starts with additive migrations, an admitted combined guest,
a fresh private broker without published ports, exact grants and an
opt-in MQTT 5 subscriber. Only then start the test sender. Run both
publisher versions. The four [simulator timelines](https://github.com/stanimirivanov/fleetiq-simulator/blob/54ba891688e06854f1173b5b67725a9a2dd21897/docs/canrover-qualification.md)
use end-to-end mutual TLS through a loopback TCP relay. The boot case uses
the [separate fault gate](#prove-the-first-canrover-receipt).

| Case | Required software evidence per publisher |
| --- | --- |
| `boot-faults` | Interrupt the blocked PostgreSQL insert after publisher PUBACK. Verify rollback and pending sender state. Restart the broker and subscriber. Require redelivery, a lost receipt, a wrong digest and release only on a match. Verify normal recovery, stored quarantine and a conflicting copy. Revoke the live route. Prove a new E1 reaches route lookup, require silence and denied restart, then drain the preserved boot. Recheck immutable history and quarantine after denial and drain. |
| `live-first`, `history-first` | Five originals and five simulator receipts each. T17102 retains the first QoS and history flag. Replay an extra QoS 0 copy with an independent publisher. Require silence until an E1 receipt and no extra observations. Compare all three decoded batches, including the null and sparse changes. |
| `offline-application` | Six receipts with the restricted consumer stopped. Rehearse fenced rollback with five pending inputs. Hold E1131 under a row lock. Require four completions including the clear. Release the activation last, verify one historical pair, no active alarm and one diagnostic. Restart with no further effects. |
| `journal-replay` | Three boots. Eight receipts for seven originals, one explicit drop at T16951, one T reset, two decoded batches. |

Check the sender checkpoint, metadata, shutdown edges and protected
CANRover diagnostics. Deny the other tenant on every HTTP read. For both
battery orders, compare the pinned T17102 source with the admitted output
and run the semantic worker and current projector. Match 51.12 V, good,
at offsets 0 and 5,000 ms on the original asset and its replacement.
Check [current and history](../../docs/operations/protocol-route-commissioning.md#inspect-canrover-observations)
against the same message, output indices 1 and 12, decode revision 1,
and binding revision 1. This covers protected HTTP, independent of the
older UI baseline.39. The GNSS witness carries its own age. The
[#768 restriction](../../docs/operations/protocol-route-commissioning.md#decoded-corrections)
on publishing a clock correspondence without usable quality remains.

The live revocation case waits for the database receipt timing after
broker redelivery and again after conflict. Each proves receipt PUBACK
and subscriber settlement. It then blocks the new E1 route lookup until
the subscriber is observed waiting on the retired route.

For rollback in the separate offline case, finish the test sender and
stop the subscriber. Fence both directions by stopping the dedicated
broker and verifying that same container exited. Confirm the five pending
inputs, retire only the CANRover assignment, require denied restart, then
drain the preserved work and read protected diagnostics. Keep the ledger,
journals, pending alerts and outbox until reconciliation.

Retain the independent [boot](#prove-the-first-canrover-receipt),
[controlled transport](#run-the-isolated-canrover-transport-drill),
[gateway](#run-the-real-simulator-interoperability-drill) and simulator
peer tests. Rerun the gateway and released TCP checks before handoff.

```bash
cargo build --locked -p fleetiq-mqtt-gateway --target wasm32-unknown-unknown --release --target-dir target/mqtt-guest
python3 -IBu harness/mqtt/interop.py "$stage"
FLEETIQ_COMPAT_WORKERS="$stage" cargo test --locked -p fleetiq-server --lib \
  released_guest_replies_over_tcp_at_the_declared_boundaries -- --ignored
```

Give [#772](https://github.com/stanimirivanov/fleetiq-platform/issues/772)
only the sanitized manifest, case records, cleanup and separate check
outcomes. Report missing, failed and unsupported cases explicitly.
Capacity, installed behavior, firmware and physical support remain unqualified.

## Measure the CANRover recovery budget

See the [measured limits, failures and rollback](recovery-budget.md).

Use the same clean checkout, staged binaries, synthetic TLS fixtures and
loopback database as the [software qualification](#qualify-the-canrover-v10-software-path).
Run both MQTT publisher versions in alternating pairs. Each command creates
fresh databases and broker projects for its two cases. Reserve an idle host.

```bash
python3 -IB -m unittest discover -s harness/mqtt -v
for trial in 1 2 3 4 5; do
  python3 -IBu harness/mqtt/budget.py "$stage" 3.1.1
  python3 -IBu harness/mqtt/budget.py "$stage" 5.0
done
```

The manifest identifies the reviewed runtime, profile tree, peer revisions,
runner and hashes of the staged builds. Use the existing qualified simulator
suite for the separate real sender checkpoint, reboot and drop evidence. The
budget runner uses an independent, bounded TLS test publisher with the same
profile to measure overload against known original records.

Both cases use a broker queue ceiling of two messages, a 524,288-byte ceiling
and one in-flight message. The normal case sends one boot, one terminal stored
recovery quarantine, six historical telemetry batches and one event with
0.15-second pacing after completed exchanges. The impaired case holds the
boot's application work insert under a PostgreSQL lock. It requires the
blocked writer, a publisher PUBACK, receipt silence and absence of committed
custody before releasing the lock. After the first two terminals, it stops the
subscriber and sends all six telemetry batches. On reconnect, require exactly
two broker deliveries and four absent originals. Send the event, verify its
committed custody, discard its valid application receipt without acknowledging
it and reopen the device connection while the subscriber stays live. Replay
the outstanding event on the fresh publisher connection before sending the
four telemetry originals. Require its matching receipt and one effect. The
test publisher enforces the modeled `lim.inflight=1` limit by requiring a
matching broker PUBACK before another publication. Match each receipt to
exact stable bytes, disposition and committed effects. Drain the restricted
application worker twice after fencing the broker and retiring the route.

The JSON records distinguish publisher PUBACKs, device receipt outcomes and
unconfirmed broker copies. The device ledger retains all originals until the
matching application receipt arrives. A late retry retains the original
send timestamp. The end-to-end `acknowledgement_s` includes reconnect and
broker queue delay and is subject to a conservative 120-second first-send
recovery target. Separately, each connection starts a receipt timer upon
publication of the record and ends it on receipt or disconnect. A reconnect
without republication does not start a timer. Report any connection interval
that reaches 120 seconds as a timeout, even if a later receipt settles the
record. This workload forces an early reconnect and does not wait for timer
expiry. Its independent publisher expects broker PUBACK before reading the
application receipt. This measurement excludes other legal receipt and
PUBACK orderings. No device record is deliberately overwritten by this independent probe. The separate
simulator journal case checks the modeled ring behavior and reboot separately.

The report includes application MQTT bytes after connection establishment,
including PUBLISH headers, receipt frames, PUBACKs and PING packets. It excludes
TLS, IP, TCP, CONNECT, SUBSCRIBE, DISCONNECT and reconnect handshakes. Compare
receipt exchange bytes separately with the draft monthly estimate. Record
throughput is measured over the workload including setup of its subscriber,
pacing and the recovery path. The subscriber timing samples are advisory.
The scheduler may supersede them when another delivery is ready. The report
retains each available sample and the missing count. The intentionally lost
event receipt contributes its observed MQTT bytes and may yield one more
advisory sample than the number of unique confirmed records. Wait for the final
receipt sample on each subscriber connection while the sender is idle. Require the device
ledger, durable effects and clean subscriber exit in every case.
Database size includes all database objects.
Outbox relation bytes include indexes and retained rows, including already
published rows. Broker and subscriber memory samples represent Linux process
RSS and high-water marks. Aggregate host consumption remains unmeasured.

Both cases must report `passed` and `cleanup: passed`. An incomplete case,
late receipt, mismatched digest, absent custody, extra effect or unexpected
broker queue behavior fails qualification. Follow the [cleanup
procedure](#run-the-trial) for any unconfirmed cleanup. Preserve the existing
independent server admission windows documented under [FMS software limits and recovery](#fms-software-limits-and-recovery). Record only sanitized JSON
metrics, exact versions and host context. Do not retain the disposable TLS
credentials, journal data, database or raw captures.
