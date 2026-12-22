# MQTT recovery under failure and backpressure

## TL;DR

Keep the [v1 publisher spool](../../contracts/mqtt/v1/README.md) until the
matching application receipt arrives. Broker PUBACK did not protect every
queued copy in the synthetic drill. Keep publishers disabled for unqualified
deployments. Tenant-local admission does not guarantee fair replay.

**Upgrade warning.** The added test edges change the workspace lockfile and
all replay fingerprints, including TCP with MQTT disabled. Stop writers,
drain with the old image, retain compatible recovery executors and follow
the [upgrade and rollback order](../operations/protocol-replay.md#mqtt-first-receipt-and-rollout).
Never rewrite a pinned fingerprint.

## Independent observations

- The [PostgreSQL drill](mqtt-postgres-recovery.md) parks a commit, loses
  its caller and recovers the first receipt. It exercises real count, byte
  and age limits and poison isolation. In a bounded two-tenant burst, B
  waited behind all 16 newer A events. A continuously replenished earlier
  tenant could starve B. No finite replay latency bound follows from this run.
- The [real broker workload](../../harness/mqtt/README.md#run-the-recovery-workload)
  records the offered traffic, accepted identities, losses, reconciliation,
  receipt latency, replay drain, sampled memory and disk usage. Its
  deliberately reduced broker ceilings force independent count and byte
  overflow. At the unchanged limits all four offline messages survived the
  same restart. Each reduced queue lost copies 3 and 4 to pressure and 6 to
  expiry. The test discarded receipt 5. All four recovered on attempt two.
  Six valid events produced six durable identities and six observations,
  with zero duplicates or residual loss. Delivered matches stayed within
  ten seconds. A separate control under concurrent load timed out waiting
  for 3 at 10,002.726 ms. Events 3 and 4 remained outstanding at failure.
  These measurements do not establish pilot capacity.
- The adapter schedules below observe requests entering rumqttc and the
  live callback order. The existing TLS loopback tests check actual packets.
  Neither test substitutes for a PostgreSQL commit or a broker restart.

## Replay the owner schedules

From the repository root run

```sh
cargo test --locked -p fleetiq-mqtt
FLEETIQ_HEGEL_SEED=731 cargo test --locked -p fleetiq-mqtt --lib
```

The [schedules](../../crates/mqtt/src/session/schedules.rs) use a paused
Tokio clock. The shared Hegel settings run 128 cases at seed 652 and 256
with the explicit seed. Both runs passed, as did the nine TLS loopback
tests. For a divergence preserve the printed packet, delay, cut and
[replay blob](strict-text-properties.md#run-explore-and-replay).

The oracle is the v1 causal order. The scripted host distinguishes durable
commit from returning its authorized confirmation. The only allowed
subscriber ACK follows that confirmation. The receipt callback starts only
after the matching outgoing ACK, and only its authorization can release
one publication on the bound topic. The final matching broker ACK ends
the exchange. The test uses distinguishable opaque callback values to
check ownership. The independent broker drill checks v1 bytes.

Hegel varies the interruption point, packet number and elapsed milliseconds.
Dropping the owner cancels the epoch. A network failure ready on the same
poll beats the callback. A new epoch reuses the packet number with another
event, rejects old control traffic and must complete its own exchange.
Fixed regressions exercise every simultaneous network cut at 4,999 ms
and expiry at 5,000 ms. The latter exposed a defect. Tokio could poll
a ready inner future first and enqueue an expired ACK or receipt, or
reset the failure counter at expiry. The adapter now checks the arrival
deadline again at those boundaries and before receipt authorization.

## Mutation evidence

Use an isolated source copy for each change. Run
`cargo test --locked -p fleetiq-mqtt --lib` before and after each edit to
[session.rs](../../crates/mqtt/src/session.rs). The clean suite passed 3/3.
Both mutants compiled and the Hegel property failed in both cases.

| Single change | Observed rejection |
| --- | --- |
| Move the packet ID and manual ACK enqueue before awaiting host acceptance | All three tests failed with `ACK before commit` |
| Move the network arm after the callback arm of the biased connection select | Two tests failed with `stale effect at Disconnect(Confirm)` |

The [database controls](mqtt-postgres-recovery.md) independently reject
substitution of retry time and loss of binding comparison. These targeted
mutants supplement the existing mutation gates and thresholds.
