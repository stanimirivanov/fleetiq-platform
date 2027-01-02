# FleetIQ TCP evidence profile v1

## TL;DR

Check one frozen CANRover run against [TCP v2.0.0-rc.3](../../../fleetiq-tcp/v2/README.md).
The [hardware evidence contract](../../README.md) and
[ADR 0160](../../../../docs/adr/0160-qualify-hardware-with-scoped-evidence.md)
govern support decisions. This profile adds a distinct offline reader.
It leaves Teltonika and both MQTT evidence versions unchanged.

From the platform repository root, run the hand-authored synthetic example.

```bash
dir=contracts/hardware/fleetiq-tcp/v1
pin=6c9c125ca6007ed884ec5199f45df4dd5caac1a8cc7f6436fb72ae6c28efa722
cargo xtask tcp-report "$dir" "$pin" < "$dir/report.json"
```

Expect `synthetic passed`. This example covers the short-identity subcase of
R1 only. The receiver closes without committing even the earlier item.
The original pending copy remains on the device. No equipment was used.

## Prepare a run

1. Platform and deployment reviewers freeze [plan.json](plan.json) before
   the run. Supply its SHA-256 through an independent trusted channel.
   Never take a trusted pin from the report under evaluation.
2. Use an opaque target ID resolving privately to one model and hardware
   revision. Pin firmware, settings digest, server build, TCP, trust and
   the exact rc.3 manifest digest. Change the plan for any tuple change.
3. List 1–64 unique test and subcase pairs in execution order from
   [J1–J4 and R1–R12](../../../fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3/JOINT-TESTS.md).
   Freeze each expected outcome and pending copy set. Keep actual identifiers,
   settings, captures and credentials private. Record separate runs for
   different scopes, repeated attempts and different builds.
4. Deployment supplies the [report](report.json) on standard input. Match
   the plan's run, scope, ordered cases and expectations exactly. Times are
   unsigned Unix seconds. Freeze before the nonempty window. Start and finish
   inside it, including endpoints, in chronological order.

## Evidence classes

| Scope | Trust | Evidence and claim limit |
| --- | --- | --- |
| `synthetic` | `isolated-loopback` | Reviewed [fixture.json](fixture.json) only. No installation or hardware claim. |
| `plaintext-board` | `isolated-plaintext` | Authorized disposable LTE bench with synthetic buses. Functional evidence only. |
| `authenticated-board` | `device-mtls` | Independently observed board and server exchange with per-device mutual TLS. |
| `installed` | `device-mtls` | Exact installed build with an authorized physical peer. Keep simulated rehearsals synthetic. |
| `field` | `device-mtls` | Separately approved locomotive window and measurement references. No bench disruption. |

Synthetic plans pin the complete fixture, including observations, scope,
times and cleanup. The report repeats these facts and their exact byte
digest. Passing one synthetic case cannot establish physical behavior,
full FD preservation, installed recovery or general conformance.

## Independent retrieval for live evidence

Keep the bundle in approved private storage. Use a fixed, read-only snapshot
for verification. Do not copy originals into the repository. For the four
live scopes replace the synthetic source with this shape.

```json
{"original":{"custody":"archive-42","authorization":"permit-17","operator":"operator-3"}}
```

The permit covers this exact frozen plan. Obtain authorization between
freeze and start. After finish, an independent reviewer retrieves the
original and checks the target, actual peer, capture scope, expected and
observed outcomes, private case references and cleanup. Supply the original
evidence bundle as `original.bin` and bind it with the report's
`evidence_sha256`. Keep any case index inside that private bundle.

The reviewer issues `review.json` with the exact plan and report digests,
matching custody and authorization references, a distinct reviewer ID,
`authorized_at`, `retrieved_at`, `expires_at` and an active flag. The
retrieval must be between finish and the current time. Obtain the current
review pin from the independent authority on each verification. Withhold
it on withdrawal, expiry, lost access or unverifiable provenance. The
offline checker can verify supplied evidence and expiry. It cannot discover
a revoked external permit or establish a person's identity on its own.

```bash
cargo xtask tcp-report "$private_dir" "$plan_pin" "$review_pin" < "$private_dir/report.json"
```

## Validation and decisions

Use the [JSON Schema](schema.json) for the four closed document shapes.
The [offline checker](../../../../harness/xtask/src/verification/tcp.rs)
also enforces duplicate-key rejection, exact pins, unique case identities,
chronology and outcomes. Use regular files, a real directory, UTF-8 JSON
up to 32 KiB per document and original bundles up to 8 MiB. All digests
are lowercase SHA-256 of exact file bytes including any final newline.
Pending IDs are unordered, distinct and limited to 64 per set.

| Case result | Required observation |
| --- | --- |
| `passed` | Expected terminal outcome and pending set both match. |
| `failed` | Observed outcome or pending set differs. |
| `incomplete` | Evidence is insufficient. Use `unavailable` and an empty pending list. |
| `not-run` | Case never started. Use `unavailable` and an empty pending list. |

An empty unavailable list makes no custody assertion. Keep case reasons
and original details under the evidence reference. Include cleanup in the
decision. Any failure wins, all passed yields passed, all not-run yields
not-run, and every other combination yields incomplete. Preserve missing
or unreviewable runs in the matrix without a verified live verdict.

A zero exit prints the validated scope and result, including negative
results. Treat a nonzero exit as invalid evidence. Never infer support from
the exit code alone. Deployment [D01](https://github.com/stanimirivanov/fleetiq-deploy/issues/254)
pins this reader before producing bundles. On rollback retain artifacts
and the matching reader. No listener, device activity or release is enabled.
