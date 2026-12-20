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

Contributors and CI use these **harness** installers before their respective
checks. They need public HTTPS, verify pinned archives before use and fail on
download, checksum, extraction or version errors. Neither has a standalone
installer suite.

| File | Command and prerequisites | Effect and verification |
|---|---|---|
| [install-gitleaks.mjs](install-gitleaks.mjs) | `node scripts/install-gitleaks.mjs` on Linux x64 or arm64 with tar | Installs the independent scanner in `target/tools/gitleaks`. The [secret sensor](../docs/development/harness-protection.md) probes its version and `cargo xtask secrets --fixtures` checks detection. |
| [install-pgformatter.sh](install-pgformatter.sh) | `bash scripts/install-pgformatter.sh` with curl, sha256sum, tar and Perl | Installs selected Perl files in `target/tools/pgformatter` for native SQL formatting. [SQL style](../docs/development/harness.md#sql-formatting) checks the version. Harness CI tests check setup order. |

## Check contracts and models

These **harness** commands run in CI and locally. The package declares
Node ≥22.12.0. The `cargo xtask verify --group openapi` check requires
Node 24, Git and pnpm 12.5.1. Install the native Redocly plugin dependencies
with `pnpm install --frozen-lockfile`. The check calls `pnpm check:openapi`, which runs
`pnpm test:openapi` before lint and bundle verification. Only an explicit
`pnpm bundle:openapi` regenerates the committed JSON.

| File | Caller and inputs | Evidence and rejection |
|---|---|---|
| [lint-openapi-layout.mjs](lint-openapi-layout.mjs) | `pnpm lint:openapi` runs this Node wrapper on modular YAML and Redocly configuration | Lint diagnostics reject invalid layout, references and ignore policy. See layout tests below. |
| [check-openapi.mjs](check-openapi.mjs) | `pnpm check:openapi` runs this Node wrapper on the same contract and committed bundle | Builds a temporary bundle and fails on conflicts or byte drift. See bundle tests below. |
| [check-fizzbee.mjs](check-fizzbee.mjs) | `cargo xtask verify --group fizzbee` requires Linux x64, Node 24, GNU tar, Python 3 and [a public or offline archive](../docs/development/verification.md#fizzbee-prerequisites-and-offline-setup) | Runs the independent pinned checker on temporary copies of acknowledgement and replay fencing models. Rejects checksum errors, failed safety checks, incomplete exploration or missing witnesses. Evidence fixtures run first. |

## Measure or evaluate a change

These are opt-in. Keep full application and isolation gates, regression
examples, mutation scope and thresholds intact. For both PostgreSQL probes
follow [fixture costs](../docs/development/postgres-fixture-costs.md). Use
Python 3, Git, tar, Rust, offline SQLx compilation and the default disposable
PostgreSQL 18.6 `DATABASE_URL`. Each instruments a temporary archive of HEAD
and runs the original pagination and readiness assertions as its test.

| File | Caller, class and reason | Effects, checks and exit criterion |
|---|---|---|
| [measure-postgres-fixtures.py](measure-postgres-fixtures.py) | Harness. Run `python3 scripts/measure-postgres-fixtures.py` manually to time SQLx phases without modifying installed dependencies. | Five serial runs per case create and drop databases and emit CSV microseconds. A failed assertion or cleanup fails the probe and can leave a database. Retire when Rust measures the same phases with both assertions intact. |
| [pilot-postgres-templates.py](pilot-postgres-templates.py) | Harness. Run `python3 scripts/pilot-postgres-templates.py` manually with psql and pg_dump to supervise fresh migrations and private clones. | Reports timings and drops created databases. Reject dump, ledger, isolation or cleanup differences. Exercise `--fail-fixture` and SIGTERM. End the pilot after a migration strategy decision backed by parity, leakage, cleanup and repeated timing evidence. |
| [application-shards.py](application-shards.py) | Harness. Manual CI uses `python3 scripts/application-shards.py` or `cargo xtask app-isolation shards` with `build`, `run` and `verify` to compare Nextest archive partitions. | [Application](../docs/development/verification.md#application-shard-pilot) and [isolation](../docs/development/verification.md#application-isolation-shard-pilot) require Python ≥3.11, Git, the pinned Rust and Nextest versions, GNU tar, zstd, clean targets, disposable DB access and producer identities. Write archives, digests, Actions outputs and results. Reject mismatched attempts, fixtures, overlaps and incomplete coverage. Retire after the no-go decision once both comparisons remain reproducible with their controls. |
| [measure-rust-cache.mjs](measure-rust-cache.mjs) | Harness. Run [`node scripts/measure-rust-cache.mjs RUN_ID/ATTEMPT …`](../docs/development/verification.md#hosted-rust-cache-measurements) manually with authenticated gh for native Actions job and log reads. | Reports JSON timing, cache and tested revision evidence. Reject missing identity or job data. Retire when equivalent reporting preserves checkout verification shared with publication. |
| [schemathesis-pilot.py](schemathesis-pilot.py) | Operation. HTTP maintainers run the ignored [`schemathesis_admin_pilot`](../contracts/http/README.md) test on Unix with Python ≥3.12 and locked uv dependencies for independent validation. | Rust owns disposable DB access and loopback login. Offline validator reads synthetic JSON on stdin and committed OpenAPI, with a 30-second deadline. Require the valid exchange to pass and missing `next_after` to fail. End when comparative evidence supports adopting or dropping this validator. |

## Qualify grants and release images

| File | Caller, class and reason | Effects and failure controls |
|---|---|---|
| [verify-postgres-runtime-grants.mjs](verify-postgres-runtime-grants.mjs) | Operation. Follow the [historical grant fixture](../docs/operations/postgres-runtime-grants.md) to pipe Node output to psql with pipefail and ON_ERROR_STOP. | Generates SQL from migration and grant inputs. Use only a disposable migrated PostgreSQL 18 database with CREATEROLE administration. Ledger, denial and handoff assertions run inside a rolled-back transaction. Keep as historical qualification pending consumer review. Deployment owns live grants. |
| [images/qualify.mjs](images/qualify.mjs) | Unclassified, under review. PR CI and release both run this Node command. Locally use `pnpm qualify:image` for the same native Docker checks. | Builds one OCI artifact from source, tests transfer, scans and Compose runtime, cleans temporary resources and writes reports under `target/images` plus a directory output. Any failed check blocks publication. No registry login required. |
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
| [ci-checkout.mjs](ci-checkout.mjs) | Checkout proof for cache measurements and release authorization |
| [fizzbee-evidence.mjs](fizzbee-evidence.mjs) | Checker completion and witness validation |
| [openapi/bundle.mjs](openapi/bundle.mjs) | Bundle comparison |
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
| [images/oci.mjs](images/oci.mjs) | OCI artifact validation |
| [images/policy.mjs](images/policy.mjs) | Shared image policy |
| [images/postgres-tls.mjs](images/postgres-tls.mjs) | Database TLS setup |
| [images/process.mjs](images/process.mjs) | Process and Docker invocation |
| [images/publication.mjs](images/publication.mjs) | Registry publication and verification |
| [images/resources.mjs](images/resources.mjs) | Docker resource ownership and cleanup |
| [images/runtime.mjs](images/runtime.mjs) | Runtime checks |
| [images/scan.mjs](images/scan.mjs) | Image scan handling |
| [images/source.mjs](images/source.mjs) | Source checks |
| [images/transport.mjs](images/transport.mjs) | Image export and round trip |
| [images/workflow-policy.mjs](images/workflow-policy.mjs) | Release workflow checks |
| [images/tests/fixtures.mjs](images/tests/fixtures.mjs) | Shared image test fixtures |

## Regression tests

Run individual `.mjs` tests with `node --test scripts/PATH` or use the suites
shown below. The shard tests use Python ≥3.11, Git, the pinned Rust and
Nextest versions, GNU tar and zstd. They use temporary fixtures and need
no database server.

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
| [images/tests/runtime-transfer.test.mjs](images/tests/runtime-transfer.test.mjs) | `pnpm test:images` |
| [images/tests/scan.test.mjs](images/tests/scan.test.mjs) | `pnpm test:images` |
| [tests/fizzbee-evidence.test.mjs](tests/fizzbee-evidence.test.mjs) | `node --test scripts/tests/fizzbee-evidence.test.mjs` |
| [tests/measure-rust-cache.test.mjs](tests/measure-rust-cache.test.mjs) | `node --test scripts/tests/measure-rust-cache.test.mjs` |
| [tests/openapi-bundle.test.mjs](tests/openapi-bundle.test.mjs) | `pnpm test:openapi` |
| [tests/openapi-layout.test.mjs](tests/openapi-layout.test.mjs) | `pnpm test:openapi` |
| [tests/test_application_shards.py](tests/test_application_shards.py) | `python3 scripts/tests/test_application_shards.py` for both archive producers and negative controls |
