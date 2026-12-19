# Reproducible verification and evidence

## TL;DR

- `cargo xtask verify --list` prints the authoritative check inventory; it runs
  no acceptance checks.
- `cargo xtask verify --group acceptance --base origin/main` coordinates the
  twenty-command Rust acceptance gate.
- Focused groups support fast feedback. Passing a focused group is not a
  complete acceptance result, and contract or Compose checks may also apply.
- Missing prerequisites produce **not run** and a nonzero group exit. A started
  command returning an unsuccessful status produces **failed**.
- Reports under ignored `target/verification/` contain metadata, never process
  output, credentials, connection strings, or environment dumps. Ordinary tool
  output remains on the console and needs the same care as a direct invocation.
- Configure tools and PostgreSQL yourself. The runner installs nothing, applies
  no migrations, and infers no database health from `DATABASE_URL`.

## Authority and scope

[CONTRIBUTING.md](../../CONTRIBUTING.md#verification) owns which checks are
required. The executable [catalogue](../../harness/xtask/src/verification/catalogue.rs)
owns command arguments, groups, outcomes, tool versions, prerequisites, and
acceptance membership. Contributor and PR-template acceptance command lists
are checked against that catalogue. The runner compares the complete checked-in
CI workflow with its rendered reviewed template, including inventory-owned group
commands and tool versions. Action major tags are workflow-owned dependency
metadata, validated and substituted into fixed template slots. Accidental
omissions, disabled checks, or conditional
changes cannot silently create a different local or CI gate.

The [harness registry](../../harness/README.md#registry) pairs each catalogue
ID with a guide and a remediation heading. The existing repository policy
check validates coverage, uniqueness, and guidance links.

The runner coordinates the inventoried tools, including Nextest for runtime
test scheduling; it adds no independent test implementation or business policy. Each check remains individually runnable for investigation.
Execution uses fixed program and argument vectors. Repository-owned xtask checks
launch the current compiled xtask with the equivalent task arguments, avoiding
recursive Cargo rebuilds of the current executable. Other checks
invoke their inventoried tools directly. Child tools do not inherit Cargo run's
launcher package metadata; that metadata otherwise changes cargo-machete's
argument interpretation. Toolchain, jobserver, and database configuration remain
available to the checks. Reports name this execution adapter and
record its actual argument vector alongside the canonical contributor command.
Trusted base references are
resolved to ancestor commit IDs before being passed to the history checks.
Rejected CLI input is not echoed, and arbitrary command or output-path options
are not supported.

This catalogue and its sensors remain reviewable repository policy. Incoming
code can change them; they cannot certify their own integrity. CODEOWNERS routes
review, while required independent approval and required status checks depend
on externally configured GitHub protections. Those settings remain unverified;
see [harness protection](harness-protection.md#ownership-merge-controls-and-maintenance).

## Archive provider prerequisite

One archive resource slot serializes fixture tests without changing the existing
PostgreSQL/Wasmtime limits or the global measurement reservations.
The canonical workspace test command includes the unconditionally executed archive
object fixture in crates/archive/tests/objects.rs. It requires GNU timeout and a
local Linux Docker engine; remote contexts are rejected. The reviewed RustFS 1.0.4
Linux AMD64 image is digest-pinned in crates/archive/tests/fixtures/s3-image.txt.
The test acquires it if absent, creates one labelled bridge/container and an
ephemeral IPv4-loopback S3 listener, and provisions only synthetic credentials/data.
This bridge is not an egress firewall. Console ports are not published.

Readiness uses an actual signed bucket operation. Tests exercise conditional
create, read-back verification, absence/corruption, interruption/retry and owned
cleanup. Positive labelled resource inventories must be empty after cleanup;
missing Docker, readiness failures or cleanup errors fail the suite. The verifier
records this as the object-store-fixture prerequisite; no skip or in-memory fallback
can qualify the provider. Fixture logs and credentials are not evidence artifacts.

## Edit stage

From the repository root, run `cargo xtask verify --stage edit --base origin/main`
after fetching current `main`. This selection runs repository policy, executable
registration, and formatting for both Rust workspaces. It uses the ordinary
catalogue and writes an `edit-*.json` receipt under `target/verification/`.
The stage requires `--base`. If the ref cannot resolve to a trusted ancestor,
executable registration is recorded as not run and the stage exits unsuccessfully.

Use this stage for local feedback. Hosted verification already runs repository
and executable policy in Architecture, alongside Rust formatting in the
independent Rust static job. CI keeps those parallel jobs and executes each
gate through its existing entrypoint.

### Enable the Codex post-edit hook

In a trusted local FleetIQ checkout, review the
[Codex hook example](../../harness/hooks/codex.example.json) and copy it
to the ignored project hook path:

```bash
mkdir -p .codex
test ! -e .codex/hooks.json && cp harness/hooks/codex.example.json .codex/hooks.json
```

If the project already defines hooks in that file or in its Codex configuration,
add the example's single `PostToolUse` entry to the existing configuration.
Open `/hooks` in the Codex CLI and review and trust the hook there.
See the [Codex hooks documentation](https://learn.chatgpt.com/docs/hooks#review-and-trust-hooks).

The hook runs the edit stage from the repository root after a native
`apply_patch` call. Edits made through shell commands need a manual edit-stage
run. Fetch trusted `main` before using the hook. If a check fails or cannot run,
Codex receives its diagnostics after the patch has been applied. The ordinary
`edit-*.json` receipt records the results.

Disable the hook through `/hooks`, or remove the entry from the local configuration.

## Commit stage

From the repository root, run `cargo xtask verify --stage commit --base origin/main`
against a freshly fetched trusted base before committing. This selection adds
architecture policy, migration immutability, secret scanning, and the harness
test suite to the [edit stage](#edit-stage). It writes a `commit-*.json` receipt
under `target/verification/`. The secret scanner needs the
[pinned Gitleaks installation](#prepare-prerequisites). The stage uses the
existing sensors' scopes, including staged files and incoming history where
applicable.

The commit stage is opt-in. CI continues to run Architecture with its real
scanner fixtures and runs the application and isolation suites in its existing
parallel jobs.

### Enable the local Git hooks

From the repository root, first check whether Git already has a hooks path.
Keep any existing hook setup and run the required verification groups manually
if needed.

```bash
git config --show-origin --get core.hooksPath
```

If there is no configured path and you do not rely on hooks in Git's default
hooks directory, opt in for this local repository:

```bash
git config --local core.hooksPath harness/hooks
```

The [pre-commit hook](../../harness/hooks/pre-commit) runs the same commit stage against
`origin/main`. Fetch trusted `main` before committing. Stage the intended changes
with `git add` or `git add -p`, then run `git commit`. Git's auto-staging and
path-limited commit modes use a separate index, which the stage rejects before
running the checks. The hook does not change the staging area. Verification
still reads the working tree and incoming history where the checks require them.

The local setting is shared by linked worktrees. If this opt-in added the
setting, undo it with `git config --local --unset core.hooksPath`.

## Pre-push supply-chain check

The same [local Git hooks setup](#enable-the-local-git-hooks) enables the
[pre-push hook](../../harness/hooks/pre-push). Git supplies each outgoing
destination ref and source commit ID. For branch updates the hook loads its
launcher from a private snapshot of the harness sources and Rust toolchain file
at the originating checkout's committed HEAD. It runs
`cargo xtask verify --group supply-chain` in a detached local checkout of each
distinct outgoing commit. The checkout uses committed file bytes for both
lockfiles and the dependency policy and rejects symlinks and submodules.
This also applies to documentation-only commits. Branch deletions and tag
updates do not need a supply-chain run.

The hook leaves the current branch, working tree, index and Git configuration
in place and retains each validated `supply-chain-*.json` receipt under the
originating checkout's ignored `target/verification/`. The receipt must name
the outgoing commit, describe the supply-chain checks, and agree with the
verifier's exit status. The hook retains valid failed or not-run results and
rejects the push if a check fails, cannot run, or produces missing or invalid
evidence. Follow
the tool diagnostics for an advisory ID, affected package and version, an
advisory-fetch failure, or a missing prerequisite. The hook uses the existing
[pinned tools and live advisory data](#prepare-prerequisites). CI runs the
same group independently. Review and opt in only from a trusted checkout
because the hook runs the verifier committed at each outgoing tip.

The runner gives each deny check a fresh temporary Cargo home. Cargo can keep
using cached registry metadata when the locked crates are already present,
which can hide a newly yanked release. The isolated check fetches the registry
index and RustSec data, uses the committed resolution with `--locked`, and fails
if registry metadata cannot be loaded. Budget for downloads on each run. Keep
the pinned tools on `PATH` and configure any required network settings through
the environment or repository Cargo configuration. The runner removes its
temporary audit home after each check.

## Select an explicit group

List all check metadata with `cargo xtask verify --list`. The output is JSON for
inspection; it is not a result report. Run a group from the repository root:

| Group | Command | Selected checks |
|:--|:--|:--|
| Architecture | `cargo xtask verify --group architecture --base origin/main` | Repository policy, architecture policy, migration immutability, current/index/incoming secret scan, real scanner fixtures, [executable registration](../../harness/README.md#executable-registration), and xtask sensor tests |
| Supply chain | `cargo xtask verify --group supply-chain` | cargo-deny and cargo-machete for both locked workspaces |
| SQL style | `cargo xtask verify --group sql-style` | [pgFormatter and inline SQL checks for tracked Rust](harness.md#sql-formatting) |
| Rust | `cargo xtask verify --group rust` | Rust and workspace SQL formatting, SQLx metadata, workspace Clippy, bounded workspace tests, separate doctests, rustdoc, and [application-only isolation](../../harness/README.md#application-isolation) |
| WASM release workers | `cargo xtask verify --group wasm-release-workers` | Locked Linux `process_output` suite under the release profile |
| OpenAPI | `cargo xtask verify --group openapi` | Modular contract linting, reference and extraction rules, and committed bundle freshness |
| FizzBee | `cargo xtask verify --group fizzbee` | Checker-output fixtures, bounded safety assertions and all required witnesses for the alert acknowledgement and durable replay lease fencing models |
| Acceptance | `cargo xtask verify --group acceptance --base origin/main` | Exactly the twenty canonical application and harness acceptance checks in contributor-policy order |

Scope is explicit; the runner does not guess from changed files. Acceptance
includes scanner fixtures and the independently built harness sensor tests.
Application isolation, WASM release workers, OpenAPI and FizzBee have their own
inventory entries.
The CI architecture group and complete workspace Nextest command run the
harness sensor tests. The OpenAPI and FizzBee jobs run their focused groups
independently.

A selected group's success says only that all selected checks passed. When the
published HTTP contract changes, the OpenAPI group is also required. Deployment,
configuration, startup, readiness, or container changes still require the
existing Compose smoke checks. The runner does not absorb those operational
checks or claim that a twenty-command acceptance run proves production
readiness. Use the [harness tiers](harness.md#cost-and-timing-tiers) and the
technical verification policy to determine the complete applicable gate.

## Prepare prerequisites

The inventory reports the required versions. Rust is pinned to 1.100.1, Gitleaks
to 8.30.1, cargo-deny to 0.20.2, cargo-machete to 0.9.2, SQLx CLI to 0.9.0, cargo-nextest to 0.9.145, and
pnpm to 12.5.1. Node.js uses the reviewed major version 24; Git must be installed.
The runner probes versions and records only numeric version tokens. An
unavailable or unsupported tool is a blocker, not a passing check. Tool
installation remains explicit in the [development guide](README.md),
[dependency management guide](dependency-management.md), and
[scanner installation guide](harness-protection.md#commands-and-prerequisites).

For architecture or acceptance, supply a current trusted published base with
`--base`. Fetch the latest history before using `origin/main`. CI provides the
PR event base SHA; do not select an older ancestor to hide
published changes. The runner records the resolved ID rather than the caller's
free-form reference. Missing, unrelated, or unavailable history blocks the
checks that need it. Base freshness remains the caller's responsibility.

For database-backed checks, `DATABASE_URL` must be nonempty and point to fully
migrated PostgreSQL 18.6. **`SQLX_OFFLINE` must be unset**, including values such
as `false`: online acceptance must not substitute cached query descriptions for
schema checking. Use the setup and migration instructions in the
[development guide](README.md#local-setup). The runner checks only these
configuration conditions. It does not contact PostgreSQL during preflight,
validate its version, verify migrations, or assert readiness. The actual SQLx,
Clippy, tests, and rustdoc commands establish their own results.

For OpenAPI, install the locked dependencies explicitly with
`pnpm install --frozen-lockfile`. The runner requires the installed tools and
pinned Node/pnpm versions; the contract checker remains the authority for the
contract and bundle.

cargo-deny needs current advisory data and may use the network. Other commands
may also need already installed dependencies or a usable service. The runner
cannot reliably distinguish a policy finding from every operational error
inside a started tool. A nonzero started command is **failed**, including an
advisory-fetch failure; explain the operational blocker when reporting it and
rerun when available. This status never implies that a security review ran to
completion or found a vulnerability.

### FizzBee prerequisites and offline setup

The T1 FizzBee group uses the pinned Rust toolchain and Git for the verification
runner. The bounded models run on Linux x86-64 with Node.js 24, GNU tar and
Python 3 on `PATH`. The pinned parser launches `python3` through
`/usr/bin/env`. The runner checks the host and tools before starting the model
check. The deterministic checker-output fixtures need only Node.js 24.

The model check downloads `fizzbee-v0.5.4-linux_x86.tar.gz` from the official
release into temporary storage. For offline checker use, set
`FIZZBEE_ARCHIVE` to a local copy of that asset before running the group. In
both cases the runner verifies the same pinned SHA-256 before extraction and
prints the checksum and version, followed by the result for each model.

## Execution and result semantics

Local acceptance runs at most two checks at once. After the shared source,
trusted-base, CI and tool probes, the repository and architecture checks finish
in order before any database-backed checks start. Application Clippy then runs
alongside four compiled xtask checks. The migrations check reads Git and SQL
files, the secrets scan and its fixtures use Gitleaks in turn, and SQL style
uses the pinned formatter. These checks do not build with Cargo or access
PostgreSQL. Clippy has exclusive use of the Cargo target and online SQLx
connection during this phase. The limit applies to commands, not each tool's
internal workers.

Both lanes finish before the remaining checks run in inventory order. This
keeps Cargo metadata, package caches, advisory fetches, SQLx preparation,
tests and documentation builds separate. Focused groups, hooks, application
isolation, coverage and mutation measurements retain their serial coordinator.
If the worker thread cannot start, the runner executes all remaining checks
serially in inventory order without repeating the two structural checks.
For a constrained host or to diagnose contention, run
`cargo xtask verify --group acceptance --base origin/main --serial` to execute
the same twenty checks in inventory order.

Console output may interleave. Reports always follow inventory order and
include individual elapsed times, which can overlap. Missing, duplicate or
misordered results invalidate the run. The same final source observation
determines consistency and appears in evidence.

A blocked or failed check does not prevent
independent later checks from producing evidence. The runner adds no automatic
retries, setup commands, package downloads, database migrations, or skip-to-pass
behavior. Underlying tools retain their ordinary behavior, including Cargo
resolution and advisory downloads. Executed Rust commands receive the same
warnings-as-errors environment as CI.

| Result | Meaning | Evidence |
|:--|:--|:--|
| Passed | The selected command started and returned success | Exit code zero and elapsed time |
| Failed | The command started and returned failure or was terminated | Numeric exit code when available; null for termination without a code |
| Not run | A required condition blocked execution, or the process could not start | Safe blocker description; no invented exit code or executed arguments |

The group exits unsuccessfully if any selected check failed or did not run.
Failure to create fresh evidence also fails the invocation. `complete_pass`
means all checks in that explicit group passed; it is not an acceptance claim
for a focused group. A failed check keeps its first observed result until a
separate invocation is run. Do not rewrite a previous report to hide failure.

## Evidence and privacy

Each invocation creates a distinct JSON file under ignored
`target/verification/`. Names identify the group, process, and timestamp; reports
are created afresh rather than overwriting stale results. The owned evidence
parents must be directories and may not redirect through a symlink. There is no caller-selected artifact destination.

A report contains its schema version, selected group, complete-pass flag,
starting and ending Git HEAD and dirty-state observations, a run-level blocker
when source or CI consistency fails, resolved trusted
base, safe tool-version observations, fixed check metadata, execution arguments
with the resolved base, result, exit code where meaningful, and elapsed time.
It contains no captured stdout/stderr, raw version-probe output, command errors,
file contents, database credentials, connection URLs, or environment dumps.
The existing secret sensor separately retains its redacted diagnostics.

Ordinary check output is inherited by the console. It is not appended to JSON,
but terminal recording and CI logs may persist it outside this artifact policy.
Do not paste logs containing credentials, customer data, or production telemetry
into issues. Investigate a failed command using the safe location or structured
error supplied by the underlying tool, and sanitize any necessary shared detail.

HEAD and dirty-state observations are context, not content hashes or an
attestation. Two dirty trees can have the same observations, and files can
change during execution. A report does not prove that the current tree equals
the verified tree, that all tools examined every byte, or that policy is
independently trusted. Avoid concurrent edits during final verification,
review the resulting diff, and rerun affected checks after a change. A detected
HEAD or clean/dirty transition, unavailable final Git state, or changed CI wiring
fails the group; changes within an already-dirty tree remain a documented limit. CI artifact
handling and retention remain governed by the workflow and GitHub settings.

## CI and contributor handoff

Pull requests run the required merge checks. Pushes to main that change Rust
cache inputs run only the static and application test jobs to populate trusted
dependency caches. Other main pushes do not trigger CI. Manual dispatch runs
the selected advisory pilot. Branch rules are configured separately.

CI invokes the same architecture, supply-chain, Rust, release-worker, OpenAPI
and FizzBee groups after prerequisite setup. The **FizzBee model checks** PR job owns the
T1 FizzBee group and publishes its metadata on executed success and failure.
Unix symlink fixtures exercise actual filesystem redirects. Compose
qualification retains its own job and producer negative fixtures, scanned OCI
artifact and redacted image evidence. Verification jobs start independently,
and the Rust quality gate combines the results of its three database-backed
jobs and the WASM release-workers job.
Branch protection must require each applicable job; job independence does not
make an unsuccessful architecture result acceptable.

The reviewed [workflow template](../../.github/ci.yml.template) owns setup,
services, permissions, action repositories and positions, artifact handling, and
cleanup. Workflow-owned action major tags fill version-free template slots. Catalogue placeholders
supply group commands and pinned tool versions. `cargo xtask verify --check-ci`
compares the entire rendered document with the checked-in workflow, normalizing
LF/CRLF line endings. This checks repository wiring, not external GitHub behavior
or merge protections. Every group performs the same preflight comparison.
Administrators must remove the retired Windows status from external required checks.

For an intentional CI policy change, edit the template or catalogue, review the
policy diff, then explicitly run `cargo xtask verify --write-ci`. Commit the
regenerated workflow and run `--check-ci`. Ordinary verification never regenerates
or silently repairs stale policy. A mutable template can itself weaken a gate,
so matching generated content never replaces independent policy review.

## CI resilience rules

### Separate policy from dependency metadata

The workflow is the only source of action versions. Each approved action uses
an `@v<major>` tag, such as `@v7`. The template contains named action slots,
not a second version list. The sensor validates the approved repository, tag
shape, and agreement across all uses before rendering those slots. All other
workflow content remains compared exactly, including permissions, commands,
conditions, setup inputs, services, and cleanup. No YAML parser or Node process
is required for this Rust sensor.

A major tag follows compatible action releases without routine workflow edits.
Review major-version updates and runtime requirements when changing a tag. The
CI jobs qualify the action code resolved for each run.

An action-only major-version update changes the workflow without editing the
template or running regeneration. The sensor does not fetch action source or
prove upstream provenance or compatibility. Review the official action release
notes and run the applicable checks before merge.

Structural or tool-version changes still update the template or catalogue,
then explicitly run `cargo xtask verify --write-ci` and `--check-ci`.
Regeneration preserves the workflow's action tags. Missing, malformed, or
inconsistent tags fail rather than guessing a ref, downloading an alternative,
or rolling a Dependabot proposal back. Ordinary checks never repair policy.

### Keep tool setup local to its owner

| Job | Explicit tools and state |
|:--|:--|
| Architecture policy | Rust and Git run CI, repository, and architecture policy checks before Node 24 installs checksum-verified Gitleaks |
| OpenAPI contract | Rust, Git, pinned pnpm, Node 24, and locked local Redocly installation |
| FizzBee model checks | Pinned Rust, Git and Node 24 with Ubuntu GNU tar and Python 3 checked before running the checksum-verified FizzBee v0.5.4 release |
| Supply-chain policy | Rust and the inventoried cargo-deny/cargo-machete versions; no Node or npm setup |
| Rust static checks | `cargo xtask verify --group rust-static` runs Rust and workspace SQL formatting, SQLx metadata, Clippy and rustdoc across their existing scopes |
| Rust application tests | `cargo xtask verify --group rust-tests` runs full Nextest and application doctests and retains the existing measurement artifacts |
| Rust application isolation | `cargo xtask verify --group rust-isolation` proves the locked build and full suite with the harness removed |
| WASM release workers | Pinned Rust runs the locked release `process_output` suite on a separate Linux runner without a database service |
| Rust quality gate | Reports success only when all four Rust jobs succeed. A failed, canceled, or skipped Rust job fails the gate |
| Local Compose smoke test | Docker Compose and the separately declared image build tools |

Rust checks must not read Node action outputs, resolve tools through npm/npx,
or require a package-manager cache hit. JavaScript action implementations use
their own declared runtime; that does not install Node tooling for Rust commands.
Each verification job owns its setup and runs without a `needs` edge to architecture.
The static, application test, and isolation jobs run on separate runners with
independent PostgreSQL services. They share the same pinned SQLx CLI setup and
apply migrations before verification. The isolation and release-worker jobs
start without a compiled artifact cache. Run the three database-backed scopes
locally with `cargo xtask verify --group rust` and the release-worker suite with
`cargo xtask verify --group wasm-release-workers`.
The `Rust quality gate` status retains its name for branch protection.
Jobs select the Ubuntu 26.04 image family explicitly;
GitHub still updates each hosted image within its family.
Every applicable job remains a required review gate; dependency qualification
never implies permission to bypass architecture policy.

OpenAPI jobs use `pnpm install --frozen-lockfile` and the local locked CLI.
Their explicit pnpm cache is keyed by `pnpm-lock.yaml`; implicit npm cache
detection is disabled. Cache hits must never skip installation or verification.
Only the package store is cached, not node_modules or acceptance reports.
The Rust static and application test jobs use the same job IDs on PRs and
main. Swatinem/rust-cache v2 includes compiler versions and environment
(including target, Rust and rustdoc flags) in its restore prefix. The explicit
key also binds OS, architecture, job and a digest of the toolchain, all Cargo
manifests, locks, Cargo configuration, Nextest policy and generated workflow.
This keeps compatibility inputs in the prefix even for fallback restores.
The workflow digest covers the runner image label, pinned tool setup and
step-level Cargo profile settings. A change to those settings invalidates
the dependency cache even though the cache action runs before verification.
The push paths track the same files. A workflow change also seeds new keys.

Only a successful job on a main push may save its own entry. PRs and dispatches
only restore. The action prunes the workspace target against external packages
before saving Cargo registry and Git caches and the explicit debug build, deps
and fingerprint directories. Whole targets, harness outputs, workspace crates,
installed binaries, credentials and evidence stay outside the cache. Isolation
and release-worker jobs stay cold. Docker BuildKit caches remain separate.

Every hit or miss runs the complete setup, migrations, verification and evidence
steps. A cancelled producer, eviction or runner environment change can leave
PRs cold until the next eligible push. To restore an expired entry, rerun a
trusted main push with matching inputs while GitHub retains it. Otherwise
wait for a relevant change or bump the reviewed cache prefix and regenerate CI.
Never enable PR writes to recover a missing cache.

### Rust build profiles

The verification steps in `rust-tests`, `rust-isolation` and the manual shard pilot set
`CARGO_PROFILE_TEST_DEBUG=line-tables-only`. Isolation also sets
`CARGO_PROFILE_DEV_DEBUG=line-tables-only` so its initial locked build and
subsequent tests can share dependencies within the fresh target. These
settings retain source lines for backtraces and leave debug assertions and
overflow checks enabled. Use local defaults for full debugger type and
variable information. Tool installs, static checks, coverage instrumentation,
mutation pilots and release builds retain their existing profiles.

See the [local comparison and rollback criteria](rust-build-costs.md).
Use hosted measurements below for CI wall time and cache transfer costs.

### Hosted Rust cache measurements

Use Node and authenticated GitHub CLI with Actions read access while logs are
retained. This reads selected successful attempts without running workflows or
writing their raw logs to disk.

```sh
node --test scripts/tests/measure-rust-cache.test.mjs
node scripts/measure-rust-cache.mjs 50147841543/1 50166548254/1 50230177845/1
```

The Actions list shows the PR number and title, the main cache warm with
the workflow run number, or the requested manual pilot. These labels do
not determine what runs or which source gets checked out.

The output separates the API's `headSha` from `testedSha`. For PRs the
successful checkout step in **Rust application tests** records the PR number,
head, base branch and tested merge SHA. Only the exact requested attempt
qualifies. Historical attempts with the old `Check out source` step require
the full machine-generated `FleetIQ PR … from … to … at …` run name.
Missing or ambiguous evidence stops measurement. For main pushes the tested
revision is the push head. Match PR attempts by
`testedSha` because the base can change while the PR head stays fixed.

These three consecutive successful PR runs before #656 had zero exact hits
or fallback restores in six attempts and no producer cost. Total runner time
was 149.10 minutes. Times below are seconds except the last column. Pairs
show tests/static. All Nextest runs skipped seven tests.

| CI run | Queue | Restore | Post | Verification | First test build | Nextest (passed) | Elapsed | Runner min |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 516 | 5/20 | 1/3 | 1/0 | 558/200 | 237 | 301.292 (1270) | 627 | 45.98 |
| 517 | 3/20 | 2/5 | 0/0 | 766/198 | 294 | 443.846 (1281) | 844 | 54.42 |
| 518 | 8/7 | 1/3 | 0/0 | 800/197 | 315 | 458.739 (1288) | 884 | 48.70 |

Queue includes startup until job start. Elapsed ends at the last active job.
Both use run creation for first attempts and attempt start for reruns, which
can omit initial scheduling delay. Runner time sums all non-skipped jobs
before billing rounding. Restore and post step durations include lookup,
cleanup and transfer overhead. A miss downloads no cache.
Cargo profile durations include build overhead. The first test profile precedes Nextest,
whose summary excludes doctests. Static verification includes all checks.
Inspect missing summaries, empty profiles and unknown cache outcomes in the
original logs before drawing conclusions.

The historical revisions differ. Use this procedure to measure the effect after rollout.

1. Record a complete cold PR attempt using the new workflow and fresh keys.
   Confirm misses in both jobs, no save on the PR, and no cache step in
   isolation. Inspect the cache list by ref and post logs for writes.
2. After the corresponding successful main push, verify both cache entries
   on main and record the producer attempt. With maintainer authorization,
   rerun **all** jobs of the same PR at the same merge SHA after warming.
   Check runner image, toolchain, flags and keys for equivalence. Classify
   exact hits and fallback restores separately. A fallback after changing a
   compatibility input is a failed invalidation check.
3. Pass the cold, producer and warm `RUN_ID/ATTEMPT` arguments together.
   Compare the PR attempts and report the producer separately. Charge its
   full runner time once per warming cycle when comparing warm PRs against
   equivalent cold PRs. Record all producer retries and failures separately
   from successful samples using job timestamps. Compare test counts,
   skips, evidence, gate conclusions and failure controls. Revert the cache
   changes if isolation, invalidation, write boundaries or failure detection
   regress. Reassess warming if aggregate runner cost outweighs savings.

Before claiming success, record these controls alongside the run IDs and
tested revisions. Use an authorized test PR and dispatch for the checks.

- Start from a confirmed warm PR. Add a unique comment to
  `.config/nextest.toml` alone, then compare both jobs' restore logs with
  the warm attempt. Expect new key prefixes, two misses and complete
  verification. Neither job may fall back to its previous entry. Restore
  the original file and confirm the original keys return.
- Before and after the changed PR and a manual coverage dispatch on the
  same branch, list cache IDs, refs, keys and creation times with
  `gh api --paginate 'repos/stanimirivanov/fleetiq-platform/actions/caches?per_page=100' --jq '.actions_caches[] | [.id,.ref,.key,.created_at] | @tsv'`.
  Inspect the restore and post steps for each active Rust cache action.
  Record disabled saves and no new Rust entries for the PR merge ref or
  dispatch branch. Check that the changed keys also remain absent on main.
  As a positive control, correlate both successful producer saves with new
  entries on `refs/heads/main` for fresh keys. Missing logs or inconclusive
  cache listings leave the write boundary unverified.

Hosted warm results and net savings require the trusted producer run.

### Diagnose, repair, and qualify

- Run `cargo xtask verify --check-ci` first when investigating workflow drift.
  A dependency-only update must pass; command or permission drift must fail.
- Exercise actual filesystem fixtures for pin-only updates and updates combined
  with disabled checks, altered setup, unapproved owners, or malformed refs.
- Publish mandatory JSON evidence when the verification step ran, including on
  failure. If prerequisite setup failed and verification was skipped, do not add
  a misleading missing-artifact failure; the failed setup still fails the job.
- Keep command stderr visible and the runner's passed/failed/not-run distinction.
  Do not dump environment values or credentials for diagnostics.
- Treat advisory failures independently of action metadata. Patch an affected
  dependency and qualify its owning adapter; do not add advisory ignores or
  suppress duplicate-version warnings to hide the failure.
- Before merge, require the applicable CI jobs on the actual candidate revision.
  Branch rules and independent owner approval are external controls: this
  repository cannot certify their settings or prevent an administrator bypass.
  No local sensor can execute a GitHub-hosted action. The Node 24 patch version
  and hosted runner images still change within their declared families, so
  local checks cannot guarantee identical environments or that an upstream
  action update is behaviorally safe.

At handoff, report the repository, milestone, issue content, assumptions, and
**passed / failed / not run** evidence using the
[completion policy](../../CONTRIBUTING.md#completion-report). Reference the
selected group and report when useful. Name any missing prerequisite and the
remaining risk; a passing architecture report cannot replace unavailable
PostgreSQL-backed verification. A fresh local report does not establish that CI
or protected-branch settings passed.

## Parallel test execution and coverage

The canonical runtime check is `cargo nextest run --workspace --all-features --locked --profile ci`.
The `fleetiq-metadata` manifest declares `metadata_page_contract` and
`semantic_graph_contract` with explicit paths. Cargo fails target resolution
if either file is missing, and workspace Nextest runs both suites.

Cargo doctests remain a separate required check: `cargo test --workspace --all-features --locked --doc`.
Rustdoc generation still runs afterward. The application and harness acceptance gate has twenty checks;
no existing acceptance behavior is dropped. Supplemental architecture
sensor commands continue to use Cargo and do not require Nextest.

Install the exact local tool with `cargo install cargo-nextest --version 0.9.145 --locked`,
or use the [official prebuilt release](https://github.com/nextest-rs/nextest/releases/tag/cargo-nextest-0.9.145)
and verify its published SHA-256 before execution. CI uses taiki-e/install-action
with an exact version, checksums enabled and fallback disabled. Both new actions
follow the workflow-owned major-tag policy; neither introduces npm setup.

The reviewed `.config/nextest.toml` sets eight global slots, four shared slots for
all postgres/server tests and two Wasmtime slots. Every SQLx test retains its
isolated migrated database; explicit asynchronous races inside tests remain.
The CI profile inherits the default resource groups. Both profiles disable
retries and fail-fast; all selected tests run even after failures.
See the [PostgreSQL fixture measurements](postgres-fixture-costs.md) for phase
timings and the comparison with a separate group for in-memory tests.

A test prerequisite parses and checks the entire supported execution shape,
including package classifications. Extra filters, retry rules, scripts, profiles,
missing groups, malformed input, and symlink/junction redirection fail closed.
The inventoried test process removes ambient NEXTEST_* options, including retry
and thread overrides, without printing values or removing database configuration.
A new database-bearing package must be added to the reviewed group and sensor
in the same PR. Policy owners review changes; the sensor does not attest itself.

Before changing runners again, reconcile each Cargo test binary's `--list` result
with Nextest's JSON inventory, including ignored flags, and verify doctests separately.
Record build versus execution timing and complete failures; never enable automatic
retries, skip slow tests or increase connection limits to manufacture a speedup.
Hosted cold and warm cache runs remain the authority for CI performance. See
[ADR 0104](../adr/0104-bound-parallel-rust-tests-and-cache-dependencies.md).

### Application shard pilot

The [hosted qualification](rust-shard-qualification.md) compared both pilots
over ten pairs. Keep the full application and isolation commands required.

Select **CI → Run workflow → application-shards** on a reviewed ref. The pilot
does not run on pushes or pull requests. The ordinary `rust-tests` job still
runs the full suite and separate doctests. Its checks and the four required PR
Rust jobs remain authoritative. Stop dispatching the pilot to roll back.

`shard-build` builds one locked, all-feature workspace archive. Cargo's test
executables report their tests and ignored names through libtest. These must
match Nextest discovery for every binary, including empty suites. Three fresh
runners check out the same revision at the same path and migrate independent
PostgreSQL services. They verify the manifest digest from the producing job,
then the archive bytes and build context before extraction into a fresh target.
This preserves workspace fixtures, compiled child paths and guest builds.
`shard-1` and `shard-2` use `slice:1/2` and `slice:2/2`. `shard-baseline` runs
the same archive without partitioning. All retain the reviewed CI profile,
including both measurement reservations.

`shard-verify` requires all five predecessors to succeed, validates each
job's result against its independent digest and checks the measurement files.
The two disjoint sets of passing tests must cover exactly the runnable inventory
and match the baseline. Repeat the **whole** workflow after a failure. Artifacts
and digests belong to one run attempt. The archive expires after one day.
The manifest, per-job results and synthetic measurements expire after 14 days.
Run `python3 scripts/tests/test_application_shards.py` for CLI regression checks
with Python 3.11+, GNU tar, zstd and pinned Rust and Nextest.

After a complete dispatch, set `run` and `attempt` to its numeric IDs. Capture
runner time including both controls and the verification job. GitHub's job
creation-to-start interval can include dependency waits. Compare start times
against predecessor completion to isolate delay after a job becomes eligible.

```bash
gh api "repos/{owner}/{repo}/actions/runs/$run/attempts/$attempt/jobs?per_page=100" | jq '
def duration: (.completed_at | fromdateiso8601) - (.started_at | fromdateiso8601);
if .total_count != (.jobs | length) then error("incomplete page") else . end
| [.jobs[] | select(.conclusion != "skipped")] as $all
| if ($all | map(.name) | sort) != ["Rust application tests", "shard-1", "shard-2",
    "shard-baseline", "shard-build", "shard-verify"]
    or any($all[]; .conclusion != "success") then error("incomplete pilot") else . end
| {runner_minutes: ([$all[] | duration] | add / 60),
   jobs: [$all[] | {name, head_sha, started_at, completed_at, runner_seconds: duration,
     queue_seconds: ((.started_at | fromdateiso8601) - (.created_at | fromdateiso8601)),
     steps: [.steps[] | select(.conclusion == "success") | {name, seconds: duration}]}]}'
```

Record Cargo's test-profile duration from the build log, manifest
`build_seconds` (includes compression) and `archive_bytes`. Use the **Upload
test archive** and three **Download test archive** step durations for transfer.
Compare each result's `extract_list_seconds` and `execution_seconds` separately.
Skew is the absolute difference in slice execution seconds. Compare the slower
slice with the archived baseline and the whole critical path with ordinary
`rust-tests`. Include setup, queue and transfer before deciding whether to
adopt sharding. A local speedup alone cannot justify changing the required gate.

#### Local qualification and decision

Keep sharding opt-in. After transfer, the concurrent workers took 359.77 s
versus 309.04 s for the unpartitioned archive. The conventional run overlapped
both slices on one Linux x86-64 host, with disk contention. The archived
baseline ran later. Hosted queue, transfer and total runner time remain
unmeasured, so these results cannot establish a CI speedup.

At application revision `abc74b2`, Rust 1.100.1 and Nextest 0.9.145 used three
separately migrated PostgreSQL 18.6 instances. Cargo and Nextest agreed on 137
test binaries, 1,288 runnable tests and seven ignored tests. The two slices
ran without `harness/`, built their guests independently and retained the alert
selection and TCP ingestion reports respectively. Their passing tests were
disjoint and matched both full runs exactly. All 35 separate doctests passed.

| Run | Passed | Extract and list (s) | Execution (s) |
|:--|--:|--:|--:|
| Conventional | 1,288 | — | 565.44 |
| Archived baseline | 1,288 | 23.395 | 284.395 |
| Slice 1 | 644 | 52.76 | 303.97 |
| Slice 2 | 644 | 52.82 | 255.10 |

A cold archive took 138.36 s including 117 s of Cargo compilation. The pilot
producer reused build state and took 14.45 s overall for a 1.28 GB archive.
Local copies took 8.31 s per slice and 3.70 s for the baseline. Slice execution
skew was 48.87 s. The warm producer, two copies and both slices consumed
701.77 s in aggregate, excluding setup and controls.

An initial mount blocked access to `/dev/null`. Both workers failed without
publishing results. After repairing the mount, fresh workers used the same
archive. The verifier accepted all three receipts and measurement files.
It rejected a wrong revision, a digest mismatch, failed, cancelled, skipped
or missing jobs, and missing or duplicate test results.

### Application isolation shard pilot

Select **CI → Run workflow → isolation-shards** on a reviewed commit. This
manual comparison keeps the existing `rust-isolation` job as the independent
control. Pull requests still require the complete clean isolation run, and the
Rust rollup has no dependency on the pilot. Stop dispatching this choice to
roll back. Keep the pilot advisory until repeated hosted measurements show a
critical-path improvement at acceptable total runner cost.

Every pilot job extracts the same committed revision into a new private
`$TMPDIR/fleetiq-isolation-shards/source` and removes `harness/`. A preexisting
scratch directory or symlink fails the job. Independent runners must use the
same absolute scratch path because binaries embed paths to fixtures and child
processes. The producer starts with a cold target, builds the locked workspace
offline for SQLx, runs separate doctests and only then creates the Nextest
archive. Its producer identity and artifact names are distinct from those of
the ordinary [application pilot](#application-shard-pilot). The producer, both
slices and the unpartitioned archive control each migrate a separate PostgreSQL
service. The two slices must pass exactly the same runnable tests as the full
archive and preserve both measured fixtures. Verification also requires all
five predecessor jobs to succeed.

For local qualification, use the same pinned tools and service prerequisites
as the full isolation group. Set both `CARGO_PROFILE_DEV_DEBUG` and
`CARGO_PROFILE_TEST_DEBUG` to `line-tables-only` for every stage. From clean
checkouts of one commit run the following stages, transferring files between
runners as in the generated workflow.

1. Run `cargo xtask verify --group rust-isolation` as the independent control.
2. Run `cargo xtask app-isolation shards build pilot`. Transfer only
   `pilot/manifest.json` and `pilot/tests.tar.zst` to each consumer. Supply
   the producer's `manifest_sha256` output as `MANIFEST_SHA256` to all consumers
   and the verifier.
3. Run `cargo xtask app-isolation shards run pilot PART OUT` for each of
   `1`, `2` and `baseline` on separate runners. Collect their output directories
   as `one`, `two` and `full`. Supply each `result_sha256` output independently
   as `RESULT_1_SHA256`, `RESULT_2_SHA256` and `RESULT_BASELINE_SHA256`.
4. Transfer only the manifest into the verifier's `pilot/` directory and run
   `cargo xtask app-isolation shards verify pilot one two full`. Repeat the
   entire run on failure. The archive expires after one day and evidence after
   14 days.

Run `python3 scripts/tests/test_application_shards.py` for the real archive
and failure fixtures. Record runnable and ignored counts, doctests, archive
size, cold build, extraction, execution, transfer and queue times. Compare the
producer plus slower worker and reconciliation with full clean isolation.
Sum job durations including both controls for total runner minutes. The
manifest's `build_seconds` covers archive creation only. Use the whole producer
step for the locked build and doctests as well.

#### Local isolation results and decision

Keep full isolation authoritative. On one shared Linux host, the cold producer
and concurrent slices including local copies took 548.70 s elapsed versus
608.05 s for clean isolation. They consumed 13.79 local runner-minutes versus
10.13. The pilot ran the full archive afterward and verified all results in
0.21 s. Including both controls, copies and verification, the comparison used
29.39 local runner-minutes.

The clean control at `f8a097c` and pilot at `95a8440` used identical application
code, locks and Nextest policy with Rust 1.100.1 and Nextest 0.9.145. Each of
five PostgreSQL 18.6 services applied all 59 migrations. Cargo and Nextest
agreed on 137 binaries (three empty), 1,288 runnable tests and seven ignored.
The slices had no overlap. Their union and the full archive each matched
every passing control test by binary and name. All 35 separate doctests
matched too. Slice 1 retained the alert selection report and slice 2 retained
the TCP ingestion report. The full archive produced both.

| Run | Passed | Local copy (s) | Extract and list (s) | Nextest execution (s) |
|:--|--:|--:|--:|--:|
| Clean isolation | 1,288 | — | — | 349.835 |
| Slice 1 | 644 | 8.18 | 51.788 | 244.813 |
| Slice 2 | 644 | 8.18 | 51.669 | 210.517 |
| Full archive | 1,288 | 2.36 | 21.166 | 299.941 |

The 235.37 s producer included 76.13 s to create the 1,275,366,177-byte
archive. Slice execution differed by 34.30 s. The runs shared 20 logical CPUs
and Cargo and Docker caches. The control used tmpfs and the pilot used NVMe.
Figures exclude harness compilation and database setup. Local copies cannot
establish hosted transfer time, queue delay, speedup or billing.

The verifier rejected a missing shard, an ordinary producer identity, a
missing measured fixture and an incomplete passing receipt even with a
recomputed digest. CLI regression tests also rejected a real ordinary archive,
a missing committed runtime fixture and a failing doctest.

### Application coverage pilot

Dispatch **CI** for a branch or tag with the default `coverage` choice, or run
`gh workflow run ci.yml --ref <branch-or-tag>`. This choice runs ordinary Rust
application tests alongside advisory application coverage on the same revision,
with separate runners and PostgreSQL services. Pull requests continue to run
their usual checks.

To reproduce coverage on a Linux host, install the pinned Nextest and
cargo-llvm-cov 0.9.2 and add the pinned toolchain's `llvm-tools-preview`
component. Prepare the same PostgreSQL and Docker fixtures used by the ordinary
Rust test group, then run `cargo xtask verify --group coverage`. The group
instruments the full host Nextest suite and runs the pinned toolchain's ordinary
doctests separately. Doctests and cross-compiled Wasm guest code contribute no
instrumentation. The report counts covered and instrumented lines under each
root Cargo workspace member's `src/`. The separate harness workspace and
integration-test source are excluded. A crate with zero instrumented lines has
no measured percentage.

Open the `harness-coverage` artifact and check `complete_pass` before using
`application_coverage`. The receipt includes the checkout revision and elapsed
milliseconds for each check. Compare the sum of check durations against the
paired `harness-rust` receipt for the same revision. Record runner and cache
conditions when comparing runs. The pilot applies no coverage threshold.

### Domain mutation pilot

Dispatch **CI** for a branch or tag with the `mutation` choice for
`crates/domain/src/relationship.rs` or `mutation-identifier` for
`crates/domain/src/identifier.rs`. For example, use
`gh workflow run ci.yml --ref <branch-or-tag> -f pilot=mutation-identifier`.
The default `coverage` choice still runs the coverage comparison.

To reproduce locally, install cargo-mutants 27.1.0 and GNU timeout, then run
`cargo xtask verify --group mutation` for relationships or
`cargo xtask verify --group mutation-identifier` for identifiers from a clean
checkout. Each target mutates only its selected module in `fleetiq-domain`
and runs that crate's full locked test suite against a passing unmodified
baseline. PostgreSQL and Docker are unnecessary.

The hosted job has 15 minutes. Each target uses two workers and the same
12-minute command budget, including the baseline, with limits of 120 seconds
per mutant build and 30 seconds per mutant test. The command deadline leaves
time to publish the receipt. The `harness-mutation` artifact records the tested
revision, elapsed time, target, names of all selected and missed mutations,
and counts for caught, missed, unviable and timed-out mutants.

The relationship control changes the exclusive interval end comparison to
inclusive. The identifier control rejects identifiers exactly at the
128-Unicode-scalar limit. Each receipt records whether the existing tests caught
the selected target's control. The identifier pilot targets the retained length
comparison, error conversion, and error display in `identifier.rs`. The shared
text predicates in `strict_text.rs` are outside the selected file. The tool does
not enumerate mutations in macro-generated identifier methods.

Missed mutants and individual timeouts are advisory findings. If the clean
baseline fails, the run exceeds its overall deadline, or the evidence is
incomplete, the group exits unsuccessfully and publishes no complete mutation
results. Group survivors by the documented behavior a concrete test could
distinguish before counting gaps or filing test follow-ups. The pilot applies
no score threshold and adds no required PR check.

### Live cursor mutation pilot

Dispatch **CI** with `pilot=mutation-live-cursor` for the branch or tag to
measure. To reproduce it from a clean checkout, install cargo-mutants 27.1.0
and GNU timeout and run `cargo xtask verify --group mutation-live-cursor`.
The target mutates only `crates/live/src/revision.rs`, runs the full locked
`fleetiq-live` crate test suite, and uses the same budgets and receipt as the
[domain mutation pilot](#domain-mutation-pilot). It requires neither PostgreSQL
nor Docker.

The control replaces `!=` with `==` in `RevisionCursor::try_apply_delta`,
reversing the rule that a delta must start at the cursor's current revision.
The `guarded_application` integration tests exercise this rule through the
public cursor API. The receipt includes `base_revision_control_caught` and
requires the generated control to be present in the evidence. Use the
`missed_mutations` names to group survivors by observable contract behavior.

### Frame processing mutation pilot

Dispatch **CI** with `pilot=mutation-frame-processing` for the branch or tag
to measure. From a clean checkout, install cargo-mutants 27.1.0 and GNU
timeout and run `cargo xtask verify --group mutation-frame-processing`.
The pilot mutates only `crates/protocol-host/src/processing_gate.rs` and runs
the full locked `fleetiq-protocol-host` crate test suite with the same budgets
and evidence format as the [domain mutation pilot](#domain-mutation-pilot).
It requires neither PostgreSQL nor Docker.

Three controls change the decoded-output count, reply count, and combined
reply-byte checks in `FrameProcessingGate::apply` to reject values exactly at
their limits. A complete receipt requires all three controls to appear. The
`frame_limit_controls_caught` field is true when the tests catch all three.
Use `missed_mutations` to identify surviving changes to observable behavior.

### SDK process-output mutation pilot

Dispatch **CI** with `pilot=mutation-sdk-process-output` for the branch or tag
to measure. From a clean checkout, install cargo-mutants 27.1.0 and GNU
timeout and run `cargo xtask verify --group mutation-sdk-process-output`.
The pilot mutates only `crates/protocol-sdk/src/process_output.rs` and runs
the locked `fleetiq-protocol-sdk` `process_output` integration test binary.
Those public SDK tests include the versioned JSON fixtures exercised by the
normal workspace test gate. The pilot uses the same budgets and evidence
format as the [domain mutation pilot](#domain-mutation-pilot). It requires
neither PostgreSQL nor Docker.

The control changes the shared text and decimal byte limit check from
`>` to `==`, allowing values over the limit and rejecting values at the
limit. A complete receipt requires this control. The receipt field
`output_byte_limit_control_caught` reports whether the integration tests
caught it. Use `missed_mutations` to identify surviving changes to observable
behavior, including other mutations of the decimal scale and coefficient
checks.

### Release Linux workers

Run `cargo xtask verify --group wasm-release-workers` on Linux. It runs the
existing `fleetiq-protocol-wasm` `process_output` integration suite with locked
dependencies and the product release profile. The tests execute Cargo's built
admission, replay and live worker binaries. They check successful response
contents and whole-response rejection when a worker encounters an invalid or
over-limit response. The job starts independently of PostgreSQL and publishes
its verification receipt as `harness-wasm-release-workers`.

### Released protocol guest compatibility

The [Teltonika fixture](../../crates/protocol-wasm/tests/fixtures/released-teltonika/README.md)
records the prior guest digest and world. Run the WIT conformance and adapter
tests, then run the Linux release workers group. The opt-in TCP test uses the
candidate release-profile workers, local sockets, and the supported PostgreSQL
fixture database described under [prerequisites](#prepare-prerequisites).

```bash
git rev-parse HEAD
cargo nextest run --locked -p fleetiq-protocol-wasm --test released_guest --test teltonika
cargo xtask verify --group wasm-release-workers
cargo build --locked --release -p fleetiq-protocol-wasm --bins
FLEETIQ_COMPAT_WORKERS="$PWD/target/release" \
  cargo test --locked -p fleetiq-server --lib released_guest_replies_over_tcp -- --ignored
```

If using a custom Cargo target directory, point `FLEETIQ_COMPAT_WORKERS` to its
absolute `release` directory. The TCP scenario runs the platform's TCP
listener and PostgreSQL adapters in the test process and launches the
release-profile admission and live workers as child processes. It checks the
handshake processing reply and the durable ACK for a synthetic two-record
packet. The test observes the database rejection for both reply conditions
and verifies the persisted frame and processing evidence. The installed server
CLI and deployment packaging are covered separately by deployment qualification.

### WASM session-turn mutation pilot

Dispatch **CI** with `pilot=mutation-wasm-session-turn` for the branch or tag
to measure. From a clean checkout with cargo-mutants 27.1.0, GNU tar and GNU
timeout, run `cargo xtask verify --group mutation-wasm-session-turn`. The pilot
runs the locked public `fleetiq-protocol-wasm` `component_turn` integration suite
against a passing unmodified baseline. It needs neither PostgreSQL nor Docker.

The pilot takes a private copy of the committed source. The cargo-mutants phase
runs the baseline and removes the underlying source from public turn errors.
The verification group then runs a seeded change that makes frame polling
consume bytes from a clone of the session input. The turn returns the same
result and effects, with the caller’s unread bytes intact. The pilot counts this control as caught when the
seeded source compiles and the public byte-consumption assertion fails. The
`harness-mutation` receipt records `skipped_frame_consumption_control_caught`
and `missing_error_source_control_caught`, along with both outcomes. Missed
controls remain advisory.

Both phases share the 12-minute whole-run deadline and the 15-minute CI job
budget. The pilot runs one worker with a five-minute per-mutant build limit and
a 30-second per-mutant test limit.

## Ingestion measurement artifacts

The Rust job retains synthetic aggregate reports from
`target/ingestion-measurements/*.json` with its verification evidence for 14 days.
The ordinary test inventory runs the measured TCP/storage fixture; writing its
report is part of test success. A failed prerequisite can legitimately leave no
measurement report, and the coordinator still reports failed/not-run checks.
These measured reports contain only fixed workload metadata, aggregate timing
and process-resource observations. They are separate from coordinator metadata
and contain no raw data, database URL or environment dump. See the
[measurement procedure](../operations/ingestion-diagnostics.md).

The exact measured TCP test reserves eight global slots and the PostgreSQL
group while it runs. Other tests retain eight global, four PostgreSQL and two
Wasmtime slots, with zero retries and no filtering. This is resource scheduling,
not excluded coverage. The configuration sensor rejects changing/removing this
exact reservation. Nextest applies `threads-required` to both global and group
limits; see [the upstream scheduling documentation](https://www.nexte.st/docs/configuration/test-groups/).

## Alert selection measurement artifacts

The ordinary PostgreSQL lifecycle suite runs
`measured::measured_retained_history_selection`. The fixture reserves all eight
Nextest slots and its PostgreSQL group, matching the TCP measurement reservation.
The exact reservation is part of the reviewed complete-suite policy.

The Rust evidence artifact retains
`target/alert-selection-measurements/*.json` for 14 days. Reports contain
synthetic workload counts, selector/worker latency observations and an allowlisted
projection of analyzed PostgreSQL plan nodes and buffer totals. They omit SQL
text, predicates and connection configuration. Missing or failed measurement
execution cannot produce a passing test. See the
[procedure and baseline](../operations/alert-selection-measurements.md).

## Nightly models

These are [T3 specialized checks](harness.md#cost-and-timing-tiers). The Nightly
models `explore` job runs the runner contracts, exploration and trace replay.
Ordinary Linux harness tests also enforce the runner and audit contracts.
The Nightly models audit workflow checks scheduled completion.

[Scheduled exploration](../../.github/workflows/nightly-models.yml) starts at
02:37 UTC on trusted platform main. It runs separately from PR, isolation,
mutation and acceptance checks. The workflow derives a rotating base seed
from the Actions run ID and records it before starting. The same run ID
retains its seeds on rerun. No user-supplied revision, test filter, trial
count or database is accepted by Actions.

For each of two consecutive seeds the [runner](../../harness/xtask/src/verification/nightly.rs)
compares the [reviewed names](../../harness/xtask/src/verification/nightly/evidence.rs)
with both libtest discovery and serial outcomes. Add each new strict-text or
aggregate property to that inventory in the same review. Duplicates, ignored
cases, substitutions and omissions fail. Hegel 0.54.7 keeps its settings
private, so a tested adapter reads its resolved Debug settings and generation
statistics. A clean run requires 256 passing generation cases per property,
the resolved seed, the default backend, disabled database, strict
nondeterminism, generation, targeting, shrinking and failure blobs. Shrinking can require additional
calls on failure. Ordinary tests retain seed 652 and 128 cases. The three
[frozen first-receipt tests](../../harness/model-based-testing/first-receipt/README.md)
then use fresh migrated SQLx databases for exact retry, collision and the
deliberately misclassified retry. The tests emit JSON observations and first
mismatches. The harness independently checks all four steps and projects
only reviewed fields and values into evidence. No model generator runs here.

Each property suite has four minutes per seed and PostgreSQL has twelve
minutes. Each budget includes compilation, discovery and execution. On timeout
the Linux harness signals the process group, allows ten seconds for shutdown,
then kills remaining members. Each child has an 8 MiB combined output limit.
A nonzero exit, timeout, missing evidence or unexpected outcome fails the
run. Other suites continue within the 32-minute job limit. The seven-day
artifact contains only `target/nightly-models/report.json`. Check its status,
revision, seed, per-test counts, timings, minimized failure blobs and synthetic
states. The control must reject `appended` instead of `already_present` at
step 3. Other first mismatches require investigation. Treat missing or
incomplete evidence as a failure. Raw output stays out of logs and artifacts.

Each run records the last attempted `phase` (discovery or execution), its
`status`, and sanitized `reasons`. A command that could not start is
`not-run` (`capture_setup_failed` or `launch_failed`). A started command
can fail with `signal`, `timeout`, `capture_failed`, `output_limit` or
`nonzero_exit`. The `exit` field is null without a completed command result.
A real exit of 124 is distinct from a harness timeout. Even with exit zero,
`discovery_mismatch` and `execution_mismatch` identify which inventory differs
from review, `summary_mismatch` flags a missing or inconsistent libtest
summary, and `case_failed` flags invalid property or trace evidence. Compare
the reviewed names locally. The report omits unreviewed names.

### Reproduce and triage

Choose **Actions → Nightly models → Run workflow** on main and enter the
recorded base seed (decimal 1 through 4294967294, no leading zeros). This
tests current main. To reproduce the original revision, use a clean checkout
of its recorded SHA on Linux with the pinned Rust toolchain and
`DATABASE_URL` set to disposable PostgreSQL 18.6 with permission
to create databases. Substitute the recorded seed for 664.

```bash
cargo test --locked --manifest-path harness/Cargo.toml --test nightly_models
SQLX_OFFLINE=true cargo xtask nightly-models 664
```

SQLx uses checked-in query metadata for compilation and live PostgreSQL for
the tests. For a build or setup failure rerun the affected Cargo command
privately to see diagnostics. Keep connection strings and raw logs private.
For an independent replay start a new process and compare counts, outcomes,
blobs and steps, allowing timings to differ.

@stanimirivanov owns triage. Reproduce any failure at its SHA and seed before
classifying it. Use [ordinary Hegel replay](strict-text-properties.md#run-explore-and-replay)
for a blob. For a genuine defect open a platform issue with the sanitized
witness, add a focused non-ignored regression to the owning application suite,
prove it fails before the fix, then rerun the regression, the original
exploration and required PR checks. Preserve the existing controls.

The independent [audit](../../.github/workflows/nightly-models-audit.yml)
at 06:17 UTC fails if today's scheduled main run has no successful conclusion
or the Actions API is unavailable. A manual success cannot clear a missed
schedule. The owner should subscribe to failed Actions notifications, check
the run history for delays or cancellations and replay missing coverage.
If both schedules stop, check independently with an authenticated
GitHub CLI and `bash harness/nightly-models-audit.sh` after the deadline. To roll back,
disable both advisory workflows and revert the change through review. No
application deployment or persisted data migration is required.
