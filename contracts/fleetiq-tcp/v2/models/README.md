# FleetIQ TCP bounded custody model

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

## Bounds and assumptions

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

## Results and regression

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
