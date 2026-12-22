# PostgreSQL recovery for MQTT v1

## TL;DR

A lost commit response recovered one original acceptance and one replay
effect. Admission respected the [per-tenant limits](../../contracts/mqtt/v1/README.md#pilot-limits-and-recovery).
Replay was **not fair under replenishment**. In four runs, tenant B was
claimed last on turn 17 despite arriving before all 16 healthy tenant A
events. The [global claim order](../../crates/postgres/src/ingestion/replay/claim.rs)
can starve B if A remains continuously eligible.

## Reproduce the drill

Use an isolated PostgreSQL 18.6 instance with the test database creation
privileges in [the contributor guide](../../CONTRIBUTING.md). Set
`DATABASE_URL` privately. Run one copy of each test at a time per instance
because SQLx reuses database names across test binaries.

```sh
cargo test --locked -p fleetiq-postgres --test replay -- --nocapture
cargo test --locked -p fleetiq-postgres --test replay -- mqtt::recovery --nocapture
```

The final replay suite passed 48 tests. The two existing opt-in tests for
a separate two-build rollback drill were ignored.

The [recovery tests](../../crates/postgres/tests/replay/mqtt_recovery.rs)
use real transactions and migrations. The test-local deferred trigger
holds COMMIT on an advisory lock. PostgreSQL lock observations synchronize
the clients. The 20-second watchdog only detects hangs.

- Before commit, an independent reader saw zero facts, origins, sessions,
  work items or results. Cancelling the caller during COMMIT and releasing
  the lock left an uncertain outcome. A fresh delivery at 2,000 ms recovered
  the original 1,000 ms time, the known event ID and a single observation.
  [Companion tests](../../crates/postgres/tests/replay/mqtt.rs) force a
  rollback, discard a completed response across a pool restart and recover
  exact and conflicting concurrent deliveries. Only proven rollback allowed
  a new first timestamp.
- With 999 generic pending events, one MQTT event filled tenant A's 1,000th
  slot. A fresh event received backpressure. An exact retry and tenant B's
  independent submission still succeeded. An existing overdue pending event
  blocked new work until completion even with a backdated arrival.
- At most 54,000 bytes fit in 1,000 v1 frames. To isolate the shared byte
  limit, 16 generic sessions left 26 bytes free in 1 MiB. Two distinct
  26-byte frames raced. Only the first committed and its retry confirmed.
  With 25 bytes free even the first frame was refused. Neither rejection
  left a partial session.

## Poison and service order

On 22 December 2026 a single worker explicitly poisoned A's first event,
confirmed its exact retry, then accepted B's event. Before each of the next
16 global claims the driver admitted a new A event. It then stopped intake
and drained the remaining work. Each run reconciled the exact set of 17
healthy identities with 17 results and observations. All 18 accepted facts
remained durable, including one isolated poison record. No healthy event
was lost or duplicated.

| Run | B claim turn | B wait | Burst through last completion |
| --- | --- | --- | --- |
| First replay suite | 17 of 17 | 350.24 ms | 354.54 ms |
| Focused repeat | 17 of 17 | 276.85 ms | 280.65 ms |
| Focused repeat | 17 of 17 | 265.72 ms | 268.26 ms |
| Final replay suite | 17 of 17 | 333.32 ms | 340.69 ms |

Times start after B's acceptance and include subsequent A admissions.
This unpaced repository stress test supplies synthetic decoded effects.
It establishes no service deadline or end-to-end throughput. See the
[independent broker and adapter drills](mqtt-recovery.md) for wire behavior.

## Mutation controls

Run the clean replay suite first. In a disposable source copy with its own
`CARGO_TARGET_DIR`, apply each change separately to
[the acceptance adapter](../../crates/postgres/src/ingestion/replay/mqtt.rs)
and rerun the indicated filters. Restore the original between changes.
Both changed adapters compiled. The assertions below failed on PostgreSQL.

| Single change | Filters after `cargo test --locked -p fleetiq-postgres --test replay --` | Failure |
| --- | --- | --- |
| Replace `Ok(Some(confirmation))` with `Ok(Some(MqttAcceptance { received_at, ..confirmation }))` | `cancellation_during_commit lost_response_and_restart` | Both returned 2,000 instead of 1,000 ms |
| In `confirm` only, bind `"publisher-a"` instead of `&b.principal` | `binding_conflicts_and_revocation` | The changed principal recovered another binding's receipt |

Increasing the byte ceiling by one also failed `one_byte_over_budget`.
These probes leave the default mutation scope and thresholds intact.
