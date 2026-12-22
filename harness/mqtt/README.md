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
