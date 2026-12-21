# Development guide

## TL;DR

- Use the pinned Rust toolchain and repository-owned commands.
- Run `cargo xtask repository` and `cargo xtask architecture` for immediate,
  database-independent structural feedback.
- Run the [dependency checks](dependency-management.md) before the
  database-backed Rust gate when reviewing a dependency or handing off a PR.
- Run PostgreSQL for SQLx-checked queries and the complete Rust acceptance
  gate.
- Use the [coding harness](harness.md) to select the applicable feedback tier
  and the [verification runner](verification.md) for explicit scope and safe
  passed/failed/not-run evidence.

## Local setup

Start the complete local stack from the repository root:

```bash
export FLEETIQ_POSTGRES_PORT="55432"
export FLEETIQ_HTTP_PORT="58080"
docker compose -f deploy/local/compose.yaml up --build --wait
curl --fail --head "http://127.0.0.1:${FLEETIQ_HTTP_PORT}/health/ready"
```

When running Rust processes on the host, start PostgreSQL by itself:

```bash
docker compose -f deploy/local/compose.yaml up -d postgres
export DATABASE_URL="postgres://fleetiq:fleetiq-local-only@127.0.0.1:${FLEETIQ_POSTGRES_PORT}/fleetiq"
cargo install sqlx-cli --version 0.9.0 --locked --no-default-features --features rustls,postgres
sqlx migrate run --source migrations
export FLEETIQ_BIND_ADDRESS="127.0.0.1:8080"
cargo run -p fleetiq-server
```

Rust 1.100.1, `rustfmt`, and Clippy are selected by `rust-toolchain.toml`.
PostgreSQL 18.6 is the supported development and CI version. The local database
is disposable; do not reuse its credentials outside local development.

Compose publishes PostgreSQL on `127.0.0.1:55432` and the backend on
`127.0.0.1:58080` by default. Choose other free host ports before starting the
project when required:

```bash
export FLEETIQ_POSTGRES_PORT="55433"
export FLEETIQ_HTTP_PORT="58081"
```

Use the PostgreSQL value in host-side `DATABASE_URL`. Changing host ports does
not modify the database volume or container-side configuration.
`FLEETIQ_DATABASE_URL` may override the backend container's complete connection
string when a developer intentionally targets another database on the Compose
network.

Use `127.0.0.1` in host-side `DATABASE_URL` to match the published IPv4 port.

Production deployments must select `serve --check-schema` after an explicit
`migrate` process with separate credentials. See [runtime and migrations](../operations/runtime-and-migrations.md).

The development server requires `DATABASE_URL`, applies the embedded migration chain before
binding its listener, and defaults `FLEETIQ_BIND_ADDRESS` to
`127.0.0.1:8080`. Explicitly running migrations remains useful for SQLx
compilation and database inspection; applying them again at server startup is
safe and idempotent.

The protected asset, communication-device, asset-type, property,
relationship-type, exact relationship-revision, exact signal-binding-revision,
bounded asset-relationship snapshot, and bounded source-binding snapshot
queries support the configured workload bearer or provider-neutral OIDC browser
sessions. The [browser identity procedure](../operations/browser-identity.md)
defines the five optional OIDC settings, same-origin HTTPS, and session behavior.
Workload mode requires all three HTTP bearer identity variables, a provisioned actor,
and a current tenant `metadata.read` grant. See the
[protected asset query procedure](../operations/asset-query.md),
[device query procedure](../operations/device-query.md),
[asset-type query procedure](../operations/asset-type-query.md),
[property query procedure](../operations/property-query.md),
[relationship-type query procedure](../operations/relationship-type-query.md),
[relationship revision query procedure](../operations/relationship-revision-query.md),
[signal-binding revision query procedure](../operations/signal-binding-revision-query.md),
[asset relationship snapshot procedure](../operations/asset-relationship-snapshot.md),
and [signal-binding snapshot procedure](../operations/signal-binding-snapshot.md)
for their configuration and HTTP contracts. The default Compose stack does not
configure that credential, so it exposes only discovery and health until
explicitly configured.

