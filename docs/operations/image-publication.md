# Backend image production and publication

## TL;DR

The platform repository builds and qualifies one linux/amd64 OCI artifact.
PR CI never publishes. A current repository admin/maintainer manually requests
publication of the exact current merged main revision after PR CI passes.
Consumers select the emitted GHCR digest, not a discovery tag or source checkout.
No Kubernetes, environment promotion or automatic rollback is performed.

## Ownership and prerequisites

The root [Dockerfile](../../Dockerfile) is the sole production backend package.
It packages the backend and isolated admission worker from the same build.
Runtime qualification checks the worker under the same read-only/nonroot
restrictions and verifies that Linux resource-limit initialization precedes
empty-input rejection; existing qualification receipt names remain unchanged.
[ADR 0110](../adr/0110-publish-qualified-immutable-backend-artifacts.md) records
artifact identity, authority and limitations. D03 owns UX publication; D04/D05
own runtime packages and reviewed environment selection. Transitional deployment
Compose packaging remains a diagnostic until D12 removes competing release paths;
it must not introduce another backend publisher.

Use Node.js 24, Git, Docker with the Linux daemon, Compose 2.24.4 or newer and
Buildx with OCI directory export/attestation support. The actual qualified local
versions and pinned image tools are recorded with PR evidence. Docker Desktop's
Linux context is supported; Docker Engine on Linux is used by producer CI.
No local Kubernetes context or registry credential is needed for qualification.
The cold build has a 60-minute deadline; the image jobs allow 90 minutes for
building, scanning, runtime/registry checks and cleanup. This is an upper bound,
not a retry or additional workflow run.

The repository/package administrator must allow GitHub Actions package writes,
retain selected image digests, and restrict package deletion/retagging. GHCR packages
start private by default; confirm visibility and source-repository access before
consumption. Publication uses the job-scoped GITHUB_TOKEN, not the deployment
source-read PAT. Never paste credentials into commands, build arguments or issues.

## Verify development or qualify a release

From a clean reviewed checkout, or a dirty candidate explicitly labelled as such:

```bash
node --test scripts/images/tests/*.test.mjs
node scripts/images/qualify.mjs --development
# Full release checks, without publishing
node scripts/images/qualify.mjs
```

