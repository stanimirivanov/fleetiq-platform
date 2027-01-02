# FleetIQ TCP v2.0.0-rc.3

FleetIQ and CANRover agreed on this [wire specification](vendor/FleetIQ-TCP-v2.0.0-rc.3/SPECIFICATION.md)
and [interoperability corpus](vendor/FleetIQ-TCP-v2.0.0-rc.3/README.md) for wire major 2.
This release supersedes rc.2. The [joint tests](vendor/FleetIQ-TCP-v2.0.0-rc.3/JOINT-TESTS.md)
describe planned qualification. Importing the contract enables no listener.

See the [telemetry threat model](../../../docs/architecture/telemetry-security.md)
and [synthetic security review](security-acceptance.json) for the control tests
and unresolved risks.

## What to pin

Record the full platform merge commit for [#845](https://github.com/stanimirivanov/fleetiq-platform/issues/845)
and the manifest digest together in the consuming repository. Keep these pins
when vendoring a copy. A branch name can move.

| Reviewed input | SHA-256 |
|---|---|
| Original `FleetIQ-TCP-v2.0.0-rc.3.zip` | `030414f336afd36127a960f435d8b49975e903df651d6d644a51d103d4212a23` |
| Enclosed [SHA256SUMS](vendor/FleetIQ-TCP-v2.0.0-rc.3/SHA256SUMS) | `ba9852ad2c5635bc75555ac798a284919574c4ebf18bd884c6504a7f7146a6ad` |

The versioned directory under `vendor/` is the complete, unchanged extraction
of the reviewed ZIP. The manifest covers the generated offline HTML, so retain
it exactly as extracted. Markdown governs the wire contract. The verification
keys in the signed examples are public test fixtures only. Never trust them
for an installed device. Keep proposals and correspondence outside the release.

## Fetch and verify a standalone copy

Set `PLATFORM_COMMIT` to the reviewed 40-character commit ID. Run the following
in Bash with Git, tar, GNU Coreutils and Node.js 22 or later. Only the fetch
needs network access. The exported directory is sufficient for offline use.

```bash
set -euo pipefail
work=$(mktemp -d)
git init -q "$work/source"
git -C "$work/source" fetch --quiet --depth=1 \
  https://github.com/stanimirivanov/fleetiq-platform.git "${PLATFORM_COMMIT:?}"
test "$(git -C "$work/source" rev-parse FETCH_HEAD)" = "$PLATFORM_COMMIT"
mkdir "$work/rc3"
git -C "$work/source" archive \
  "$PLATFORM_COMMIT:contracts/fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3" |
  tar -x -C "$work/rc3"
cd "$work/rc3"
echo 'ba9852ad2c5635bc75555ac798a284919574c4ebf18bd884c6504a7f7146a6ad  SHA256SUMS' | sha256sum -c -
sha256sum -c SHA256SUMS
node verify.mjs
```

Expect 33 matching files, seven registries, 18 suites, 944 packet or stream
examples and 49 continuity scenarios. The verifier checks the expected
rejections too. For a negative check, copy the verified directory to a
temporary location and change one space in `vectors/base.json` to a tab.
Both checks must fail there and identify that file. Discard the modified copy.

The [platform regression test](../../../harness/xtask/tests/fleetiq_tcp_contract.rs)
checks the agreed manifest digest, file bytes and inventory independently.
Run `cargo test --manifest-path harness/Cargo.toml --locked --test fleetiq_tcp_contract`
from the platform root. Import a future agreement in its own versioned directory.

## Requirements companion 1.0.0

Use the [catalogue](requirements.json) with its [JSON Schema](requirements.schema.json)
(Draft 2020-12). The platform publishes this traceability data separately from
the wire release. The frozen Markdown controls meaning. Bring discrepancies
to joint review with the source, fixture and observed result.

- Start with SOFTWARE. Its six required profiles always apply. Dependencies
  precede consumers. Enforce each feature's contract when advertised or used.
  DUAL-TRANSPORT covers switching when both transports are supported. Keep
  production and migration obligations for the relevant release. A profile
  cannot waive a baseline rule or grant operational permission.
- Look up each source by permanent ID. Read the one-based line in
  SPECIFICATION.md without its newline. Clause ranges start at byte zero
  or the preceding end and stop before the listed UTF-8 byte end. Read
  fragments in the context of their paragraph, table header and section.
  For example, line 174 separates the suggested timer from the assembly rule.
- Every clause inherits the source role, profile and check. Both means a
  shared contract with each peer responsible for its side. Apply conditions
  in the original text, including optional presence and direction. Enforce
  binding constraints and definitions, advise on recommendations and allow
  permitted choices. Index context and illustrate examples without prescribing
  their settings.
- Checks associate planning issues and candidate suites from the
  [vector index](vendor/FleetIQ-TCP-v2.0.0-rc.3/vectors/index.json).
  The 13 named architecture rules link to their supporting sources. For
  example, FIQ-CAN-001 points to the payload field on line 290. A section
  mapping gives no independent execution evidence. All checks start
  unverified and all profiles unqualified.

The 109 directly populated numbered sections cover the 13 parent headings
through their children. The 1,003 architecture source entries retain their
IDs. Another 53 lines cover fenced layouts, calculations and examples.
Section names in legacy check IDs are historical labels. Preserve IDs
across edits, allocate fresh IDs for new obligations and retire superseded
IDs without reuse. Keep a mapping when moving to another wire edition.

Run the platform regression command above. It checks full source coverage,
clause boundaries, links, baseline closure and rejection fixtures. A separate
review pin binds the parsed schema and catalogue together. For a revision,
check the JSON against its schema, review the changed ranges and mappings,
and update the pin alongside the reviewed changes. Keep the vendor pin intact.

## Portable behavior

The [custody replay contract](behavior/README.md) defines virtual ordering,
fault decisions, durable and volatile state, and independent reader fixtures.

## Custody and continuity

The [bounded TLA+ models](models/README.md) check custody and release
and connect a skipped checkpoint counterexample to portable replay. They also
check ownership, queue holds, retry rotation and transport switching, with
separate safety and conditional progress runs.