The backend image builds with committed `.sqlx` query descriptions and
`SQLX_OFFLINE=true`; image builds therefore do not receive database credentials
or require access to a running database. After changing a checked query or
migration, regenerate and commit the metadata against the fully migrated
supported PostgreSQL version:

```bash
cargo sqlx prepare --workspace -- --all-targets --all-features
```

## History and secret protection

Install the reviewed detector once, fetch trusted remote history, and use the
[harness protection guide](harness-protection.md) for the exact scan scope, base
selection, and safe correction workflow:

```bash
git fetch origin
node scripts/install-gitleaks.mjs
cargo xtask migrations --base origin/main
cargo xtask secrets --base origin/main
cargo xtask secrets --fixtures
```

These checks require Git history and the pinned scanner, with no PostgreSQL.
They are part of the canonical acceptance gate; missing prerequisites are never
a pass.

## Quality gate

Start with the fast structural checks:

```bash
cargo xtask repository
cargo xtask architecture
```

Install the [SQL formatter](harness.md#sql-formatting) with
`cargo xtask install-pgformatter`, then run the database-backed Rust gate from
[CONTRIBUTING.md](../../CONTRIBUTING.md#verification). The
[verification runner](verification.md) coordinates that acceptance
gate and writes fresh metadata-only reports. Focused groups do not replace the
full gate. Its Rust commands include:

```bash
cargo fmt --all --check
cargo xtask verify --group sql-style
cargo sqlx prepare --check --workspace -- --all-targets --all-features
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked
cargo doc --workspace --no-deps --locked
```

SQLx macros connect to `DATABASE_URL` during compilation. Apply every migration
before running SQLx preparation, Clippy, tests, or documentation builds that
compile checked queries. Unset `SQLX_OFFLINE` for online acceptance; cached image
builds and online verification have different purposes.

The repository and architecture commands need no database. The repository
command validates mechanical documentation and template policy. The
architecture command compares Cargo's workspace metadata with the reviewed
direct dependency policy.

Supply-chain checks use pinned CLI tools and no PostgreSQL. See the
[dependency management guide](dependency-management.md) for installation,
policy, and advisory-data requirements.

## Guides

- [Engineering standards](engineering-standards.md)
- [Platform testing standard](testing-standard.md)
- [Model-based testing research and implementation results](model-based-testing-research.md)
- [MQTT device ingestion research and proposed architecture](mqtt-ingestion-research.md)
- [Durable replay lease fencing design](plans/durable-replay-lease-fencing-model.md)
- [Coding harness and feedback tiers](harness.md)
- [Reproducible verification and safe evidence](verification.md)
- [Published history and secret protection](harness-protection.md)
- [Harness hardening execution plan](plans/harness-hardening.md)
- [Dependency management and supply-chain gate](dependency-management.md)
- [SQL migration criteria](sql-migrations.md)
- [Current implementation state](current-state.md)
- [Browser-safe semantic metadata UI plan](plans/browser-semantic-metadata-ui.md)
- [Contributor workflow](../../CONTRIBUTING.md)
- [Architecture decisions](../adr/README.md)

Crates use `//!` module documentation as their overview. Add a nearby README
when a crate needs independent setup, runtime configuration, deployment,
publication, or an external package-author workflow.

The [operator tenant discovery plan](plans/operator-tenant-discovery.md) records
the M02 current-access API slice and its verification boundaries.

[Platform-access HTTP slice](plans/platform-access-administration-http.md) records the next M02 administration delivery and verification.

[Tenant administration HTTP slice](plans/tenant-administration-http.md) records the M02 provisioning/lifecycle delivery and verification.

The [parallel Rust verification plan](plans/parallel-rust-verification.md) records
bounded Nextest scheduling, complete-suite equivalence and trusted-main build caching.

[Tenant-access HTTP slice](plans/tenant-access-administration-http.md) records the M02 tenant grant delivery and verification.

The [approved M02–M04 sequence](plans/m02-m04-delivery.md) records the cross-repository PR numbering. The [definition publication slice](plans/semantic-definition-publication.md) implements original PR 8.
