# Synthetic MQTT 5 broker trial

## TL;DR

Run the locked harness example against a disposable broker. Read the
[qualification record](../../docs/development/mqtt-client-qualification.md)
for the observed trace and limits.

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
