# Verify the CANRover v1.0 examples

## TL;DR

From the repository root at the reviewed platform commit, run the
[offline verifier](../../../../harness/mqtt/canrover.py) with Python 3.10+
and its standard library. Expect 11 tests, `OK` and exit code 0.

```sh
python3 -B harness/mqtt/canrover.py
```

The verifier checks each fixture in turn, hashing its exact bytes before
parsing that file. A hash mismatch stops verification, so the first fixture
(publications and receipts) may already have been parsed if the second fails.
Keep both files byte-for-byte, including whitespace. Expected SHA-256 values follow.

| File | SHA-256 |
|---|---|
| [Publications and receipts](canrover-receipt-v1-vectors.json) | `42e8eb66623b4d65c258371a09e95767adf875b35a938085dd14c299fa70bdcd` |
| [Stored recovery and receipt](canrover-stored-recovery-v1-vector.json) | `3d48bd351b078dc50728ce25bcd9a4ffa9cf65475d34301d36844a9e92d502a6` |

## Expected comparisons

The verifier has its own small deterministic CBOR encoder for these
synthetic examples. Expected bytes and hashes come from the reviewed
vectors and the normal recovery example below. The check needs no broker,
network, application, simulator or firmware.

- Match eight publication byte strings from typed display records. Derive
  the ring from the message type and compare the boot and sequence in the
  scope of `demo` and `CR1-000017`. Check the encoded map before copying
  stable pairs, then compare all eight digest inputs, full SHA-256 values
  and first 16 bytes. An extra literal map retains nested `tp` and `h`
  inside an unknown extension.
- T1, T2 and T3 have identical stable bytes. T4 changes the last byte
  of the first CAN frame from `ff` to `fe` at the same identity.
- Expect a 55-byte T1 acceptance, a 93-byte mixed E1 acceptance and T5
  quarantine, and a 58-byte stored quarantine. Eight distinct maximum-width
  counter pairs with quarantine outcomes occupy 356 bytes.
- Construct normal recovery from T1's 116 stable bytes, its identity and
  the recomputed digest. Omit `stored`. The 182-byte envelope hashes to
  `03788d4c1719f777011b3ce5ca961f591b82eb3a4aedf85421d5d685721ff122`.
- For stored recovery concatenate the 24-byte little-endian v1 header
  and the single body byte `80`. Check the header identity, digest,
  99-byte wrapper with `stored: true`, quarantine receipt, topics, QoS,
  retain flags and both payload hashes.

Three in-memory controls must fail their respective comparisons. Change
the CAN byte against T3, increment the wrapper sequence with the original
stored header, and substitute T4's digest into T1's receipt. These checks
run after file verification so a file hash failure cannot satisfy them.

## Simulator handoff

