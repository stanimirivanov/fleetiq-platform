# FleetIQ TCP v2.0.0-rc.3

FleetIQ and CANRover agreed on this [wire specification](vendor/FleetIQ-TCP-v2.0.0-rc.3/SPECIFICATION.md)
and [interoperability corpus](vendor/FleetIQ-TCP-v2.0.0-rc.3/README.md) for wire major 2.
This release supersedes rc.2. The [joint tests](vendor/FleetIQ-TCP-v2.0.0-rc.3/JOINT-TESTS.md)
describe planned qualification. Importing the contract enables no listener.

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
