# MQTT CANRover hardware evidence contract v2

## TL;DR

This version binds a prospective direct CANRover publisher campaign to the
[approved CANRover FMS v1.0 software profile](../../../mqtt/canrover/v1/README.md).
The upstream specification and vectors are pinned at
`cd8a61068cdb5c573c13933947fbb4cfdf6633b9`. Apply the profile's approved QoS 0
live-copy exception and its sender timeline. Platform #773 prepares the
handoff to [deployment characterization][characterization] and
[installed qualification][installed]. Both remain deferred. No physical
campaign or support decision follows from this contract.

## Check the synthetic examples

From the reviewed platform checkout, run the four alternative reports for
one frozen synthetic plan and one authored evidence fixture.

```bash
dir=contracts/hardware/mqtt/v2
pin=01498c85d712d5bc5014bdea8866eeb02d2a40477b64d2999c5b74a61efe7299
for outcome in passed failed incomplete not-run; do
    cargo xtask mqtt-report "$dir" "$pin" < "$dir/$outcome.json" || exit 1
done
```

Exit zero means the report is consistent. Read the evidence class and
verdict separately. The [passed](passed.json), [failed](failed.json),
[incomplete](incomplete.json) and [not run](not-run.json) files are synthetic
alternatives. They provide no measured hardware behavior. The failed example
records a sender that releases on PUBACK.

## Freeze the plan

Use the exact object shapes in [plan.json](plan.json) and the example reports.
The contract is `mqtt-hardware-v2` in both plan and report. V2 permits only the
`canrover-device` role. Record an opaque run ID, model, hardware revision and
firmware build. Pin the exact settings, admitted protocol package, route and
broker configuration using their respective SHA-256 digests. The private
settings and route records bind the protocol profile, authorized device,
org, route, package, catalogue, normaliser and their exact versions and
identity mapping. The broker record binds the revision, TLS trust, grants,
retention, persistence and session limits. Never include these private
records or real identifiers in Git or CI.

Select MQTT 3.1.1 or 5.0, TLS 1.2 or 1.3 and QoS 1 for queued transfers.
The additional QoS 0 telemetry copy follows the approved profile only. Use
`characterization-2` for isolated probe evaluation and `installed-2` for a
later, independently approved installed qualification. A reviewer freezes
the exact platform revision, plan bytes, expected results, fault sequence,
time limits and record/case correlation before observation. The approved
pin is an argument to the checker and appears as `plan_sha256` in the report.

