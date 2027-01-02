# FleetIQ TCP Protocol Specification v2.0.0-rc.3

**Wire major 2 · Application protocol for devices and FleetIQ**

[Read the offline HTML edition](SPECIFICATION.html) · [Normative Markdown](SPECIFICATION.md) · [Registry index](registries/index.json) · [Vector catalogue](vectors/index.json) · [Packet map](vectors/packet-map.json)

**Review first** · [49 continuity scenarios](vectors/continuity.json) · [Release notes and v1 withdrawal](RELEASE-NOTES.md) · [Joint qualification plan](JOINT-TESTS.md) · [Reset traces](vectors/reset.json) · [Mixed outcomes and recovery](vectors/delivery.json) · [Protocol switching](vectors/switching.json)

The starting example in §2.3 carries Classical CAN from CAN0 and CAN FD from CAN1. Both use numeric ID `0x301`. Decode the [base suite](vectors/base.json) cases `hello`, `welcome`, `two_buses` and `two_buses_receipt` in that order. Compare the octets, observed counts, timestamps and record digest. Then test a repeated send after a lost reply. The receiver must return the original outcome and apply the observation once.

This edition defines a dedicated FleetIQ TCP endpoint alongside MQTT and Teltonika integrations. It makes no claim that a particular server or firmware implements these features. CANRover is the reference for the native CANID format and selected behaviors. Its storage records are distinct from the wire encoding. Examples derived from CANRover observations and templates are offline fixtures. All inputs required by the verifier are included.

## Verify the package

Extract the ZIP and open a terminal in `FleetIQ-TCP-v2.0.0-rc.3`. With Node.js 22 or later, run the following command.

```sh
node verify.mjs
```

No dependencies, network, private keys or hardware are required. The verifier resolves paths relative to itself and exits with a nonzero status on failure. On a system with GNU Coreutils, `sha256sum -c SHA256SUMS` checks all 33 release files listed in the manifest. The manifest detects accidental changes. Its provenance must be established separately.

The verifier checks file integrity, registry sizes and assignments, operation masks, frame lengths, counts, CRCs, receipt identities and digests against the fixture corpus, test signatures, command/result pairs, configuration split and readback, catalogue pointers, scenario references and the published §2.3 exchange. The offline checks cover 944 packet or stream inputs, 286 receipt entries, 127 valid test signatures, one deliberately incorrect signature, 57 operation cases and 14 portable configuration round trips.

Checks on the outer envelope stop at the universal framing, wire major and packet type. A recognizable envelope can contain a deliberately invalid body or be illegal in its session. Matching a receipt digest to the corpus does not imply the device may release that record. For example, `wrong_digest` must be checked against the actual in-flight item. A valid signature cannot authorize an unknown key or wrong target. Exercise those state and policy expectations in the implementation under test. Passing the verifier alone cannot qualify firmware, storage durability, TLS or a live server.

## Machine-readable registries

| File | Contents |
|---|---|
| [Index](registries/index.json) | 13 packet types, six optional tags, 20 capability bits, version, namespaces, receipt outcomes and result statuses |
| [Wire](registries/wire.json) | Offsets, lengths, endian conventions, packet direction, CRC, record fields, raw samples, snapshots and receipts |
| [Events](registries/events.json) | Six event payloads, six alarm codes, severities, loss reasons and pressure masks |
| [Diagnostics](registries/diagnostics.json) | 51 I/O IDs with scalar types, units, scaling and meaning |
| [Operations](registries/operations.json) | Signed envelope, nine operations, two settings, conditional capability masks and responses |
| [Recovery](registries/recovery.json) | Reset controls, custody, retry proof and rotation, switching, backoff, gap baselines, onboarding and operator service |
| [Acquisition](registries/acquisition.json) | CANRover native and portable layouts, rules, capacities, inventory and sampler usage |

The specification controls interpretation. Codes are scoped to their containing registry. Hexadecimal identifiers use `0x` where indicated. Ordered enum arrays are zero-based. Field offsets begin at the named structure. A prefix or suffix has its own origin. All field widths are in octets unless the type names a bit width. Treat unsigned 64-bit values as exact integers. Decimal strings in fixtures prevent precision loss.

## Run the interoperability cases

