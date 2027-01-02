# FleetIQ TCP bounded custody and continuity models

## TL;DR

Run the offline verifier to check custody, ownership, reset holds, retry
rotation and switching. Progress requires eventual stability and service.
The verifier also checks that deliberately weakened cases fail as expected.

[Custody.tla](Custody.tla) checks safety for the record handoff in
[ADR 0187](../../../../docs/adr/0187-fleetiq-tcp-record-custody.md)
and [rc.3 §§5.2–5.5](../vendor/FleetIQ-TCP-v2.0.0-rc.3/SPECIFICATION.md).
The [portable traces](../behavior/README.md) start after packet preflight.

See the [command model](commands.md) for the optional, synthetic-only
activation and readback scenarios checked in the same run.

## Run the checks

Use Node.js 22.12 or later and Java (checked with OpenJDK 25.0.5.1).
Download the official [TLA+ tools 1.8.0 jar](https://github.com/tlaplus/tlaplus/releases/download/v1.8.0/tla2tools.jar)
outside the tracked tree. From the platform root run the following with
`TLA_JAR` set to its path.

```sh
node contracts/fleetiq-tcp/v2/models/verify.mjs "${TLA_JAR:?}"
cargo test --manifest-path harness/Cargo.toml --locked --test fleetiq_tcp_contract
```

The [offline runner](verify.mjs) checks the jar SHA-256
`31fe0a81bb10c68f42b1a3fbfb9b3134122e866bfe6191869291b4d41a55191c`
before execution. It uses breadth-first search, one worker, seed 42, fingerprint
index 0 and a 512 MiB heap. Missing tools, timeout, an unexpected failure,
missing witness states or a different counterexample fail the run.
The Rust regression runs in the existing harness without Java. Run TLC
separately for model changes.

## Custody bounds and assumptions

One authorized session at a time, one tenant, device, telemetry queue and
numbering period, two boots, two positions, five exact copy tokens and at
most two items per packet. One receipt item occupies the wire at a time.
The small profile has seven starting states.

| Scenario | Input | Required outcome |
|---|---|---|
| batch | Valid 800 and 801 | Either receipt order, contiguous release only |
| mixed | Valid 800 and identifiable invalid 801 | Accept 800, quarantine 801 |
| short | Second identity unreadable | No effects, including on 800 |
| duplicate | Different bytes repeating one identity in a packet | No effects |
| changed | Changed body after acceptance of 800 | Preserve acceptance, quarantine change |
| priorBoot | Another boot claims accepted position 800 | Preserve original, quarantine new claim |
| joint | Two boots first claim 800 together | Register dispute and quarantine both |

Each copy token stands for immutable bytes and their matching digest. Queue,
period and authorization are fixed. The receiver checks the whole packet
before writing. A joint dispute becomes durable at completion of valid
preflight, before independent dispositions. This is a modeling assumption
for the storage implementation to enforce. A crash before that boundary
retains no observation of the pair. An isolated retry can then be the first
known claim. If a collision was registered, isolation cannot erase it.

Each atomic write includes the original bytes and outcome with processing
effects or quarantine evidence. It can roll back, commit without visible
confirmation, or commit with proof. A retry rereads the exact prior outcome.
The device persists a matched release and checkpoint together. Disputed
positions require matching each copy. The device cursor grants no authority
for receiver-side gap inference.

Crash can intervene before or after every write, proof, send, match and
checkpoint. It drops volatile state and preserves the store and device
journal. Retry includes fresh authorization and one unresolved item.
A lost or mismatched reply has no release effect. Invalid packets close
without retry in this bound. There are no fairness or progress assumptions.
Concurrent owners, queue resets, timers, storage corruption, cryptographic
operations and liveness are outside this model.

## Custody results and regression

[Small.cfg](Small.cfg) exhausted 430 distinct states (975 generated,
depth 17, zero left) with TLC build 2026.12.31.144741. The state predicates
check packet atomicity, proof before release, one application per accepted
copy, stable outcomes and no skipped position. The step property also checks
monotone storage, receipt eligibility and the match before checkpoint.
These checks cover bounded aspects of SAFE-001–003, SAFE-008, SAFE-010,
SAFE-011 and SAFE-013. The result applies only to the stated abstraction.

[Broken.cfg](Broken.cfg) restricts the initial input to the valid batch and
allows 801 to advance the cursor past 800. TLC returned invariant failure
12 for NoSkippedCopy at depth 6. The [exported regression](counterexample.json)
retains the shortest five-action path. Preflight establishes the initial
state of the P35 partial fixture. Commit and send concern 801. Match and
checkpoint become one receive step. The resulting three steps are minimal
because receipt requires a send and send requires proof. Only the expected
cursor changes from 800 to 802. The Rust reader must accept the original
prefix and reject the mutation. Carry this case forward when integrating
the production deterministic runner.

## Ownership, reset and recovery

[Continuity.tla](Continuity.tla) composes four decisions for one registered
device under [rc.3 §§3.1, 3.4 and 5.9–5.11](../vendor/FleetIQ-TCP-v2.0.0-rc.3/SPECIFICATION.md).
The same transitions run in the safety and progress checks. The model
starts after authorization with a pending operator request to switch from
TCP to MQTT. It abstracts the custody model's exact-copy proof and matched
checkpoint into `Commit` and `Receive`. The two models run independently.
This check concerns the protocol, not the implementation of a listener.

| Decision | Finite abstraction | Required behavior |
|---|---|---|
| Ownership | Two authorized generations, one possible refused attempt and one replacement or restart | Refusal preserves the first owner. Handover retires the command attempt and temporary stage. Late work cannot commit, issue a receipt or advance release. |
| Period | One held EVENT declaration and an optional superseding declaration before allocation. Each boot token denotes one entire fixed request. | Only an exact current confirmation opens EVENT. The receiver can persist a boundary before the reply arrives. A late confirmation from another socket or boot cannot open the hold. TELEMETRY can still progress. |
| Scheduling | One item in flight, one EVENT and two TELEMETRY originals | Only the matched item leaves the journal. Ordinary 801 can complete before 800. Lost proof leaves the original retryable. |
| Transport | One indivisible cut for both queues, three old TCP originals and one new MQTT item | Only a fixed cut with both old queues drained permits activation. After activation a late TCP lookup returns prior evidence and an MQTT encoding of that identity conflicts. Neither changes custody. |

The two initial profiles exercise different histories. In `reset` the
EVENT item stands for work in the period finally selected. Supersession
is possible only before confirmation and before fixing the cut. In
`rotation` both periods are confirmed and EVENT and 800 are already marked
stuck and individually eligible. They alternate, skipping released items.
Failure or interruption consumes a turn and starts a shared wait. Each
`Tick` advances 1,800 elapsed seconds. Two ticks represent the full hour.
A restart preserves known remaining time or restarts an uncertain active
wait at two ticks. Ordinary 801 remains eligible during the wait.

### Safety and conditional progress

[Safety.cfg](Safety.cfg) assumes no fairness. Invariants check authorization,
period holds, proof before release and route identity. Step properties check
the worker generation, monotonic evidence, rotation, cooldown and exact
release. The runner requires reachable witnesses for partial progress,
stale confirmations, both replay outcomes and interrupted work.

[Progress.cfg](Progress.cfg) checks eventual release of all four originals
under two weak fairness assumptions. `Stabilize` eventually ends faults,
replacement and further reset loss. A continuously enabled `Drive` must
eventually run. This includes timely service of the clock, successful
boundary decisions, a fixed switch, retry, durable processing and delivery.
After stabilization there is finite work, no new arrivals, no repeated
failure and no cycle of useful steps that can starve another item.
[Unfair.cfg](Unfair.cfg) removes these assumptions and must fail the
progress property. No completion deadline follows from this result.

Both positive runs exhausted 13,200 distinct states (39,914 generated,
none left) using the pinned jar. [Stale.cfg](Stale.cfg) disables only the
commit generation comparison. TLC must report action property `Fencing`
violated with exit 13. The [saved regression](stale-generation.json)
checks the three actions and observed post-states. Generation one prepares
EVENT, generation two replaces it, then the old worker writes TCP evidence.
A compile error or another failed property cannot satisfy this regression.

The bound excludes negative reset reconciliation, surviving ambiguous
periods, loss of stuck marks, threshold counting, simultaneous data batches,
operator discard, recurring outages after stabilization and unlimited input.
Use the separate custody model for multi-item proof and checkpoint ordering.
