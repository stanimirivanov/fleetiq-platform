# PostgreSQL fixture costs and test scheduling

## TL;DR

Keep the [reviewed Nextest policy](../../.config/nextest.toml). The scheduling experiment
below is local evidence for [#657](https://github.com/stanimirivanov/fleetiq-platform/issues/657)
on `8d88ffd`. It changes no acceptance command, test, mutation control or CI gate.
The [template pilot](#migrated-template-pilot) reduced setup costs across
repeated batches. Keep it opt-in pending broader evidence.

## Fixture phases

Use the [local setup](README.md#local-setup) with the default disposable
PostgreSQL 18.6 instance, migrated and otherwise idle. From the repository root
with its default local `DATABASE_URL` exported, run the following command.
Keep other test runs and builds off the host during sampling.

```bash
CARGO_PROFILE_TEST_DEBUG=0 SQLX_OFFLINE=true python3 scripts/measure-postgres-fixtures.py
```

The [probe](../../scripts/measure-postgres-fixtures.py) instruments a temporary
`git archive HEAD` using Python 3 and tar. Offline mode uses checked-in SQLx
query metadata during compilation. Both tests still execute against PostgreSQL.
Each runs five times, one process at a time. The probe replaces the SQLx test
attribute in the copy with the equivalent SQLx 0.9.1 lifecycle on a current-thread
Tokio runtime. Review that lifecycle when upgrading SQLx. Each sample has a
fresh database. Assertion, migration, pool-close and database-drop errors fail
the probe. Use only a disposable instance since a failed test can retain its
database for diagnosis.

The CSV reports monotonic elapsed microseconds inside the test, excluding build
and process startup. Creation includes SQLx bookkeeping and stale-name cleanup.
Migration includes connecting, applying the entire embedded chain and closing
the migration connection. Setup opens the pool and either seeds an operator and
three tenants or corrupts a migration checksum. The body runs both pagination
queries and their assertions or checks liveness and readiness through the router.
Cleanup closes the pool and drops the database.

| Fixture, five passes each | Create ms | Migrate ms | Setup ms | Body ms | Cleanup ms | Total ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| [Tenant pagination](../../crates/postgres/tests/tenant_catalog.rs) | 113.5 | 1,092.8 | 150.0 | 8.1 | 136.8 | 1,480.1 |
| [Readiness after drift](../../crates/server/tests/health.rs) | 116.7 | 1,336.7 | 54.7 | 63.1 | 126.2 | 1,707.4 |

Columns are independent medians. Across all five samples, migration consumed
74% and 78% of total elapsed time respectively. A separate template-cloning
pilot is warranted for fully migrated fixtures. Compare clone cost and contention
against fresh migrations, key templates to the exact migration chain and prove
per-test isolation, cleanup and concurrent safety. Keep migration, bootstrap and
partial-schema tests on fresh databases. No template or shared state is enabled.

## Scheduling experiment

Use unchanged `8d88ffde9439d31ad140bf01e3b4c8ebc5940db3`, Linux x86_64,
i7-12800H (20 logical CPUs, 30.6 GiB RAM), Rust 1.100.1, Nextest 0.9.145,
and migrated local Compose PostgreSQL 18.6 (100 connections). Compare the
original clone with a separately compiled `git archive HEAD -- . ':(exclude)harness'`
using a fresh target and `CARGO_INCREMENTAL=0`. Both use
`CARGO_PROFILE_TEST_DEBUG=0`. Build before timing with
`cargo nextest list --all-features --locked -p fleetiq-postgres -p fleetiq-server --profile ci --message-format json`.
Save binaries-only and Cargo metadata for reuse by list, show-config and run.
Exclude compilation and listing by reading Nextest summary seconds.

A uses the checked-in policy. B uses a scratch copy via `--config-file`
with a new four-slot group for 40 audited in-memory tests only. At this
revision take the directly annotated `#[test]` and `#[tokio::test]` functions in
`crates/postgres/src/action_codec.rs` (3), `crates/server/src/{command,config}.rs`
(4+5) and `crates/server/src/{protected_asset,protected_device,protected_relationship,protected_signal_binding}/tests.rs`
(10+4+7+7). These use value conversion, CLI/config parsing, in-process
routers, doubles and embedded examples. Freeze the resulting literal
`binary_id(=<package>) & test(=<module>::tests::<name>)` pairs as a union
before the broad PostgreSQL override and after the exclusive overrides.
Never infer future exemptions from modules or annotations. The remaining
adapter tests inherit four database slots. Leave the eight global slots,
two exclusive measurements, Wasmtime and archive caps and zero retries unchanged.

Time that union plus both complete `actor_catalog` and `asset_repository`
PostgreSQL binaries (2+6 cases) and the four SQLx-backed server cases matched
by `binary_id(=fleetiq-server) & test(/^protected_(asset|relationship|signal_binding|device)::tests::configured_/)`.
The deliberately pure-heavy slice gives separation a chance to help.
Use the same filter with `cargo nextest run --profile ci -E` for both policies.
No change to the full gate. Each SQLx fixture still uses its own database.

Sample only the Compose database container's cgroup v2 `memory.current`
(including cache) and `cpu.stat` `usage_usec` deltas every 100 ms. Report
CPU cores as CPU seconds per elapsed second. From one persistent psql
session use `\watch 0.05` on `pg_stat_activity` client backends excluding
`pg_backend_pid()`, counting sessions and `wait_event_type` Lock, LWLock and
IO separately. Sampled maxima can miss shorter bursts. No competing
suite or fixture probe during the timed comparison.

Both environments and policies had the same complete adapter inventory,
333 PostgreSQL tests (3 ignored) and 447 server tests (4 ignored). Compare
sorted (binary ID, test name, ignored) triples from list JSON.
`cargo nextest show-config test-groups --profile ci` showed A with all
773 runnable cases under postgres and B with 733 there plus 40 under pure.
The 52 timed names also matched between policies and environments.
The coverage comparison used the test inventory, ignored status and selected
test names. We did not compare code coverage.

Run order was ABBAAB in the clone and BAABBA without harness. Throughput
is 52 divided by median seconds. The final four columns are maxima across
each row's three trials. Wait columns count simultaneous clients.

| Tree | Policy | Seconds | Tests/s | Clients | MiB | Cores | Lock/LWLock/IO |
|:--|:--|:--|--:|--:|--:|--:|:--|
| Normal | A | 6.414, 5.811, 5.957 | 8.73 | 8 | 241.9 | 3.84 | 1/3/3 |
| Normal | B | 6.164, 5.783, 5.386 | 8.99 | 8 | 234.7 | 4.19 | 0/3/3 |
| Without harness | A | 5.944, 5.940, 5.835 | 8.75 | 8 | 237.6 | 3.49 | 1/3/3 |
| Without harness | B | 5.701, 5.571, 5.794 | 9.12 | 8 | 234.2 | 3.53 | 3/3/2 |

All 624 timed executions passed with the same 52 names each run. As a
separate failure control, unset `DATABASE_URL` and select only
`fleetiq-postgres::actor_catalog` test `entries_reconstruct_active_and_deactivated_state`
and `fleetiq-server` test `command::tests::unknown_and_additional_arguments_are_rejected`.
All four combinations returned 100, reporting the expected missing URL
failure and one pass.

**Keep A.** The median savings of 174 ms (2.9%) and 239 ms (4.0%) are
promising on this pure-heavy sample. Normal timings overlap, sampled CPU
peaks rose in both trees and the isolated candidate reached three Lock
waiters. Three trials on 52 cases do not establish a repeatable full-gate
gain. Discard the scratch override and retain the current resource policy.

## Migrated template pilot

The [#658 pilot](https://github.com/stanimirivanov/fleetiq-platform/issues/658)
uses the two fixtures above because migration dominated both. Use the same
idle disposable Compose instance and exported URL, with PostgreSQL 18.6
`psql` and `pg_dump` on PATH. From the repository root run

```bash
CARGO_PROFILE_TEST_DEBUG=0 SQLX_OFFLINE=true python3 scripts/pilot-postgres-templates.py
```

The [pilot](../../scripts/pilot-postgres-templates.py) builds dedicated
targets in an archive of HEAD. It replaces only the selected SQLx attributes
with wrappers that call the original functions, including all assertions.
SQLx 0.9.1's test context creates a database itself and has no template hook.
Both arms therefore use the same external supervisor instead of SQLx's
name registry. Each process opens a five-connection pool with one-second
idle timeout, without a shared parent pool. Fresh cases and the job's single
template run the exact archived `MIGRATOR` on a direct connection and close
it. No template survives for reuse across revisions. All template readers
disconnect before cloning. Each case has a private database.

### Parity and cleanup

Before timing, compare a separate fresh migration, the template and two
clones. Compare full dumps with a common per-run restrict key, retaining
schema, object owners, grants, sequences and all fixture rows including
the backfill checkpoint. Compare the ledger separately by ordered version,
description, success and checksum, excluding installation time and duration.
Check database owner, ACL, locale, encoding, connection limit, role settings
and extension schema, owner and version explicitly. Database grants and
settings can be lost when cloning. The two cases must produce three tenants
and one actor only in pagination, and a damaged checksum only in health.
Both changes must disturb the corresponding snapshot. A subsequent clone
must match the pristine fresh database.

Each successful CREATE registers its own DROP in a finally block. The
supervisor defers SIGINT and SIGTERM while children finish, drains workers
before dropping the template and checks each exact name in `pg_database`.
Failures propagate. No wildcard drops or SQLx-wide cleanup. After a hard kill
or lost connection, reconcile the logged CREATE names with the disposable
server, confirm ownership and that workers have exited, then drop only
confirmed leftovers from the maintenance database, template last.

For a failure control, append `--fail-fixture` to the command. Expect a
duplicate tenant (23505) and a nonzero exit. For cancellation, send SIGTERM
to the Python PID when the first `from pilot_` creation line appears and
expect exit 143. Check the names from each log against `pg_database.datname`.

### Timing and decision

Local Linux x86_64 on `7ba8d74`, Rust 1.100.1, SQLx 0.9.1, PostgreSQL
18.6. Each batch alternates the same two fixtures four times. Run fresh
and clone in ABBAAB order at each concurrency. Monotonic wall time covers
eight private databases, process starts, setup, assertions, pool closure,
drops and absence checks. Provisioning is CREATE through migration close
or clone completion, summarized across 24 cases per row. Exclude compilation.
The fresh arm includes a separate migration process, so these numbers
cannot predict the speedup over the ordinary SQLx harness directly.

| Workers | Mode | Eight-case seconds | Median provision ms | Max provision ms |
| ---: | :--- | :--- | ---: | ---: |
| 1 | Fresh | 6.404, 6.383, 6.469 | 653.5 | 708 |
| 1 | Clone | 1.705, 1.683, 1.652 | 62 | 92 |
| 4 | Fresh | 2.305, 2.320, 2.136 | 917.5 | 983 |
| 4 | Clone | 0.652, 0.690, 0.643 | 134.5 | 154 |

All 96 timed executions passed. Template preparation cost 0.679 s,
verification 3.398 s and template removal 0.072 s once per job. Charging
all three to cloning gives 11.174 s for 48 cases across both worker counts,
versus 26.017 s fresh. A single median four-worker batch with those costs
would take 4.801 s versus 2.305 s fresh.
The failure control returned 1 with SQLSTATE 23505 and SIGTERM returned
143. Independent catalog checks found zero remaining databases for the
101 success, four failure and three cancellation names.

**Keep this opt-in.** Cloning paid off across the repeated batches, but
two fixtures do not establish full-suite compatibility or hosted savings.
Keep clean installs, upgrades, permissions, rollback, bootstrap, empty and
partial-schema tests on their existing paths. No change to ordinary test
isolation, mutation controls, thresholds, scheduling or required PR gates.
To stop the experiment, omit the pilot command.