1. Read [the catalogue](vectors/index.json) for the suite, its collections and starting assumptions. Unless linked by setup, prior state, or an explicit sequence, each case starts independently. Configure the authorized device, time, command counter and supported features specified by that case. Never reuse the test keys for production.
2. Use [the packet map](vectors/packet-map.json) to locate a byte string. Each row has a relative file, a JSON Pointer, a byte count and SHA-256 of the decoded octets. Remove ASCII whitespace, decode hex pairwise, and preserve leading zeros. These are TCP application bytes. Use the role of the selected field to distinguish incoming data from the expected reply.
3. Apply the suite-specific checks. Most suites use `cases[]` or a `packets` map. `hex` and `packet_hex` are packet or stream examples. `receipt_hex` is one legal reply when custody succeeds. `command_hex` and `result_hex` form a request and response. Configuration blobs, preflight `config_hex` and item-only `body_hex` probes are outside the packet map. A fixture with no packet fields can still require a state transition.
4. Evaluate `expected`, `expected_code`, the packet's decoded assertions and scenario steps together. A required close allows no partial effects. Discarding a snapshot preserves the previous valid snapshot and socket. An ignored receipt releases no mismatched record. A quarantine transfers custody only after durable storage. Verify command counter effects even if a reply is lost. For valid alternative groupings compare full identities, digests and outcomes, allowing the order permitted by §5.
5. For offline and compatibility cases, resolve `alias:name` using the suite's `files` map and the target's named case or packet. `new:name` is local to the compatibility suite. Uppercase descriptions of local conditions are test actions. Reuse state only where the scenario calls for it. Feed representative streams split at every byte boundary and concatenated. Check side effects, timeouts, retry bodies and recovered durable state.
6. Run every baseline case and the relevant optional suites for each advertised capability. Record the device build, server build, supported major, fixture names and observed differences. The [boundary suite](vectors/boundaries.json) covers cross-feature decisions including time changes, collisions and receipt scope. Its clock and failure scenarios require a controllable clock or simulated state.

| Suite | Coverage | Packet or stream fields |
|---|---|---:|
| [base](vectors/base.json) | Login, stream framing, raw CAN, packet limits and receipt matching | 26 |
| [snapshot](vectors/snapshot.json) | METADATA and STATUS validation, lifecycle and capture ordering | 60 |
| [event](vectors/event.json) | Clock anchors, loss intervals and encoding errors | 69 |
| [alarm](vectors/alarm.json) | Transitions, receipts, partial inventories and out-of-order pairing | 91 |
| [diagnostic](vectors/diagnostic.json) | Raw diagnostic I/O, encoding, continuity and counter deltas | 82 |
| [acquisition](vectors/acquisition.json) | Configuration references, exact retries, historical replay and cutover | 70 |
| [command](vectors/command.json) | Signed command transport, exact reads, replay protection and rejection | 62 |
| [operation](vectors/operation.json) | Operation arguments, results, side effects and recovery | 121 |
| [portable-can](vectors/portable-can.json) | Portable layouts, selector precedence, change masks, STAGE, APPLY and readback | 96 |
| [acquisition-limits](vectors/acquisition-limits.json) | Capability inventory, limits, occupancy and preflight | 57 |
| [backpressure](vectors/backpressure.json) | Pressure, lost records, context and partial receipts | 106 |
| [offline](vectors/offline.json) | Durable restart, outstanding sets, history, gaps and resumption | 0 |
| [compatibility](vectors/compatibility.json) | Major selection, extension handling, migration and reader upgrades | 11 |
| [boundaries](vectors/boundaries.json) | Cross-feature packet and state-machine cases | 8 |
| [reset](vectors/reset.json) | Queue reset handshakes, duplicate requests, stale replies and durable sequence boundaries | 32 |
| [delivery](vectors/delivery.json) | Packet isolation, permanent content errors, qualifying failures, urgent events, stuck retries and timers | 33 |
| [switching](vectors/switching.json) | Normal and forced transitions, power failure during discard, MQTT evidence, count semantics and shared gaps | 9 |
| [continuity](vectors/continuity.json) | 49 scenarios for switching, stuck retry rotation, receipt progress, upgrades, gap history and operator recovery | 11 |

The catalogue counts individual fields, including example replies and repeated packets. One coalesced field contains two complete packets. Two inputs deliberately lack a complete bounded packet. Among the remaining complete frames, eight have invalid CRCs, four violate generic item or count rules and six use unsupported majors or types. That leaves 925 recognized envelopes before type-specific checks.

For configuration sizing, `acquisition-limits` supplies exact 511-, 512- and 513-byte preflight objects against a 512-byte ceiling. The separate `portable-can` suite exercises valid signed transfers on both sides of the split and a full 1,005-byte object. A 513-byte configuration that is eligible on a larger profile uses one byte of APPLY tail.

## Comparing rc.3 with rc.2

The [release notes](RELEASE-NOTES.md) map each of the five clarifications to one new scenario. No packet or receipt has been added or changed. The seven [registries](registries/index.json) carry updated release identifiers. Every assignment and layout is unchanged. The [packet map](vectors/packet-map.json) retains all 944 rows in order. Only the release label changes in the first 17 vector suites. In [continuity.json](vectors/continuity.json), the first 44 scenarios keep their names, inputs and expected results. Two descriptions now explain the assumptions in `fair_rotation` and `route_fails_while_pending`. The last five scenarios add checks without additional wire bytes.

The [catalogue](vectors/index.json) records the source rc.2 ZIP hash, the digest of ordered packet references and byte hashes, and the digest of the 44 original continuity inputs and outcomes. `node verify.mjs` verifies both digests without the previous archive. File hashes differ because the release labels changed. To compare extracted packages of this same release, compare the SHA-256 of the unmodified `SHA256SUMS` file and check every listed file.