If Docker is not on PATH, set FLEETIQ_DOCKER to its executable path. The script
first reads the pinned manifest directly from the registry with Buildx and checks
its digest independently of daemon caches. It then forces acquisition and starts
the same read-only, capability-free, network-disabled sandbox used by runtime
export. The transport uses a versioned `-immutable` tag and reviewed digest
from `quay.io/containers/skopeo`. `transport-preflight` fails before a cold
build if either step fails and pulls its layers before build-cache and scanner storage are occupied. It then
creates a uniquely owned builder, ephemeral PostgreSQL/registry containers and
private network. Runtime archive spooling uses bounded container scratch space
and native binary output from Docker exec, avoiding slow Windows bind-mount
writes and the daemon archive API's process-tmpfs limitation; the tool
container has no network or daemon socket. Linux tools use the host UID/GID to
read owner-only archives and write owned evidence without adding capabilities or
making files public. Trivy scans the original OCI layout at the exact runtime
manifest digest before Docker loading, as supported by its
[OCI layout input](https://trivy.dev/docs/v0.76/guide/target/container_image/#oci-layout).
A small single-runtime OCI entrypoint handles Trivy's nested-index selector
limitation; it mounts the original blobs read-only and leaves the publication
layout unchanged. The scanner never reads a Docker-save archive. Docker read-back
remains only for
raw config-digest verification of the runtime fixture. The observed local image
ID is tracked separately for runtime and cleanup: classic and containerd image
stores
use different ID semantics. The reviewed OCI publication digest is unchanged.
HTTP binds only to an allocated loopback port; the existing port 5432, developer
database and Kubernetes cluster are not used. Every transient
container, including tools, receives an owner label. Cleanup verifies ownership;
there is no global prune, volume reset or shared-service repair.

Without an imported cache, a completed build exports an ignored `build-cache`
beside its layout so failed
scans or runtime checks do not force another cold compilation. It is never
uploaded as qualification evidence.

For a trusted local Buildx OCI cache exported under this checkout's ignored
`target` directory, optionally set `FLEETIQ_IMAGE_BUILD_CACHE` to that directory.
Links and paths outside `target` are rejected. CI/publication does not restore a
PR-supplied cache. An imported cache is read-only input and is not redundantly
exported. Cache hits never replace metadata, scan or runtime checks.

Qualification assigns a unique local-only image reference so BuildKit populates
statement subjects; this does not push a tag. It builds once, exports OCI
metadata/SBOM/provenance, verifies the
actual image, scans its OCI runtime, then tests empty/stale-schema refusal,
explicit migration, a no-DDL runtime credential, health/discovery, nonroot/read-only
execution, SIGTERM, exact inventory and real development Compose. Full release qualification also roundtrips
the complete index through an isolated registry without a second build.

Ignored `target/images/run-<uuid>/reports/qualification.json` remains incomplete
on failure. It becomes passed only after all checks and cleanup. Reports include
hashes and bounded metadata, not credentials or captured process logs. Secret
findings remain failing but their matched bytes/code are not uploaded. Raw image
layouts are ignored local outputs. The fresh vulnerability database uses bounded
Linux scratch storage (4 GiB ceiling; the measured database required about
1.5 GiB) and is removed with its owned scanner container; retained
reports contain its version and freshness metadata. These are not Git artifacts.
The complete [platform acceptance gate](../../CONTRIBUTING.md#verification) is also required; this artifact gate
does not replace Rust/PostgreSQL or cargo-deny checks.

## Minimal runtime and readiness

The digest-pinned Distroless base-nossl-debian13 runtime supplies glibc and
certificate data. A separately pinned cc-debian13 donor supplies only libgcc and
its complete package records, checksums and license/docs. The closed COPY list
keeps unused OpenSSL, zlib, zstd, C++ and OpenMP runtime libraries out of the final
image. The Rust server and all four executors use glibc/libgcc and rustls TLS.
See [ADR 0138](../adr/0138-minimize-native-runtime-libraries.md).

The runtime temporarily overlays Debian `libc6` `2.41-12+deb13u6` for
[DSA-6693-1](https://security-tracker.debian.org/tracker/DSA-6693-1). The
builder extracts the checksummed Debian Snapshot package and copies its files,
package record, and checksums over the Distroless package. Retire the overlay
and its policy test when a reviewed Distroless digest supplies a fixed version.

Fresh scans reject HIGH/CRITICAL findings, including unfixed vulnerabilities,
subject only to the image-specific decisions below.
Both donor/runtime updates require the complete platform and image gates.
The compiler, native-library donor and final runtime remain separate stages.

`fleetiq-server healthcheck` probes only `http://127.0.0.1:8080/health/ready`.
It requires exactly HTTP 204, refuses redirects and proxy configuration, and
bounds the entire HTTP request to two seconds. It reads no database or identity
configuration and prints only a bounded failure message. The image and local
Compose use this command; Kubernetes can use the same HTTP endpoint directly.
Inspect runtime inventories through `migration-inventory`; do not expect a
shell or diagnostic tools inside the production container.

### CVE-2026-146838 assessment (22 December 2026)

[Debian tracks CVE-2026-146838](https://security-tracker.debian.org/tracker/CVE-2026-146838)
as vulnerable in the pinned Trixie package, with no stable fix listed.
The issue concerns wide-character conversion under a locale whose maximum
character width is understated. CP1255 is used by `yi_US`. Debian lists no
locale using CP1258.

The amd64 image includes both gconv modules. An isolated check with the
image loader and libraries could open both encodings with `iconv_open`.
The process started in the C locale. No compiled `yi_US` locale or locale
archive was present, and selecting `yi_US` or `yi_US.CP1255` failed even
with `LANG=yi_US.CP1255`. The original image set no locale override. SR05 pins `LANG=C`. Neither the
server nor the four protocol executors directly import `setlocale`,
`newlocale`, `uselocale`, `wcrtomb`, `wcsrtombs` or `iconv_open`.
No affected conversion path was identified in the shipped configuration.
Reassess if native dependencies, locale data or runtime mounts change.

The 18 December CI scan rated this HIGH. On 19 December, a supplemental
all-severity scan of the rebuilt runtime with the same Trivy 0.76.0 pin
reported MEDIUM, still affected, with no fixed version. The installed
`libc6` version was unchanged. A passing HIGH/CRITICAL scan therefore
does not establish that the package was patched.

The 22 December PR scan again rated the issue HIGH. The
[upstream correction](https://sourceware.org/git/?p=glibc.git;a=commit;h=622b721b2376ca512bcc4e671c26f1de9555d9a8)
changes the character maps. Until **2027-01-21 00:00 UTC**, qualification
can record an OpenVEX `not_affected` decision for this execution path only.
It applies exclusively to the single unfixed HIGH Debian finding on amd64
`libc6` `2.41-12+deb13u6` in Debian 13.8. A published fix, another finding,
a secret, a scanner error or expiration prevents that exception.

Run `node scripts/images/qualify.mjs` on Linux with GNU tar. Trivy returns
42 for findings. The verifier checks the original OCI blobs and uncompressed
layer digests, exact environment, reviewed base and library fingerprints,
and a closed list of application paths. It screens all five binaries for
direct locale and conversion references. This static check cannot establish
safety for external locale mounts, environment overrides or injected code.
Those configurations are outside this decision. Reinspect the filesystem
and native dependencies before changing any fingerprint.

The redacted `scan.json` retains the finding. When used, `vex.json` names
the exact runtime manifest and package. Its SHA-256 is recorded in
`qualification.json` under `scan.vex`. Publication repeats the assessment,
including time and database checks, and compares the exact statement bytes.
Remove the exception when a fixed package is available and rerun qualification.

Removing converter files alone
leaves the affected package installed. Prefer a reviewed Trixie update through
the checksummed overlay or a fixed Distroless digest. Keep package evidence
intact and rerun full qualification. Debian's unstable fix would introduce a
different libc release and is outside the reviewed Trixie runtime.

## Rehearse verification offline

For [#696](https://github.com/stanimirivanov/fleetiq-platform/issues/696),
use Node 24, a local Linux Docker socket, the already cached transport digest
from [tools.json](../../scripts/images/tools.json), and cached harness crates.
From the repository root with the default Cargo target directory, run

```sh
cargo build --manifest-path harness/Cargo.toml --locked --offline --example rehearsal
node --test scripts/images/tests/*.test.mjs
env -i PATH=/usr/bin:/bin "$(command -v node)" scripts/images/tests/rehearsal.mjs
```

The [driver](../../scripts/images/tests/rehearsal.mjs) compares current
validators with a [Rust example](../../harness/xtask/examples/rehearsal/main.rs)
using the same synthetic GitHub responses, checkout, SQL and OCI files.
Each case has an expected decision. Successful cases must match on CI and
tree identity, image digests, inventory and detached report receipts.
Output is JSON lines. Timings include Docker and Rust startup on the candidate
side and exclude fixture creation and compilation. A failed tool, unexpected
decision or evidence mismatch fails the command. No credential, remote lookup,
login, copy, publication receipt or promotion is needed. The only Docker
operation is a disposable, unprivileged, network-disabled Skopeo container
with pulls forbidden and a read-only layout. It must return the original raw
index digest even when a nested blob has changed. Rust checks those blobs.

| Existing image tests | Rehearsed boundary and remaining work |
| --- | --- |
| authorization | Manual current main, both permissions, merged PR, latest CI, current and legacy checkout and tested tree. Live API identity, pagination and permissions remain protected. |
| artifact, publication | Skopeo reads the index. Rust checks metadata digests, runtime, SBOM, provenance, source, ordered receipts and one known SQL migration. The fixture has no runnable layers or signatures. General inventory ordering, alternate VCS spellings and arbitrary malformed inputs remain gaps. |
| policy, scan, privacy, process | Rust checks recorded package coverage, findings, image identity, scanner version and database age. Scanner errors and cleanup failures are incomplete receipts. Keep real Trivy execution, private diagnostics, timeouts, redaction and exit handling. |
| context, cache, runtime-transfer | Retain source filtering, exact tool pins, cache isolation, remote preflight, registry read-back and owned resource teardown. Build, Compose, PostgreSQL TLS success and refusal, cancellation and actual cleanup still require qualification. |

Keep all existing tests, mutation controls, required gates and publication
entrypoints authoritative. Under [#464](https://github.com/stanimirivanov/fleetiq-platform/issues/464),
close these gaps first, then compare both paths during a protected dry run.
A separately approved manual publication must preserve the immutable image
digest and v1 authorization, qualification, publication and migration formats,
including archive and receipt hashes, inventory count and SHA-384 checksums.
The [deployment release owner](https://github.com/stanimirivanov/fleetiq-deploy/issues/124)
then checks both evidence sets against the exact run and attempt, registry
bytes, ordinary and opt-in image, SQL and package selections, and rejection
of stale, unauthorized and tampered inputs before retirement. On divergence
stop, keep the current JavaScript path and selected digests, retain private
diagnostics and seek fresh approval. Never rewrite a tag. Neither #463 nor
historical grants depend on this rehearsal.

## Request an immutable publication

After this implementation merges and the relevant PR CI passes:

1. Use GitHub's **Publish backend image** workflow on branch **main**.
2. Enter the complete lowercase 40-character current main commit as source_revision.
3. Run the workflow using a current repository admin/maintainer account.
4. Inspect the prerequisite, qualification, scan and registry-readback results.
5. Retain the publication receipt and select its digest through the deployment
   repository's separately reviewed promotion process when D05 is available.

The manual dispatch is the human publication authorization. Both the original
actor and a rerun's triggering actor must currently be admin/maintain. Ordinary
write/read/triage access cannot authorize publication. Main must correspond to a
merged repository PR whose latest PR CI run succeeded. The publisher reads
that exact attempt's jobs with the existing Actions read permission. It requires
one successful **Rust application tests** job whose successful checkout step
binds the PR number, full head revision, main target and exact merge checkout.
For historical runs with the original `Check out source` step, the complete
machine-generated run name supplies this record. A partial rerun without the
job cannot qualify. Rerun all jobs to produce complete evidence. The tested
checkout's Git tree must exactly equal the final merged source tree; unavailable
objects or a base-branch change that changes source bytes refuse publication. Advancing main while a
build runs makes final authorization stale; request its new exact revision.

The workflow has no push/tag/PR publication trigger. It serializes publication
runs without cancelling another release and checks authority again before writes.
The upload job uses packages:write and read-only source/CI/PR access; no contents
write, environment deployment token, infrastructure permission or cluster access
is granted. No paid private environment-review feature is required. This does not
claim independent two-person approval; D13 owns multi-user release authority.

## Consumer contract and provenance

A successful publication emits:

- `ghcr.io/stanimirivanov/fleetiq-platform@sha256:<index digest>` and linux/amd64.
- Exact source revision, qualification fingerprint, workflow run/attempt and PR CI.
- Platform-manifest/config identities, SPDX and SLSA statement hashes.
- Migration inventory SHA-256, complete count and SHA-384 source checksums.
- Fresh scan metadata and hashes tied to the tested runtime artifact.

The unique `build-<source>-<run>-<attempt>` reference is discovery metadata. It is
never reused by the publisher, and no latest, main or movable release tag exists.
Only a digest is an execution contract; registry administrators could still alter
tags or delete artifacts. Reconcile selected digest retention with D05/D07 policy.

Run the exact image's `migration-inventory` without a database, or inspect
`/usr/share/fleetiq/migrations.json` inside it. Both are checked against source
and the binary. Production defaults to checked serving; release orchestration
must run explicit migration/bootstrap first with separate credentials as specified
in [runtime and migrations](runtime-and-migrations.md).

SBOM and max-mode SLSA v1 provenance remain attached to the OCI index through Skopeo's
all-platform/digest-preserving copy. They are unsigned BuildKit statements: their
hashes detect substitution, not a forged builder identity. Verify registry/source
publisher authority independently. D05 must bind its selected artifact and review
proof, not treat a plausible JSON record as an approval.

The runtime SBOM report covers installed Debian packages. The attached builder
SBOM also records declared workspace Cargo.lock dependencies through the explicit
Rust lockfile cataloguer, alongside the existing image/file/SBOM catalogues.
Qualification rejects missing Debian or Rust coverage. These declarations are
not a claim about the exact linked Rust feature subset; cargo-deny independently
checks the reviewed locked source graph. All statements remain in the OCI index.

PR diagnostic artifacts are retained for 14 days; publication reports for 90 days.
The registry-attached statements and embedded inventory persist with the image.
Copy required qualification/review evidence into deployment-owned durable records
before artifact expiry. No indefinite artifact availability or production
readiness is implied by this producer.

## Scanning and tool updates

[tools.json](../../scripts/images/tools.json) pins BuildKit 0.34.0, the BuildKit Syft
scanner 1.12.0, the official Skopeo distribution (verified 1.22.3), Trivy 0.76.0 and disposable PostgreSQL/registry images
by digest. The Dockerfile separately owns compiler/runtime/frontend digest pins.
GitHub Actions retain major references, as required by repository policy.

These are maintained upstream Apache-2.0/MIT or upstream container distributions;
Docker/BuildKit supplies building/SPDX/SLSA, Skopeo supplies OCI transport and
Trivy supplies vulnerability/secret analysis. They add no Rust/runtime dependency.
Review official release provenance, supported platform, digest and compatibility
before changing a pin; rerun policy mutations, the real image gate and full
platform acceptance. Remove tooling when its capability is replaced, not its checks.

An archive-helper digest must resolve in the upstream registry, even on a host
that already caches its layers. Inspect the official version tag with Docker
manifest inspection, select its `linux/amd64` descriptor, and record its digest,
upstream build revision and actual Skopeo version in the update review. Pin the
version tag together with that immutable manifest digest in `tools.json`. A
removed manifest requires a reviewed replacement; never fall back to a mutable
tag. Preflight uses `--pull always` so a warm daemon cache cannot hide a missing
upstream manifest. This adds no retry or skipped check.

Release requires the official Trivy schema-v2 database, at most 24 hours
old and before its next-update deadline. CVE-2026-146838 has a scoped
finding assessment only. It never excuses a stale database.
No ignore file, insecure public-registry TLS or absent-tool pass
is added. Only the disposable private registry uses HTTP within its owned network.
The source's cargo-deny exception policy remains unchanged and separately enforced.

Runtime updates require a reviewed Distroless digest replacement. Builder
repositories and upstream inputs still mean builds are not claimed to be byte
reproducible. The tested OCI digest identifies the actual selected bytes.
The upstream Trivy supply-chain incident is a reason to retain reviewed image
digests and avoid mutable Trivy action tags, not to disable scanning; see the
[upstream advisory](https://github.com/aquasecurity/trivy/security/advisories/GHSA-69fq-xp46-6x23).

## Development scanner policy and release boundary

PR CI uses `--development`. Its `fleetiq-image-development.v1` receipt
omits registry roundtrip and cannot supply a publication directory.
The publication workflow uses the default release command. It accepts
only `fleetiq-image-qualification.v1` with a successful registry roundtrip,
a current Trivy scan and a replay against the identical source and image.

Both paths run an offline secret-only scan first. It uses the pinned
Trivy executable with no network or vulnerability feed and no severity
filter. The original combined secret and vulnerability scan also runs.
Tool errors, secrets, malformed records, image mismatches and unresolved
HIGH or CRITICAL findings block verification. One clean result never
cancels another scanner's finding.

| Trivy result | Grype result | Development | Release |
|---|---|---|---|
| Fresh | Complete and fresh | Require both | Require both |
| Fresh | Updater network outage | Require Trivy | Require Trivy |
| Proven expired metadata, otherwise successful scan | Complete and fresh | Require Grype and retain all Trivy findings | Block |
| Missing report, invalid metadata or operational failure | Any | Block | Block |
| Any | Partial scan, invalid evidence or unresolved blocker | Block | Block |
| Expired | Unavailable | Block | Block |

Trivy alone requires updater exit 1 with a network error and no output
limit violation. Unknown errors, storage failures and unsuccessful
image pulls block verification. Trivy must always cover the runtime Debian
inventory and the builder must match the locked external Rust packages.

A verified expiry is the only supported Trivy outage. A failed download
without a usable report cannot prove that condition. Do not retry with a
different policy. Inspect `qualification.json` under `scan.decision` for the
primary scanner, database metadata digest and Grype evidence digest.
The scan tool field identifies the Trivy observation even during fallback.
Review `scanner.json`, `scan.json`, `grype.json` and both applicable VEX
documents. Replay before completion rejects changed evidence and expired
reviews. A diagnostic `comparison.json` remains incomplete if Trivy is stale.

### Grype coverage

The Linux amd64 image qualification path runs
[Grype 0.124.0](https://github.com/anchore/grype/releases/tag/v0.124.0)
before the combined Trivy scan. The Docker Hub digest in
[grype.mjs](../../scripts/images/grype.mjs) pins the reviewed release.
The isolated updater downloads the independent Anchore database. Allow
roughly 5 GiB additional scratch space for the update. Only the offline
scanner sees the selected read-only OCI view and it receives no registry
credentials. The updater has six minutes. Each offline scan has five.
The second scan sees only the root Cargo.lock. Both observations must
use the same database build and schema. Verify external package URLs
against the lockfile and builder SBOM, and Debian names, versions and
architectures against the runtime SBOM and Trivy. This measures inventory
coverage. It does not imply identical advisory coverage. Keep the
independent RustSec, cargo-deny and repository secret checks.

Inspect `reports/grype.json` for the two runtime digests, database build
time and schema, Debian inventory and findings. An unavailable observation
names the failing stage. Treat it as missing evidence, never as zero findings.
Invalid or future metadata, a database older than 24 hours, a mismatched
image or a suppressed result prevent a usable observation. Private scanner
output is discarded. The five reviewed matches require exact runtime
proof. A shared CVE-2026-146838 match also requires its separate Trivy
decision. All new or changed blocking matches require investigation.

### Interpreting scanner differences

Inspect `reports/comparison.json` alongside the two scanner reports.
This compares Debian binary package name, full version including epoch
and release, and architecture on the selected runtime. A package version
change appears as two one-sided identities. Findings use the package
identity plus exact advisory ID. Compare severity and whether a fix is
listed whenever either scanner reports HIGH or CRITICAL. A missing match
can reflect threshold filtering or a different advisory ID.

- `incomplete` means missing or rejected evidence, including missing
  Trivy freshness evidence. Any retained differences are diagnostic.
- `differences` identifies inventory or finding discrepancies.
- `observed` means the compared fields agree. Neither agreement nor
  more findings proves security equivalence.

The tests use synthetic Debian OpenSSL 3.0.9-1, two known findings and
an unaffected inventory control. Run `node scripts/images/tests/comparison.test.mjs`.
Repeat the comparison with both feeds fresh when the publisher recovers.
Review advisory aliases, vendor severity and fix availability separately.

### SR05 advisory applicability (1 January 2027)

Read `applicability.json` alongside `grype.json`. The latter retains every
finding. Only an assessed run writes `grype-vex.json`. Check its SHA-256
against the assessment and use only with the recorded manifest, config,
database and review window. These diagnostics alone cannot authorize release. Trivy
freshness, findings, secrets and publication replay remain mandatory.
The CVE-2026-146838 policy and its January 21 deadline stay independent.

| Debian amd64 package | Advisory | Reviewed reason |
|---|---|---|
| gcc-14-base and libgcc-s1 14.2.0-19 | [CVE-2026-95619](https://github.com/gcc-mirror/gcc/commit/59d235ffa5a69231eb42e5290d52dc8c90d28b7a) | The GCC metadata and unwinder lack libstdc++ aligned new. |
| Same two packages | [CVE-2026-102010](https://github.com/gcc-mirror/gcc/commit/aaa8351f4d2e636f9680a1f0a8ebc2f0a60611e6) | No GNU PBDS binary heap template in the reviewed build inputs. |
| libc6 2.41-12+deb13u6 | [CVE-2026-146837](https://security-tracker.debian.org/tracker/CVE-2026-146837) | libc exports catopen. No caller identified in the server, four workers or other runtime libraries. |

The five HIGH matches must each be unique and marked `wont-fix` by the
pinned scanner with current data. Verify the base, overlays, application
layer membership and exact executable bytes directly from OCI. A changed
program can contain new static code even without new dynamic imports.
The executable fingerprint hashes the five lowercase SHA-256 hex strings
in Dockerfile order joined by LF without a trailing newline.

**Synthetic TCP #861** (source `44295ea713d3`). The stack changes custody,
alarm history and record processing. Cargo manifests and lockfile match
`cfc10553`. The independent Grype scan reproduced the CI package inventory
and findings. In the clean pinned BuildKit build only the server and record
worker changed from the reviewed #813 image.
The isolated linux/amd64 rebuild matched all 274 runtime ELF libraries.
Only libc defined the catalog functions. No program imported them.
No catalog files, C++ runtime linkage or affected template inputs were
identified. Native builds still use ring and Wasmtime. The existing
expiry and deployment restrictions remain in force.

Missing proof, drift or expiry at **2027-01-31 00:00 UTC** leaves the
assessment `under_investigation`. Never refresh pins or dates mechanically.
Rebuild with the locked toolchain, inspect the package files and ELF
imports, check native and template dependencies in the locked build,
and repeat the independent scan and image tests before renewed review.
Prefer a corrected Debian package when available. Retire the corresponding
assessment on upgrade.

The image check rejects declared volumes and environment drift. Deployment
owners must separately verify that workloads preserve LANG=C and introduce
no NLSPATH, LC_* overrides, catalog mounts or injected native code. An
external override invalidates this assessment. Rebuild after every change.

### Transition and rollback

Review SR01 through SR09 together against main. Require the complete
platform acceptance suite, the hosted Compose job and all other applicable
checks on the merge candidate. Keep the separate security review and branch
protections. No administrator override or automatic release is part of this
transition. Revert the consolidated merge as one unit to restore the previous
Trivy-only policy. Rebuild and requalify from source. Never reuse a
development receipt for rollback.

After merge, update platform #906, then #910, then deploy #279 in order.
Each binary change needs a new applicability review before it can rely on
the five scoped decisions. Build each candidate with a fresh builder.
Reusing a mutable Cargo target across checkouts can reuse stale outputs
when source timestamps move backwards. Recheck exact program hashes, imports,
native dependencies and catalog assumptions before approving any new pins.
Keep synthetic development separate from signing and production activation.

## Database readiness

The hourly Trivy database health workflow runs on main with read-only
access. For the same check locally, use Node 24, authenticated GitHub CLI
and Docker on Linux amd64. Run `node scripts/images/check-health.mjs`.
It downloads official data with the reviewed scanner into an ephemeral
cache and checks the publisher and common, Debian and NVD collection
workflows. Inactive workflows, unsuccessful or missing recent runs,
invalid timestamps, stale data and tool errors all return nonzero.
A successful probe only signals when to attempt full image qualification.
Keep the original scan, image identity, freshness and secret checks on
every attempt. Do not copy probe data into release evidence.

### Recovery retries

Run `node scripts/images/retry-health.mjs` locally for a live dry run.
An unhealthy probe exits nonzero and blocks all requests. Manual dispatch
only probes. On the hourly main schedule, the isolated retry job gets
Actions write permission after the read-only job succeeds. It uses no
PR checkout, executes no downloaded log and has no merge permission.

The reviewed PR and issue-branch pairs are #906 (812), #910 (813) and
#917 (913). Extend the allowlist only by review. Only open same-repository
PRs targeting main qualify. Merge #906 and retarget #910 first.
The latest CI run must have exactly one failed Compose step with the
stale database diagnostic and predate the recovered database. Recheck
the head and run attempt immediately before requesting the job rerun.
A new attempt on the same database is ineligible. Investigate any
unconfirmed response on GitHub before retrying. Changing the schedule
or removing the retry job has no effect on scan or publication policy.

## Failure and recovery

A missing tool, incompatible source, invalid inventory, stale/failed scan or
cleanup failure prevents success. Inspect the named stage and redacted reports;
fix the cause and rerun the complete affected gate.

The job prints the failing stage. For a failed scanner command with a report
matching the runtime config, the log includes finding counts and up to five
HIGH/CRITICAL entries. Each shows severity, CVE, package, installed version
and reported fix. `fix=unavailable` means the scanner supplied no fixed version.
Unsupported fields are redacted. Secret findings contribute only a count.
Inspect `scan.json` in the qualification artifact for the full redacted report.
A nonzero exit alone does not establish a vulnerability.

Captured tool failures retain only `failure.operation`, numeric or null
`failure.exitCode`, `failure.bounded` and an allowlisted `failure.category` in
`qualification.json`. Categories distinguish storage exhaustion, unavailable
Docker, registry authentication, network/timeout, image lookup, invalid mounts,
missing entrypoints and permission refusal. Unknown diagnostics remain
`command-failed`; an unknown non-tool error retains only `operation-failed`.
Transport failures also record a fixed `failure.prerequisite`: remote manifest
lookup, manifest validation or sandbox startup. Cleanup failures are recorded
separately. Raw child output, argv and error stacks are never copied into these fields. The classifier uses a private bounded
4096-character stderr window; inherited live build output is not classified.

A Docker exit 125 does not identify its cause. Earlier receipts that omitted
Docker's diagnostic cannot establish a permission, image, storage or daemon
failure from that number alone. Check the safe category on a new affected run;
do not weaken sandbox permissions, alter pins or assume a successful image from
unit fixtures. Preflight adds no automatic retry and does not replace original
OCI scanning, archive/config read-back or actual runtime/Compose qualification.

Never change a threshold,
checksum, success flag or source identity to make a receipt pass.

A failed registry copy/readback can leave orphaned content. It receives no
successful publication receipt and must not be promoted. Diagnose access/network
state, then request a new reviewed run; do not overwrite a prior publication.
Only an explicitly authorized registry administrator handles retention/deletion.
Existing deployments, data and selected artifacts remain unchanged.