The [v1 authorization and custody rules](../v1/README.md#authorization-and-custody)
apply unchanged to v2, including scope and source variants, external plan
and grant pins, fixed filenames, current authorization, and parent and
transformation verification for derivatives. JSON is bounded to 32 KiB per
file. Digests are lowercase SHA-256 over exact bytes, IDs are 1–64 ASCII
letters, digits, dots, underscores or hyphens starting with an alphanumeric.
Unknown, duplicate and extra fields, missing fields, arrays and null are
rejected. Times are nonnegative Unix seconds. Freeze precedes the capture
window, which lasts at most 24 hours. Capture and review within approved
bounds. Plan enough time for the scheduled recovery and drop observations.

## Case oracle

Every case has either `"not-run"` or a one-key object (`passed`, `failed`,
`incomplete`) containing all named observations from the examples. Each
signal is `yes`, `no`, `unknown` or `unsupported`. A `no` requires independent
observation over the full planned interval. An unavailable observation is
`unknown`. Record unsupported behavior as `unsupported` and retain the
corresponding failure. Use independent evidence for each observation.

Required characterization cases are listed below. Run each with fresh
correlated records. Compare original `(org, did, ring, b, sq)` and the full
stable CBOR bytes, preserving unknown extensions and nested `tp`/`h`.
Compare the first committed record independently of later copies. A controlled
probe emulates an application receipt. It cannot prove a FleetIQ commit.

| Case | Expected observations |
| --- | --- |
| `connect` | All yes. Verify commissioned MQTT/TLS, credential and topic-denial rules, framing, batching, QoS, event identity, clean device session, fresh QoS 1 `ack` SUBACK before any queued, recovery or live copy, and retention rules. |
| `disconnect`, `broker_restart`, `device_reboot` | PUBACK yes. Withhold both probe and FleetIQ receipts. Confirm flash buffering, retention, retry after the named interruption, same key and same stable bytes. Compare against original evidence. |
| `changing_fields` | All yes. Retry with changed outer `tp` and `h` while the key and stable bytes stay identical. When T has a backlog verify an extra QoS 0 `tlm/live` delivery outside the 128 queued-send window and retained durable original. Require a later QoS 1 retry of that record. Independently verify that QoS 0 produces no receipt, does not enter the pending set or become receipt-eligible, starts no timer, contributes no recovery progress and leaves the cursor unchanged. |
| `probe_acceptance`, `probe_quarantine` | Independent PUBACK, exactly the matching controlled receipt and release caused by that receipt. Neither FleetIQ receipt nor durable disposition nor downstream visibility is present. |
| `normal_recovery` | Five qualifying connections with progress followed by the normal envelope on the next connection. Verify exact stable raw bytes, matching digest and original identity, no `stored`, `tp` or `h`, and the profile size bound. Wrong receipts leave the record pending. The nested transfer observations follow `probe_acceptance`. |
| `stored_recovery` | Permanent local encoding failure produces `stored: true` and exact stored header/body bytes with matching outer identity and digest. Verify no outer `tp` or `h` and the stored size bound. An accepted receipt cannot release this record. The nested transfer follows `probe_quarantine`. |
| `stuck_queue` | PUBACK yes, neither terminal receipt present and the record retained. After 120 s missed recovery deadline verify status and alert, hourly recovery retry, traffic progress, anchored window, and the ten-distinct-record rolling 24-hour recovery budget across rings. |
| `skip`, `overflow` | PUBACK yes, no receipt before actual release by local skip or full-ring overwrite, respectively. Observe the actual cause and absence of the other cause. Count drops once, including failed-write gaps, and verify open drop ranges in status, ignored late receipts, accepted range-report closure and retry after quarantined range reports. A stuck record is not a drop until one of these local actions occurs. |
| `cleanup` | Explicit verdict for resetting isolated setup, revoking temporary grants and securing the evidence. |

For `installed-2` also require both installed transfer cases. For the
characterization scenario both must be `"not-run"`.

| Transfer observation | `probe_acceptance` | `probe_quarantine` | `installed_acceptance` | `installed_quarantine` |
| --- | --- | --- | --- | --- |
| `puback` | yes | yes | yes | yes |
| `probe_accepted` | yes | no | no | no |
| `probe_quarantined` | no | yes | no | no |
| `fleet_accepted` | no | no | yes | no |
| `fleet_quarantined` | no | no | no | yes |
| `durable_acceptance` | no | no | yes | no |
| `durable_quarantine` | no | no | no | yes |
| `downstream_visibility` | no | no | yes | no |
| `release` | `probe-accepted` | `probe-quarantined` | `fleet-accepted` | `fleet-quarantined` |

For installed acceptance prove the applicable atomic acceptance before the
live authorized receipt and verify later visibility independently. For
terminal quarantine prove durable retained evidence and alert before the
receipt. No decoded application visibility is expected for the quarantined
record. Count its custody separately from accepted data. Neither a server
commit nor a receipt alone establishes the device actually released storage.

Use `retained`, `broker-puback`, `probe-accepted`, `probe-quarantined`,
`fleet-accepted`, `fleet-quarantined`, `local-skip`, `overflow`, `other`,
`unknown` or `unsupported` for `release`. An identified trigger requires
an independently positive corresponding observation, even in a failed
report. For retry and stuck cases the receipt signals cover either terminal
outcome of the named receipt source. Use `other` for an observed release
whose cause falls outside the named independently evidenced events, and
`unknown` for unobserved release. Explicitly contradictory durable acceptance
and quarantine on the same tracked record are rejected. A correctly identified
premature release, mismatched signal or unsupported required behavior fails
the case. Otherwise an unknown required observation makes it incomplete.
All expectations matched passes the case.

Any case or cleanup failure wins the run verdict, even with missing work.
All required cases must pass for the run to pass. If nothing ran, evidence,
cleanup and every case are `"not-run"`. Otherwise use `captured` evidence
with start, end and digest, and derive the overall remaining combinations
as incomplete. Keep failed and partial attempts. No report can self-authorize
hardware qualification or support.

## Custodian and consumer handoff

V2 rejects the exact published v1 and v2 synthetic fixture digests as original
evidence, even with a grant. This check covers those bytes only. Authentication
and review of all other claimed original evidence remain external custody
responsibilities.

Keep captures and private authorization outside Git and CI. Follow the v1
[private command invocation](../v1/README.md#authorization-and-custody) with
the v2 directory and external pins. The checker verifies structure, consistency,
time bounds and retrievability. It cannot authenticate approval, verify a
trace is genuine, establish that a receipt followed a commit, or detect
withdrawn permission. Independently reconcile each case with its original
trace, queue state, approved profile, package, route, broker, target, settings
and chronology. Missing, stale, withdrawn or inaccessible original evidence
blocks use. Share only reviewed sanitized tuple aliases, scenario, case
verdicts, reason codes and limitations. Keep originals, raw timing, identifiers,
keys, topics, payloads, private paths and credentials private.

Consumers must opt into `mqtt-hardware-v2` by pinning a reviewed platform
commit and adopting the new case oracle. Keep v1 tracker and gateway reports,
TCP hardware evidence and the provisional `fiq/v1` gateway profile independent.
Do not translate old reports into v2 or relabel synthetic or derivative reports
as physical results. Roll back future consumers to the previous pinned
revision before retiring v2. Retain archived reports with their own version
and original approvals. A firmware that releases on PUBACK requires a
separate durable gateway decision or no-go. Keep bounded TCP available.
Matching authorized laboratory and field results plus independent review
are required for any later support decision.

[characterization]: https://github.com/stanimirivanov/fleetiq-deploy/issues/212
[installed]: https://github.com/stanimirivanov/fleetiq-deploy/issues/214