## Running the continuity suite

Use [continuity.json](vectors/continuity.json) with [recovery.json](registries/recovery.json). Each scenario has a unique `name`, a `kind`, an independent `input` and its `expected` output. Resolve `suite.packet` to `vectors/<suite>.json` → `packets[packet].hex`. A third part `receipt_hex` selects the companion receipt. A reference supplies bytes for the named step. A standalone outcome can differ with different receiver history. Clock values are elapsed seconds. Negative mark times describe time already spent waiting before the scenario starts.

| Kind | Cases | How to run |
|---|---:|---|
| `cutover` | 4 | Start with the two next positions. `old_work` represents unresolved T800 when true. Inject the E301 alarm allocation and other actions in order. Compare each state tuple with the field order in `conventions.cutover`. Availability describes whether the assigned route can carry the event. `drain_both` completes old work, including any old alarm. The destination is available after activation. |
| `forced_gate` | 4 | Restore an open T forced switch. Deliver the specified reply, if any. Test eligibility for a second operator request on that queue. |
| `rotation` | 4 | Start in the given eligible order once the first wait expires. Compare turn, absolute end of the shared wait and remaining count after each step. A probe checks that no retry is eligible. A match supplies the paired receipt. A retry in progress counts as pending. |
| `load` | 1 | Mark 60 records in each queue as eligible. Withhold all their replies for an hour. Allow ordinary work to receive replies. |
| `backoff` | 5 | Treat `failures` as the current reconnect counter. Deliver the named response at the specified time and check the remaining deadline, unmatched work and shared wait. |
| `upgrade` | 7 | Provide the specified queue condition at boot. Check the decision, selected request bytes and next sequence before any server reply. |
| `gaps` | 6 | Set up the indicated history for boot 42 or the original period. Deliver the ordered STATUS inputs, submitting the T200001 record after the first. Apply the late terminal position after the final snapshot. Earlier coverage and the late terminal are receiver state supplied by the test. |
| `service` | 13 | Start from the named refusal and held record. Use `service_flows[input.sequence]` after the operator decision. `persist` saves the decision, evidence and request. `send` uses that request. `restart` establishes a fresh authorized socket. A named response supplies bytes. `commit` persists confirmation. A hold permits unrelated traffic only. |
| `restart_proof` | 1 | In `lost_marks`, replay from the saved position. `proof_case` refers to the five trials in `delivery.scenarios` by name. Apply the proof receipt times in order and probe at both deadlines. |
| `outage` | 1 | Each run is independent. A step is an elapsed second and an action. `check` observes the pending switch. An accepted reconnection ends that outage. Compare boundary state after each step. |
| `identity_recovery` | 1 | `local_before_erase` lists known boots in internal storage, EVENT and TELEMETRY order. A planned erase saves their maximum externally. Compare safe continuation, hold and provisioning outcomes for each independent run. |
| `retirement` | 1 | Use the named service case as setup. Offer export before saving evidence. Test failed verification and a restart after erasure. `commit` makes the matching confirmation durable. Check permission to send after every step. |
| `lookup` | 1 | Supply independent sets of verified device observations and coverage flags to a simulated operator lookup. A partial maximum can coexist with incomplete history. The labels in these fixtures define no API or packet fields. |

The continuity verifier models the stated decisions and checks expected outputs. Use [the joint plan](JOINT-TESTS.md) to test storage ordering, network behavior, hardware and the actual implementations. The service cases simulate operator decisions solely in the test harness.

## Reading the major 2 suites

The `reset` suite runs after WELCOME. Each scenario starts from its own history. A `hold` step persists the declaration. `send` submits the named request and applies a durable decision, leaving the response pending. `ack` delivers the named response to the active socket. `lose` loses that reply and `restart` establishes a fresh authorized socket at the indicated boot. `ignore` delivers a superseded echo and `retired` delivers on a retired socket. Neither releases the hold. `no_commit` simulates unavailable storage. `stale` and `conflict` give request and expected negative response names. `data` uses the named packet and its normal receipt. Responses use the exact ten-byte echo.

In `delivery`, a trial represents a failed singleton followed by a separate proof attempt. A listed receipt is the reference reply for committed data. The scenario may suppress its delivery. In `switching`, local discard membership is ground truth supplied to the test harness. A receiver must not infer that membership from the reported interval alone.

The verifier checks every attached record/receipt pair, the twelve reset traces, timer arithmetic, the example switch counts and selected recovery invariants. It also checks the three signed size probes separately. It is a fixture checker. Reproduce the full behavior in [the joint tests](JOINT-TESTS.md), including crash ordering, transport switching and TLS.

## Scope of the release

The protocol release is `2.0.0-rc.3`. Offset 9 carries only `02`. Each JSON companion states the same release. Keep the corpus, verifier and specification together. Apply §14 to changes in accepted input, failure behavior, extensions and retained historical traffic. Neither a traffic budget nor a deployment schedule is part of this release.