For [simulator #112](https://github.com/stanimirivanov/fleetiq-simulator/issues/112),
record the immutable platform commit supplied with the reviewed change and
both file hashes. Run the command above at that commit. Compare the independent
publisher's `device.boot` bytes directly with `E1-boot.publish_cbor_hex` on
both MQTT versions. The identity suffix is `["e",412,1129]` and the digest is
`5becc32e691fe8edfcb53cc772ad56d8`, the first entry's digest in the mixed
receipt. The mixed example also contains a diagnostic outcome. A boot-only
commit needs just the boot entry. Keep this check separate from runtime
and physical qualification.

## Isolated boot event

On Linux with the pinned Rust toolchain and Wasm target, run from the root

```sh
cargo test --locked -p fleetiq-canrover
cargo test --locked -p fleetiq-protocol-wasm --test process_output --test released_guest
cargo xtask verify --group wasm-release-workers
```

The [worker tests](../../../../crates/protocol-wasm/tests/process_output/canrover.rs)
build the component from source and admit it as `identity-v1`. The
[adapter](../../../../crates/canrover/src/lib.rs) builds a Wasm guest and a
separate native verifier. Only the guest runs inside Wasmtime. Its input
is one complete CBOR publication with empty state. A successful turn
consumes the entire frame, preserves empty state and produces no claim,
observations or replies. Replay produces the same empty result.
Identification fails even on a valid event.

Before invocation the trusted host must [authorize the route](../../../../docs/operations/protocol-route-commissioning.md#canrover-test-route),
check the exact non-retained QoS 1 `evt` delivery and device limit, and
select the admitted `canrover.fms` release `1` by its verified digest.
Use `identify = false`. Give `BootProfile::validate_live` the commissioned
organisation, DID, payload limit and independent artifact digest, original
topic, unchanged request and complete bounded response. Keep tenant and
device asset scope alongside the result. Reauthorize at commit and before
every live effect. No durable acceptance or receipt follows from this test.

- For events the default guest accepts only major 1 `evt` / `device.boot` from `dev` at
  severity zero. The 32-bit boot starts at one and the unsigned 32-bit
  sequence may start at zero. A detail map,
  when present, must contain reset cause, nonempty firmware text and an
  unsigned slot. Compatible minor extensions remain opaque. Ring E follows
  from the message kind. Conflicting ring, organisation or DID claims fail.
- Process at most 16,384 bytes and eight container levels including the root.
  The native gate also enforces the commissioned 512–16,384 byte limit.
  Require definite lengths, shortest encodings, strictly ordered nonempty
  ASCII text keys and UTF-8 without controls. Allow integers, finite floats,
  text, bytes, arrays, maps, booleans and null. Reject tags and other simple
  values. Worker fuel, memory, process and deadline limits remain unchanged.
- Compare all stable bytes before using the 16-byte digest. The eight
  golden preimages include telemetry and alarms only as byte checks.
  `StableBytes::from_publication` checks encoding and the types of `tp` and
  `h`. It grants no event semantics or authority. The [properties](../../../../crates/canrover/tests/stable_bytes.rs)
  exercise nested names, binary content, array order and numeric types.

### Lossless evidence and the WIT gap

Keep the original publication alongside stable bytes. A nested null,
an absent key, an original quality code, integer and floating representations
and time evidence remain distinct in these bytes. Only the original retains
outer `tp` and `h`. For E1 the acquisition evidence is `m = 850` milliseconds
since boot 412 with `tq.src = none`. Publication UTC supplies no acquisition
anchor. With GNSS or NTP require `t` and clock age. Check device UTC fields
against the [pinned schema](https://github.com/dannypm/CANRover/blob/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/docs/protocol/schemas/fms-v1.schema.json)
range of 2020 through the start of 2100. The host owns reception, processing
and later clock resolution.

The [released WIT](../../../../crates/protocol-wasm/wit/protocol-package.wit)
carries input bytes but cannot project every source distinction back as
observations. Its three qualities cannot express all FMS codes, its value
has no null or binary variant and one optional recorded timestamp cannot
express boot-relative time and clock quality. Review a separate lossless
evidence model before [catalogue decoding](https://github.com/stanimirivanov/fleetiq-platform/issues/764).
Do not synthesize signals or tunnel evidence through state or replies.
See [ADR 0171](../../../../docs/adr/0171-validate-canrover-boot-evidence.md).

## Application outage

Run the following on Linux with the pinned tools, migrated disposable
PostgreSQL and synthetic fixtures only.

```sh
cargo test --locked -p fleetiq-protocol-wasm --test process_output canrover
cargo nextest run --locked --profile ci -p fleetiq-server --lib mqtt_ingestion::canrover
```

The [worker test](../../../../crates/protocol-wasm/tests/process_output/canrover.rs)
builds and admits a separate `application-records` guest. Check intact
T5 diagnostics, E2 activation and its clear, a new event key, malformed
inputs and no guest effects.
Keep the original guest's boot-only rejection checks.

The [callback suite](../../../../crates/server/src/mqtt_ingestion/canrover/tests/application.rs)
controls worker outcomes and uses real database transactions. Expect six
eligible receipts while the application is offline and four durable inputs.
Compare the restarted consumer with E1, a recovered T record using the same
boot and sequence, a synthetic equipment-slot event and T5. Check the first
arrival, original times, independent drop and quarantine counts and missing
versus zero. Suppress progress after the business insert, reclaim an expired
lease and suspend the tenant. Expect no partial effects or stale completion.
A later journal retry still earns its receipt and creates no new work.

Also race a blocked claim and cross a database deadline inside an insert.
Check that only unlocked work completes, the expired effect rolls back and
the next owner can finish once. Malformed final drop reports must receive
quarantine on ordinary and normal recovery paths. Equipment events with
missing keys and normaliser-only events cannot reserve a device key.

The [device alarm suite](../../../../crates/server/src/mqtt_ingestion/canrover/tests/alarms.rs)
compares the pinned E2 receipt across ordinary and normal recovery
delivery. Leave the consumer stopped across active and cleared transitions.
Apply newer status, then replay both orders and inspect the projections
after each completion. Check the E boundary, stale reports, Will, expiry,
equipment rejection, a conflicting copy and overlapping IDs across devices
and reboots. Check identical coordinates in independent tenants. Reject
duplicate reported IDs, reserved keys, wrong result kinds and impossible
result coordinates in PostgreSQL. Rewriting the kind on a recovered
alarm must roll back custody and prevent a receipt. A normaliser-only
key cannot claim E on either path. Expect one result per original
transition and no reopening.

Use the [application drill](../../../../harness/mqtt/application.py) for the
joint check. Follow the [MQTT laboratory prerequisites](../../../../harness/mqtt/README.md)
with a disposable loopback PostgreSQL cluster that allows creating databases
and roles. Set `FLEETIQ_DEPLOY` to the checkout containing the pinned lab
fixture. Keep the two guest builds in separate target directories.

```sh
cargo build --locked -p fleetiq-canrover --target wasm32-unknown-unknown --release --target-dir target/application-guest --features application-records
cargo build --locked -p fleetiq-protocol-wasm -p fleetiq-server --bins
cargo build --locked -p fleetiq-protocol-wasm --example componentize
cargo build --locked -p fleetiq-server --example boot_subscriber --example application_consumer
python3 -IBu harness/mqtt/application.py "${CARGO_TARGET_DIR:-target}/debug"
```

For both MQTT 3.1.1 and 5.0 expect five accepted receipts with four pending
inputs and no running application. Check the original and duplicate boot,
two diagnostics and the unknown event. After broker and subscriber shutdown,
run a separate process twice under the temporary handoff role. Verify its
private table access is denied and the four results still match the source
list after the second start.

In a fresh lab per version, check E2 and a synthetic clear. Observe the
active list and its replacement while both records remain pending. Expect
four more receipts for backlog in both orders. Restart the restricted
consumer twice after broker shutdown. Check exactly two original
transitions and no current alarm. Check cleanup of the role, database and lab.

Follow the
[commissioning procedure](../../../../docs/operations/protocol-route-commissioning.md#application-catch-up)
before operating the synthetic profile. They provide no physical verdict.

## Sequence loss after restore

Use the [application outage](#application-outage) builds, pinned broker
fixture and disposable loopback database. Include PostgreSQL 18.6
`pg_dump` and `psql` on PATH. The drill creates a fresh database and
restores a synthetic dump in memory into a second empty database. It
also needs space for private copies of the subscriber and live worker
under `TMPDIR`. Keep the credentials, dump and worker state private.

```sh
python3 -IBu harness/mqtt/sequences.py "${CARGO_TARGET_DIR:-target}/debug"
```

For each MQTT version, check the exact E1129 receipt before backup and
the E1130 event and E1131 alarm receipts afterwards. Verify that only
E1129 survives restore. Expect no loss after the first eligible status
with oldest 1132, one inclusive E1130–1131 event after the next, and
the same single event after subscriber restart. A final drop report
exercises a temporary non-login reader with access to only the three
inspection views. The drill rolls back that role. Require both cleanup
messages and exit zero. The [subscriber tests](../../../../crates/server/src/mqtt_ingestion/canrover/tests/sequences.rs)
also cover interleaved diagnostics, terminal quarantine, late records,
unverifiable damage, growing and overlapping drops, early and delayed
resets, fragmentation, tenant isolation and transaction failure. Follow the
[commissioning guide](../../../../docs/operations/protocol-route-commissioning.md#sequence-reconciliation)
for operating limits.

## Synthetic battery catalogue

Run the [isolated boot commands](#isolated-boot-event) on Linux. They also
exercise the [native properties](../../../../crates/canrover/tests/battery.rs),
[real battery worker](../../../../crates/protocol-wasm/tests/process_output/canrover/battery.rs)
and unchanged released WIT. See [ADR 0180](../../../../docs/adr/0180-verify-canrover-battery-samples.md)
for the separate evidence model.

The [decoding guide](https://github.com/dannypm/CANRover/blob/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/docs/server/06-decoding.md)
and [protocol directory](https://github.com/dannypm/CANRover/tree/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/docs/protocol)
supply these synthetic files at the approved draft revision. Keep their
original JSON bytes. The local hex files encode the raw examples in
deterministic CBOR with binary CAN data.

| Input | SHA-256 of JSON |
|---|---|
| [example-battery v1](battery/example-battery-v1.catalogue.json) | `8d39fc0069945c35bcc883603297b5aea801f75db62ddd31864a3f19ee13caaf` |
| [Raw](battery/tlm-battery-raw.json) | `bb16333e3994c7ea12750e6db2b0682ebd06ce26e3edaa07cc22e18ec587978c` |
| [Dense](battery/tlm-battery-decoded.json) | `4871104f96b80187ba7485bf0c88ce5d0e76e219df0b5750297816212acd7647` |
| [Historical raw](battery/tlm-battery-raw-hist-unsynced.json) | `1d33ab306d648004c3f5fcbea43e0ed70afe98aa1fa89df2d39c24e2c0f713e3` |
| [Sparse](battery/tlm-battery-decoded-estimated.json) | `b55da997e0c69729e634a40456e019ea6f5f587d69aafc9a9dbc75d495e3db0c` |

Check the local encodings independently from the Rust decoder.

```sh
sha256sum contracts/mqtt/canrover/v1/battery/*.json
python3 -B - <<'PY'
import json
from harness.mqtt.canrover import PROFILE, cbor, typed_record
for name in ("tlm-battery-raw", "tlm-battery-raw-hist-unsynced"):
    base = PROFILE / "battery" / name
    raw = typed_record(json.loads(base.with_suffix(".json").read_bytes()))
    if cbor(raw) != bytes.fromhex(base.with_suffix(".hex").read_text()):
        raise SystemExit(f"{name} encoding differs")
    print(name, "OK")
PY
```

- The tests build `fleetiq-canrover` with `--features battery-catalogue`
  in its own target directory. Use an isolated test assignment of
  `canrover.fms` release `1` with the exact admitted digest, policy 1,
  `identity-v1`, empty state and identification off. Never overwrite an
  existing release. Verify authorization before invoking the worker.
  Give `BootProfile::validate_battery` the original device topic, QoS,
  retain flag, unchanged request and complete live response. Admit
  non-retained live QoS 1 or 0 without `h`, or history QoS 1 with `h=true`.
  No test transfer grants custody or a receipt.
- Expect 21 observations from 22 dense samples, including 81 %, 51.12 V,
  −42.5 A, 27 Cel and 12345.6 kW.h. The second current has raw 32767
  and remains a quality 3 null. Compare `layout(i)` by supplied column,
  including the quality exception at row 1, column 2. Reordering the
  header moves that exception with the catalogue index. Short frames
  leave unpopulated cells. Unknown IDs and extended aliases stay raw.
  Match [the pinned row algorithm](https://github.com/dannypm/CANRover/blob/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/tools/protocol_check.py#L258-L276)
  by starting a row when the numeric ID repeats. Include the extended
  flag in signal lookup. Require an oldest offset of zero or, for a
  position alone with a current fix, a UTC base equal to that fix time.
- Compare all eleven sparse samples with `layout(&[])` at 0, 2, 4 and 6 ms.
  Original `m0=18500` and `tq.src=none` survive. The estimated UTC in
  the decoded example belongs to later host clock resolution. Select
  sparse form for on-change samples. Keep raw position and clock evidence
  with the first publication and host-selected route and arrival.
- This build supports one raw part for slot `a1` on bus zero, or position
  alone. Reject other slots, decoded device inputs, reserved flag bits,
  out-of-bound identifiers, malformed clocks and position maps, and
  incomplete or altered worker proposals. Respect the commissioned byte
  limit and existing worker budgets. Limit frames, samples including
  nulls, and comparison cells including sparse entries to 1,200 each.
  Reject the entire result on overflow. Keep unsupported batches for
  review at the host. Stop using the test artifact to roll back.

## Equipment alarm timelines

Run the [independent timelines](../../../../crates/protocol-wasm/tests/process_output/canrover/battery/equipment.rs)
on Linux with the isolated battery build above. Run the state test on
the migrated synthetic PostgreSQL service.

```sh
cargo nextest run --locked --profile ci -p fleetiq-protocol-wasm --test process_output -E 'test(equipment::)'
cargo nextest run --locked --all-features -p fleetiq-server --profile ci -E 'test(committed_state_preserves_slots_and_expires_without_a_receipt)'
```

- Charge at 20% stays clear. Activate at 19.5%, hold at 21.5% and clear at
  22%. Verify both temperature bits separately and fault mode 4 at its own
  sparse offset. Keep the same alarm number on clear and start correction.
  Check history-only pairs, delayed clears, split backlogs across a reboot
  and monotonic order when an anchor arrives after an estimate.
- Supply the current authorized metadata and the independently known
  template to `Schedule::matching`. Without both pass no schedule. With a
  1 s period and a 10 s keep-alive, samples at 0 and 5 ms expire strictly
  after 3000 and 30005 ms. Short frames cannot refresh absent values.
  Pass `CanroverDeviceState::battery_status()` to `Equipment::current`.
  Verify stale contact and bus zero faults preserve open alarms as unknown.
- Compare complete stable bytes on repeated T identities. Keep the first
  copy's original flags and time basis. Group 17 new unknown identifiers
  as 8, 8 and 1. Keep the full raw frames, including identifier format.
- Follow [ADR 0181](../../../../docs/adr/0181-derive-canrover-equipment-alarms.md).
  Rebuild a private candidate from the assignment's original verified
  winners in commit order, with their selected clock and list evidence.
  Include verified T diagnostics through `Equipment::include_diagnostic`
  to settle sequence gaps. An E event can never fill one. Keep diagnostic
  counters and timestamps out of measurement and freshness decisions.
  Retain the sparse additions with the revision, then alarms in order and
  data events in order. The eventual host supplies normaliser event and
  publication clocks and commits the entire result under current authority.
  Persist a distinct event time per group for the same DID, key, slot and
  bus, including groups from the same batch. Reuse it on retry to preserve
  [FMS deduplication](https://github.com/dannypm/CANRover/blob/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/docs/server/07-fms-contract.md#72-storing-keys-and-duplicates).
  Discard an uncommitted candidate on failure. Never resume from an empty
  state after a failure or a reboot.
- This synthetic evaluation admits at most 4096 T winners, 65536 distinct
  unknown identifiers and 65536 rule observations. Verify [capacity and
  retry boundaries](../../../../crates/canrover/tests/battery/limits.rs)
  with the native battery tests. The 1200-sample budget includes sparse losses.
  Stop for review on exhausted bounds or missing acquisition time. The
  evaluator alone never grants custody. Stop invoking it to roll back.

## Telemetry custody

Use a disposable migrated PostgreSQL 18.6 database and the pinned Rust
toolchain on Linux. Follow [commissioning](../../../../docs/operations/protocol-route-commissioning.md#telemetry-custody).
Run from the repository root with synthetic inputs only.

```bash
cargo nextest run --locked --profile ci -p fleetiq-server --lib canrover::tests::telemetry
cargo build --locked --release -p fleetiq-protocol-wasm --bins --example componentize
cargo build --locked --release --target wasm32-unknown-unknown -p fleetiq-canrover \
  --features application-records,battery-catalogue --target-dir target/telemetry-guest
export FLEETIQ_COMPAT_WORKERS="${CARGO_TARGET_DIR:-$PWD/target}/release"
export FLEETIQ_BATTERY_COMPONENT="$PWD/target/battery.wasm"
"$FLEETIQ_COMPAT_WORKERS/examples/componentize" \
  target/telemetry-guest/wasm32-unknown-unknown/release/fleetiq_canrover.wasm \
  "$FLEETIQ_BATTERY_COMPONENT"
cargo test --locked -p fleetiq-server --lib admitted_worker_ -- --ignored
```

The subscriber tests interrupt the claim, raw append, first evidence,
revision and state, each message kind and COMMIT. Observe an empty ledger
on rollback. Cancel a blocked COMMIT and check its outcome before a fresh
retry. Force the history delivery to wait on the live writer. Verify both
first-copy orders, full comparison and per-copy authority.

The seven opt-in tests admit the component in the release child and use the
real isolated live worker and database. Check a fresh process owner after
a QoS 0 winner, the original alarm number on clear and one unknown-ID
event. Check T1 through T4, normal recovery, both pinned clocks, exact
decimals and an explicit source null. Also check a recovery-first wrapper,
a diagnostic closing a T gap, and a matched template producing one sparse
loss across restarts and a metadata change. For the [Inspect case](../../../../docs/operations/protocol-route-commissioning.md#inspect-canrover-observations)
run semantic processing and projection on the pinned raw batch. Check
51.12 V, good, in protected current state and history on the original asset
and again five seconds later on its replacement. Transport coverage ends
at the callback. The separate MQTT transport tests exercise receipt
publication before subscriber PUBACK.

## Normaliser delivery

Follow [commissioning](../../../../docs/operations/protocol-route-commissioning.md#normaliser-delivery)
and run the [disposable broker drill](../../../../harness/mqtt/README.md#verify-canrover-normaliser-delivery).
Verify non-retained QoS 1 CBOR on the exact `fms/v1/{org}/norm/{did}`
destinations. Scope by tenant and take org and DID from the commissioned
topic. Apply [FMS §7.2](https://github.com/dannypm/CANRover/blob/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/docs/server/07-fms-contract.md#72-storing-keys-and-duplicates)
on every delivery, including a resend with a different `tp` or MQTT packet
identifier.

| Suffix | Key within DID | Consumer action |
| --- | --- | --- |
| `tlm` | `b, sq` | Keep the highest `rev`, including after [correction](#decoded-corrections). |
| `alm` | `aid, st` | Replace a changed transition, including an earlier active start. |
| `evt` | `k, src, t` plus `d.bus` or `d.ring` | Apply each group once. |

Check sparse samples including explicit nulls, quality 5, original
offsets, position and acquisition quality. Follow the [pinned layouts](https://github.com/dannypm/CANRover/blob/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/docs/protocol/04-protocol-spec.md#433-tlm--telemetry-batch-qos-1)
on a 400-frame periodic 0x302 batch. Require all 1,200 values and exact
offsets in one bounded revision using `i` and `r`. The same oversized
batch marked on-change must stay sparse and cannot earn custody.
Keep raw frames, worker evidence and internal anchor identifiers private.
For `data.unknown_id`, compare numeric `d.ids`.
If any ID is extended, the additional parallel `d.extended` flags distinguish
the two widths even when the numeric IDs coincide. For `data.lost`, check
the ring and inclusive sequence ranges. Both events carry an estimate
from reception to the reserved event millisecond. If a loss snapshot was
received outside the valid window, use the persisted reservation instant
as its lower bound. For unknown IDs received before 2020 after a valid
event, expect both bounds at the new reserved time. Check all UTC values
in the inclusive range 1577836800000 to 4102444800000 ms. No physical
qualification follows from this drill.

## Decoded corrections

Follow the [private procedure](../../../../docs/operations/protocol-route-commissioning.md#decoded-corrections)
and run the [telemetry custody tests](#telemetry-custody), including the
admitted worker. Run the independent component check on Linux.

```bash
cargo test --locked -p fleetiq-protocol-wasm --test process_output historical_catalogue_decodes_the_same_frame
```

[Example-battery v2](battery/example-battery-v2.catalogue.json) is a
FleetIQ synthetic correction. Its JSON SHA-256 is
`e48724d12d2912028216088b07db27d8310a92f9e1d5667030cc09944e099793`.
Apply the [canonical catalogue rule](https://github.com/dannypm/CANRover/blob/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/docs/server/06-decoding.md)
to obtain hash16 `b5a1faa0f7f14870`. Verify that only the version and
the offset of index 3 change. Raw 67 yields 27 °C under v1 and 25 °C
under v2. A live call must reject the historical selector.

Verify the following [PostgreSQL cases](../../../../crates/server/src/mqtt_ingestion/canrover/tests/telemetry/publication/corrections.rs).

- Deliver the boot 412 anchor late. Both estimates of that boot acquire
  GNSS time. Boot 411 keeps its estimate with a tighter upper bound.
  Keep the original alarm and the QoS 0 winner without a device reply.
- Deliver catalogue revisions in order 2, 2, 1, 2, 1. Compare exact
  CBOR apart from publication time. Check the history flag independently.
  Keep one latest interpretation at revision 2 and both original messages.
- Interrupt cursor insertion and race two retries under the device lock.
  Require one correction and one publication after recovery. Deny a
  different tenant and a suspended owner.
- With the real worker, apply both corrections in opposite orders to a
  recovery wrapper and a history publication. Check revision 3 for each,
  including the improved clock, corrected temperature and original receipt.
