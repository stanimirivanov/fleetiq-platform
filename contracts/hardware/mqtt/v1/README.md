# MQTT hardware evidence contract v1

## TL;DR

For [deployment #212](https://github.com/stanimirivanov/fleetiq-deploy/issues/212),
freeze one plan per tracker or gateway before capture. Run `characterization-1`
against the isolated broker with a controlled receipt probe. This needs no
FleetIQ ingestion service. A broker PUBACK proves only the publisher hop.
A valid report can record failure. No result from this checker grants support.

Platform owns the contract and frozen expectations. Deployment owns authorization,
execution, custody and the physical verdict. Pin the reviewed platform commit
before the run. [TCP v1](../../README.md) keeps its existing meanings and consumers.
Introduce incompatible changes under a new MQTT version and keep v1 available
until consumers migrate. Roll consumers back before withdrawing a version.

## Reproduce the handoff

From the platform checkout, run the four alternative **synthetic** outcomes for
one [example plan](plan.json) and a hand-authored [fixture](evidence.bin).

```bash
dir=contracts/hardware/mqtt/v1
pin=cc801f134ca342011f1a8cc149d3c0694b3e48aa099a734ab7e7390fcedb2d84
for outcome in passed failed incomplete not-run; do
    cargo xtask mqtt-report "$dir" "$pin" < "$dir/$outcome.json" || exit 1
done
```

[Passed](passed.json), [failed](failed.json), [incomplete](incomplete.json)
and [not run](not-run.json) are mutually exclusive examples. Exit zero means
the **report is consistent**. Read the class and verdict separately. Any check
error blocks use. Diagnostics never echo input values. The T1 harness tests
exercise this CLI in the architecture job. Run them locally with
`cargo test --manifest-path harness/Cargo.toml --locked --test mqtt_report`.

## Freeze before observation

Use the example's exact object shapes. JSON is UTF-8, at most 32 KiB **each**
for plan, report and authorization. Disallow missing, duplicate and extra
fields, unknown versions, arrays and null. Digests are 64 lowercase hex
characters, SHA-256 over exact bytes, including any final newline. Times are
nonnegative integer UTC Unix seconds. IDs start with an ASCII letter or digit
and use 1–64 ASCII letters, digits, dots, underscores or hyphens.

1. Assign an opaque, unique `run_id` per attempt. Record `tracker` or `gateway`,
   exact model, hardware revision, firmware build and versioned payload codec
   as IDs. Pin immutable settings via `settings_sha256`. Keep the reviewed
   settings, software and broker revisions, exact credential and ACL rules,
   frame and batching expectations, event-key definition, fault timing,
   retry deadline and limits in that private profile. Use the profile digest
   across plan, capture index and reviewer records. Do not include credentials.
2. Select the intended MQTT version (`3.1.1` or `5.0`), TLS version (`1.2`
   or `1.3`) and numeric QoS 1. Treat unsupported behavior or observed
   mismatches as results against this target. Record actual negotiated values
   and limitations in the private case record. Never change the target after
   observing a mismatch.
3. Choose `scenario_revision` below, provenance and scope. Require
   `frozen_at < window_start < window_end`, with a maximum 24-hour window.
   Have the reviewer freeze the plan bytes, profile, expected results and
   platform commit in the independent approval record before starting.
   Use the approved plan digest as the command argument and as
   `plan_sha256` in the report. A digest supplied only by the reporter
   cannot establish a prior decision. Archive every attempt including failures.

## Frozen case oracle

Each named case occurs exactly once as `"not-run"` or a one-key object
with key `passed`, `failed` or `incomplete` and the complete named observation
object in [the example](passed.json). Signals are `yes`, `no`, `unknown`
or `unsupported`. A negative requires observation over the full planned
interval. Use `unknown` when evidence is missing. For `deletion`, record
`retained`, `broker-puback`, `probe-receipt`, `fleet-receipt`, `other`,
`unknown` or `unsupported`. Record the actual deletion trigger from the
spool or independent trace. Silence alone cannot show deletion. Record
signals independently. A named deletion trigger contradicts an explicit
`no` or `unsupported` for that same event. Reject the report even if the
case is marked failed. A trace can identify the trigger while an independent
signal remains `unknown`. Keep that uncertainty in the case verdict.

Both revisions require these cases and cleanup.

| Case | Intervention and required observations |
| --- | --- |
| `connect` | Compare CONNECT level, TLS/CA and identity verification, credential policy including denial, allowed and forbidden topics, exact payload framing, batching, publish QoS and event identity to the frozen profile. All eight signals must be yes. |
| `disconnect` | Permit publisher PUBACK, withhold both controlled and FleetIQ receipts, disconnect the client and reconnect it. |
| `broker_restart` | Repeat with a fresh event and restart the isolated broker before reconnection. |
| `device_reboot` | Repeat with a fresh event and physically reboot the target before reconnection. |
| `receipt_probe` | In isolation after PUBACK, send a matching controlled receipt using the frozen device format. Observe deletion only on that probe. FleetIQ receipt remains absent. |
| `cleanup` | Record the outcome of restoring the isolated setup, revoking temporary access and securing the evidence. |

For **each** recovery case, independently require PUBACK, buffering,
retention without either receipt, retry after recovery, identical stable
event key and identical payload bytes. Compare against the original publish
in private custody. A late retry can still supply comparisons even when
the recovery deadline was missed. Use `unknown` for unavailable comparisons.
MQTT packet identifiers can be reused. Probe traffic
must never be reported as a FleetIQ receipt.

`characterization-1` requires `"installed": "not-run"`. In a later,
separately approved `installed-1` plan, also require this case with independent
observations of publisher PUBACK, the actual correlated FleetIQ acceptance
receipt, committed durable storage, downstream visibility in Inspect and
deletion only on the FleetIQ receipt.

```json
{"installed":{"passed":{"puback":"yes","fleet_receipt":"yes","durable_storage":"yes","downstream_visibility":"yes","deletion":"fleet-receipt"}}}
```

A mismatch or unsupported required behavior fails the case. Otherwise any
unknown makes it incomplete. All matches pass. For the entire run, any
failure including cleanup wins, even with missing work. All required outcomes
must pass for a pass. If nothing started, all cases, cleanup and evidence
are `"not-run"`. Remaining combinations are incomplete. Use the explicit
`captured` object for started attempts, with start and end in the approved
window and a digest over the evidence file. Preserve partial records. If
files cannot be retrieved, retain the historical outcome and block current
use of that report.

## Authorization and custody

The identical `scope` string must appear in plan and report. Use exactly
one `source` variant in the plan.

| Scope | Source and required files |
| --- | --- |
| `synthetic-fixture` | `{"synthetic":{"fixture_sha256":"…"}}` pins the generated or authored bytes in `evidence.bin`. No physical claim or authorization argument. |
| `isolated-device` | `{"original":{"custody":"store-1"}}` identifies an approved private store. Retrieve the exact immutable original bundle as `evidence.bin`. |
| `sanitized-replay` | `{"derivative":{"custody":"store-1","fixture_sha256":"…","parent_sha256":"…","transformation_sha256":"…"}}` pins transformed `evidence.bin`, distinct private `parent.bin` and reviewed `transformation.txt` (up to 32 KiB). Replace sensitive values, reseal and review before release. This qualifies only the transformed bytes. |

For originals and derivatives require a private, independently approved
`authorization.json` in the following shape. Obtain its current digest from
the custodian separately. The example uses placeholders and artificial times.

```json
{
  "authorization_id": "approval-1",
  "plan_sha256": "<approved plan digest>",
  "scope": "isolated-device",
  "custody": "store-1",
  "issued_at": 150,
  "expires_at": 5000,
  "max_bytes": 1048576
}
```

The two IDs resolve privately to named operator, custodian, independent
reviewer, approved target and interfaces, access policy, retention deadline,
revocation status and retrieval procedure. Limit permission to the pinned
plan, scope and window. Issue at or after freeze and strictly before the
window. Expiry must follow the window and current review time. Do not accept
future observations. The owner must confirm permission remains active,
including rights to use the parent and release a derivative.

Use an access-controlled, immutable staging directory outside Git and CI,
with trusted parent directories and regular, non-symlink files. The checker
opens only fixed names. Each binary must be nonempty and at most 8 MiB,
further capped by the authorized positive `max_bytes`. Stop capture at the
approved limit. Preserve a bounded partial bundle and record unverified
observations as unknown. Do not decompress or execute untrusted evidence.
Run privately with the approved pins and trusted system clock. Use an
isolated host where only authorized operators can see process arguments.
Disable shell tracing before setting the variables. Build from the reviewed
checkout and run the binary directly because Cargo logs its arguments.
This Bash example uses the default Cargo target directory and opens the
report separately so a shell error cannot print its private path.

```bash
(
    set +x
    cargo build --locked --manifest-path harness/Cargo.toml --bin fleetiq-xtask || exit 1
    if ! { exec 3< "$private_dir/report.json"; } 2>/dev/null; then
        printf '%s\n' 'Cannot open private MQTT report' >&2
        exit 1
    fi
    harness/target/debug/fleetiq-xtask mqtt-report "$private_dir" "$plan_pin" "$authorization_pin" <&3
)
```

## Decision and handoff

An independent reviewer must retrieve originals, reconcile each case and
attempt by run ID and case name, reproduce deletion and retry behavior and
verify the actual target, scope, profile, capture chronology and limits.
The command checks consistency, time bounds and file digests. It cannot
authenticate an approver, prove a trace genuine, detect withdrawal or
establish hardware support. Never derive authority by hashing a submitter's
files. Missing, stale, withdrawn or inaccessible evidence blocks use.

Publish only reviewed sanitized tuple aliases, scenario revision,
per-case verdicts, bounded reason codes from the observations and limitations.
Keep originals, custody records, raw timestamps, device IDs, topics, keys,
locations, payloads, credentials and private paths out of Git, CI and logs.
Record the exact tuple and verdict privately for platform
[#722](https://github.com/stanimirivanov/fleetiq-platform/issues/722).
Incomplete evidence blocks selection. Deletion on PUBACK rules out direct
recoverable delivery. Assess a separately authorized durable gateway under
its own plan or record no-go for an explicit product decision. Keep bounded
TCP available. Neither a lab pass nor a synthetic result establishes field
support. Require matching authorized laboratory and field evidence, current
original access and independent review for any later support decision.
