# Platform scripts by task

## TL;DR

- Default to extending a Rust sensor in [xtask](../harness/README.md) for repository verification. Keep it outside the application workspace.
- All entries here belong to `fleetiq-platform`. Run commands from the repository root. Unless specified, commands need no credentials and exit nonzero on failure.
- [Register additions](../harness/README.md#executable-registration) and add a table row here with the exact relative path as its linked first cell. Run `cargo xtask executables --base origin/main` and `cargo xtask repository`.

## Where new work belongs

Use an external command when bootstrap trust must precede verification, a
native integration owns the interface, an independent validator provides a
second implementation, or a protected operation needs separate authority.
Record the caller, inputs, prerequisites, effects, failure controls, tests and
reason here. Give experiments a decision point. Move tests and fixtures with
their implementation and update all callers, including generated CI through
its [template](../.github/ci.yml.template).

The [executable inventory](../harness/executables.json) owns identity, class
and disposition. Match current files with their exact baseline or registration
entries. Never extend the frozen baseline. The guide covers every observed
`script` under `scripts/`, including imports and tests. Package targets and
inline workflow steps have separate identities. Check live callers in
[package.json](../package.json), [CI](../.github/workflows/ci.yml) and the
[verification catalogue](../harness/xtask/src/verification/catalogue.rs)
when changing a command. Review the descriptions and caller relationships
manually. The guards check coverage and links.

## Bootstrap trusted tools

Contributors and CI use the Gitleaks installer before secret scanning.
For SQL formatting, use [the Rust installer](../docs/development/harness.md#sql-formatting)
with `cargo xtask install-pgformatter`.

| File | Command and prerequisites | Effect and verification |
|---|---|---|
| [install-gitleaks.mjs](install-gitleaks.mjs) | `node scripts/install-gitleaks.mjs` on Linux x64 or arm64 with tar | Installs the independent scanner in `target/tools/gitleaks`. The [secret sensor](../docs/development/harness-protection.md) probes its version and `cargo xtask secrets --fixtures` checks detection. |

## Check contracts and models

The [bounded models](../harness/model-based-testing/README.md) run through
`cargo xtask verify --group fizzbee` in the Rust harness.

These **harness** commands run in CI and locally. The package declares
Node ≥22.12.0. The `cargo xtask verify --group openapi` check requires
Node 24, Git and pnpm 12.5.1. Install the native Redocly plugin dependencies
with `pnpm install --frozen-lockfile`. The check calls `pnpm check:openapi`, which runs
`pnpm test:openapi` before lint and bundle verification. Only an explicit
`pnpm bundle:openapi` regenerates the committed JSON.

On Unix, `pnpm test:openapi` and `pnpm check:openapi` also require `mkfifo` on
`PATH` for the named pipe test. Windows skips that test. The production runtime
does not use `mkfifo`.

| File | Caller and inputs | Evidence and rejection |
|---|---|---|
| [openapi/cli.mjs](openapi/cli.mjs) | `pnpm lint:openapi` calls `lint`, the last step of `pnpm check:openapi` calls `check`, and `pnpm bundle:openapi` calls `bundle`. Each accepts only its purpose. | Lint rejects invalid layout, references and ignore policy. Check compares temporary output byte for byte. Bundle stages a replacement beside the destination. Both reject naming conflicts. |

## Measure or evaluate a change

These are opt-in. Keep full application and isolation gates, regression
examples, mutation scope and thresholds intact. For PostgreSQL timings run
`cargo xtask measure-postgres-fixtures` as described in
[fixture costs](../docs/development/postgres-fixture-costs.md). On Unix, run
`cargo xtask pilot-postgres-templates` with `psql`, `pg_dump` and the default
disposable PostgreSQL 18.6 `DATABASE_URL` to compare fresh migrations with
private clones. The [pilot guide](../docs/development/postgres-fixture-costs.md#migrated-template-pilot)
covers the duplicate-tenant control and cancellation checks.

| File | Caller, class and reason | Effects, checks and exit criterion |
|---|---|---|
| [schemathesis-pilot.py](schemathesis-pilot.py) | Operation. HTTP maintainers run the ignored [`schemathesis_admin_pilot`](../contracts/http/README.md) test on Unix with Python ≥3.12 and locked uv dependencies for independent validation. | Rust owns disposable DB access and loopback login. Offline validator reads synthetic JSON on stdin and committed OpenAPI, with a 30-second deadline. Compare fixed captures and controls, including missing `next_after`, with Rust. [Retain while identifier validation differs](../contracts/http/README.md#validator-comparison-and-decision). |

## Qualify grants and release images

Use the [historical grant fixture](../docs/operations/postgres-runtime-grants.md)
to pipe `cargo xtask verify-postgres-runtime-grants` to psql on a disposable
PostgreSQL 18 database. Deployment owns executable installation grants.

| File | Caller, class and reason | Effects and failure controls |
|---|---|---|
| [images/qualify.mjs](images/qualify.mjs) | CI passes `--development` for a nonpublishable receipt. The default `pnpm qualify:image` requires full release checks including registry roundtrip. | Builds one OCI artifact from source, tests transfer, scans and Compose runtime, cleans temporary resources and writes reports under `target/images` plus a directory output. Any failed check blocks publication. No registry login required. |
| [images/preflight.mjs](images/preflight.mjs) | Operation. Protected dispatch runs `node scripts/images/preflight.mjs` before qualification and in the initial authorization job. | Reads GitHub Actions, repository and PR evidence with `GITHUB_TOKEN` and `FLEETIQ_SOURCE_REVISION`. Rejects unauthorized or stale revisions before registry access. Writes `target/images/authorization.json` on success. |
| [images/publish.mjs](images/publish.mjs) | Operation. Only [protected dispatch](../.github/workflows/publish-image.yml) runs `node scripts/images/publish.mjs` after GHCR login with packages write permission. | Requires the same token and revision plus `FLEETIQ_QUALIFICATION_DIR`. Pushes exact qualified bytes and verifies the registry digest. Failure retains reports and may leave remote writes. Follow [publication recovery](../docs/operations/image-publication.md). |

Use Linux, Node 24, Git, Docker Buildx and Compose for image qualification.
[Tool pins](images/tools.json) and the [validator lock](schemathesis-pilot.py.lock)
are data. Both image workflows run `node --test scripts/images/tests/*.test.mjs`
(`pnpm test:images` locally). Keep privileged checks and writes in the protected
workflow, separate from ordinary pull requests.

## Imported support

These modules have no independent command. Their callers supply the execution
context above.

| File | Role |
|---|---|
| [ci-checkout.mjs](ci-checkout.mjs) | Release authorization checkout proof. [Shared examples](tests/ci-checkout.json) also exercise [Rust cache measurements](../docs/development/verification.md#hosted-rust-cache-measurements). |
| [openapi/bundle.mjs](openapi/bundle.mjs) | Temporary bundle generation, comparison and explicit replacement |
| [openapi/ignore-policy.mjs](openapi/ignore-policy.mjs) | Exact lint exclusions |
| [openapi/layout.mjs](openapi/layout.mjs) | Contract layout and path checks |
| [openapi/opaque-types.mjs](openapi/opaque-types.mjs) | Opaque type rules |
| [openapi/redocly-plugin.mjs](openapi/redocly-plugin.mjs) | Plugin loaded by Redocly configuration |
| [openapi/tool.mjs](openapi/tool.mjs) | Pinned CLI resolution and invocation |
| [openapi/traversal.mjs](openapi/traversal.mjs) | Contract traversal |
| [images/authorization.mjs](images/authorization.mjs) | Maintainer and tested revision checks |
| [images/compose.mjs](images/compose.mjs) | Compose qualification |
| [images/failure.mjs](images/failure.mjs) | Image failure classification |
| [images/inventory.mjs](images/inventory.mjs) | Image inventory checks |
| [images/locale-proof.mjs](images/locale-proof.mjs) | Check OCI layers and runtime binaries for the glibc locale assessment |
| [images/oci.mjs](images/oci.mjs) | OCI artifact validation |
| [images/policy.mjs](images/policy.mjs) | Shared image policy |
| [images/postgres-tls.mjs](images/postgres-tls.mjs) | Database TLS setup |
| [images/process.mjs](images/process.mjs) | Process and Docker invocation |
| [images/publication.mjs](images/publication.mjs) | Registry publication and verification |
| [images/resources.mjs](images/resources.mjs) | Docker resource ownership and cleanup |
| [images/runtime.mjs](images/runtime.mjs) | Runtime checks |
| [images/check-health.mjs](images/check-health.mjs) | Run node scripts/images/check-health.mjs to probe upstream readiness. |
| [images/health.mjs](images/health.mjs) | Evaluate publisher, feed and scanner timestamps for recovery. |
| [images/recovery.mjs](images/recovery.mjs) | Check stale-only Compose job evidence and verify the current reviewed PR head. |
| [images/retry-health.mjs](images/retry-health.mjs) | Run node scripts/images/retry-health.mjs for read-only retry eligibility. |
| [images/grype.mjs](images/grype.mjs) | Collect independent Grype evidence without granting release authority. |
| [images/comparison.mjs](images/comparison.mjs) | Compare the two Debian inventories and vulnerability evidence without a fallback. |
| [images/applicability.mjs](images/applicability.mjs) | Assess five Grype matches against reviewed OCI content without release authority. |
| [images/coverage.mjs](images/coverage.mjs) | Check Debian and Cargo package coverage and run offline image secret detection. |
| [images/decision.mjs](images/decision.mjs) | Enforce independent scanner evidence and allow proven Trivy expiry only in development. |
| [images/scan.mjs](images/scan.mjs) | Image scan handling |
| [images/source.mjs](images/source.mjs) | Source checks |
| [images/transport.mjs](images/transport.mjs) | Image export and round trip |
| [images/vex.mjs](images/vex.mjs) | Issue and verify the image-specific CVE-2026-146838 decision |
| [images/workflow-policy.mjs](images/workflow-policy.mjs) | Release workflow checks |
| [images/tests/fixtures.mjs](images/tests/fixtures.mjs) | Shared image test fixtures |

## Regression tests

Run individual `.mjs` tests with `node --test scripts/PATH` or use the suites
shown below.

| File | Runner or suite |
|---|---|
| [images/tests/artifact.test.mjs](images/tests/artifact.test.mjs) | `pnpm test:images` |
| [images/tests/authorization.test.mjs](images/tests/authorization.test.mjs) | `pnpm test:images` |
| [images/tests/cache.test.mjs](images/tests/cache.test.mjs) | `pnpm test:images` |
| [images/tests/context.test.mjs](images/tests/context.test.mjs) | `pnpm test:images` |
| [images/tests/policy.test.mjs](images/tests/policy.test.mjs) | `pnpm test:images` |
| [images/tests/privacy.test.mjs](images/tests/privacy.test.mjs) | `pnpm test:images` |
| [images/tests/process.test.mjs](images/tests/process.test.mjs) | `pnpm test:images` |
| [images/tests/publication.test.mjs](images/tests/publication.test.mjs) | `pnpm test:images` |
| [images/tests/rehearsal.mjs](images/tests/rehearsal.mjs) | [Local publication comparison](../docs/operations/image-publication.md#rehearse-verification-offline) with a cached Skopeo image and Rust example |
| [images/tests/runtime-transfer.test.mjs](images/tests/runtime-transfer.test.mjs) | `pnpm test:images` |
| [images/tests/health.test.mjs](images/tests/health.test.mjs) | Exercise database outage and recovery decisions with pnpm test:images. |
| [images/tests/recovery.test.mjs](images/tests/recovery.test.mjs) | Check current head, dependency and failure restrictions with pnpm test:images. |
| [images/tests/grype.test.mjs](images/tests/grype.test.mjs) | Verify advisory database and image binding and privacy with pnpm test:images. |
| [images/tests/comparison.test.mjs](images/tests/comparison.test.mjs) | Check cross-scanner agreement, discrepancies and incomplete evidence with pnpm test:images. |
| [images/tests/applicability.test.mjs](images/tests/applicability.test.mjs) | Verify advisory expiry, package identity and runtime drift with pnpm test:images. |
| [images/tests/coverage.test.mjs](images/tests/coverage.test.mjs) | Reject incomplete package inventories and invalid image secret results with pnpm test:images. |
| [images/tests/decision.test.mjs](images/tests/decision.test.mjs) | Exercise dual scanner failures and fallback restrictions with pnpm test:images. |
| [images/tests/scan.test.mjs](images/tests/scan.test.mjs) | `pnpm test:images` |
| [images/tests/vex.test.mjs](images/tests/vex.test.mjs) | Exercise VEX and runtime verification with `pnpm test:images` |
| [tests/install-gitleaks.test.mjs](tests/install-gitleaks.test.mjs) | `node --test scripts/tests/install-gitleaks.test.mjs` on Linux with tar and gzip. See [bootstrap qualification](../docs/development/harness-protection.md#why-gitleaks-installation-stays-independent). |
| [openapi/tests/bundle.test.mjs](openapi/tests/bundle.test.mjs) | `pnpm test:openapi` |
| [openapi/tests/cli.test.mjs](openapi/tests/cli.test.mjs) | `pnpm test:openapi` |
| [openapi/tests/layout.test.mjs](openapi/tests/layout.test.mjs) | `pnpm test:openapi` |
