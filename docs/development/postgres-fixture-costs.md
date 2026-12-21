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
CARGO_PROFILE_TEST_DEBUG=0 cargo xtask measure-postgres-fixtures
```

The [Rust command](../../harness/xtask/src/verification/postgres_fixtures.rs)
requires the exact default Compose URL, pins `PGHOSTADDR` to loopback and
sets `SQLX_OFFLINE=true` for compilation. It runs the current checkout's two
ignored measurement tests serially, five pairs in separate worker processes.
Each worker independently checks the URL and host address. Both ordinary
`#[sqlx::test]` wrappers still run their shared setup and assertions against
real PostgreSQL without the harness. The template pilot calls the same
setup and assertion functions.

The [worker](../../crates/postgres-test-support/src/lib.rs) follows SQLx
0.9.1's `run_test_with_pool` and `setup_test_db` on current-thread Tokio.
Review these internals on upgrade. Each process uses a probe-specific SQLx
test path with its process ID because `test_context` drops any previous
database for that path before creating a fresh one. It runs the embedded
migrator with `run_direct` and uses SQLx's test pool options. After setup or
assertion failure the worker still attempts cleanup. A ten-second pool-close
timeout or a failed `cleanup_test` fails the command and can leave a database.
Use a disposable instance only. Missing, duplicate or invalid samples and
unsuccessful workers fail the pass. Discard partial output on any failure.

Standard output retains the original CSV header and target names.

```text
sample,target,create_us,migrate_us,setup_us,body_us,cleanup_us
```

Each successful pass contributes one `fixture` row for `probe_tenant_catalog`
and one for `probe_health`. Diagnostics go to standard error.
The CSV reports monotonic elapsed microseconds inside the test, excluding build
and process startup. Creation includes SQLx bookkeeping and stale-name cleanup.
Migration includes connecting, applying the entire embedded chain and closing
the migration connection. Setup opens the pool and either seeds an operator and
three tenants or corrupts a migration checksum. The body runs both pagination
queries and their assertions or checks liveness and readiness through the router.
Cleanup closes the pool and drops the database.

Adding the development-only helper changes the lockfile and therefore the
`fleetiq-replay-policy-2` fingerprint from
`0944743e21b627bd4a12f7ce02ccc99cd37967d3053a31669b2cd9917d447cd7`
to `4729df53857e6834fed42db62f33dd467f6944978cd9923ce29fb694fbf81e6f`.
For [upgrade or rollback](../operations/protocol-replay.md#upgrades-and-compatibility),
drain sessions or retain their original image with its matching schema ledger.
Deploy the host and both children together. Replay semantics are unchanged.

### Probe comparison

Before retiring the Python probe in #687, we ran it on `da21b80` and the
Rust candidate on that same base, in that order. Both used the same idle
Compose PostgreSQL 18.6 instance, 59 migrations, Rust 1.100.1, offline SQLx
compilation and test debug level 0. Both returned five serial pairs and left
the database inventory and empty SQLx test ledger unchanged. Independent
medians in microseconds exclude compilation and process startup.

| Probe | Scenario | Create | Migrate | Setup | Body | Cleanup |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Python | Pagination | 68,194 | 605,520 | 62,305 | 3,673 | 75,713 |
| Rust | Pagination | 48,386 | 343,895 | 54,905 | 3,209 | 37,134 |
| Python | Readiness | 58,753 | 590,425 | 27,561 | 28,257 | 67,336 |
| Rust | Readiness | 44,608 | 360,874 | 26,807 | 25,440 | 39,149 |

Migration dominated both. Times were already falling during the Python
runs, so the sequential comparison cannot establish a speedup.

### Original #657 measurements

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
uses the two fixtures above because migration dominated both. On Unix, use
the same idle disposable Compose instance and exported URL, with PostgreSQL
18.6 `psql` and `pg_dump` on PATH. From the repository root run

```bash
CARGO_PROFILE_TEST_DEBUG=0 cargo xtask pilot-postgres-templates
```

The [Rust supervisor](../../harness/xtask/src/verification/postgres_fixtures/pilot.rs)
builds the current checkout's two ordinary integration targets once with
`--locked --all-features` and offline SQLx compilation. It invokes only the
exact ignored pilot tests. No source is generated or rewritten. Each worker
checks the disposable Compose URL, loopback host address and private database
name. The supervisor clears inherited `PG*` variables for its children and
pins both `PGHOST` and `PGHOSTADDR` to loopback.
SQLx 0.9.1's test context creates a database itself and has no template hook.
Both arms therefore use the same external supervisor instead of SQLx's
name registry. Each process opens a five-connection pool with one-second
idle timeout, without a shared parent pool. Fresh cases and the job's single
template run the same embedded `MIGRATOR` on a direct connection and close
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

Each acknowledged CREATE owns an exact DROP, including on failure. The
supervisor defers SIGINT and SIGTERM during CREATE and cleanup. Other
children are cancellable. Cargo has a 30-minute deadline and each worker
or PostgreSQL command has two minutes. On timeout or cancellation the
supervisor kills the affected process group and reaps its leader before
cleanup. It drains workers before dropping the template and checks each
exact name in `pg_database`. Failures propagate. No wildcard drops or
SQLx-wide cleanup. After a hard kill, CREATE timeout or lost connection,
reconcile the logged CREATE names with the disposable
server, confirm ownership and that workers have exited, then drop only
confirmed leftovers from the maintenance database, template last.

For a failure control, append `--fail-fixture` to the command. Expect a
duplicate tenant (23505) and a nonzero exit. For cancellation, send SIGTERM
to the reported `supervisor_pid` when the first `from pilot_` creation line
appears and expect exit 143 (SIGINT gives 130). Check the names from each
log against `pg_database.datname`.

### Reading the report

`prepare_s`, `verify_s` and `teardown_s` cover template creation and migration,
the complete parity and isolation exercise, and final template removal.
Each batch reports wall-clock `elapsed` and eight values per phase in case
order (pagination then readiness, repeated four times). `provision_s` covers
CREATE through migration disconnect or clone completion. `execute_s` includes
worker startup, pool creation, setup, assertions and pool closure. `cleanup_s`
covers DROP and the absence check. Concurrent case durations overlap.
Discard partial results on failure.

### Native comparison for #688

On Linux with PostgreSQL 18.6, Rust 1.100.1 and 59 migrations, the
original Python pilot ran at `7dd6a9b` first, followed by the Rust candidate
on that base before child timeouts were added. Both passed parity and all
96 timed executions. Each run created
101 distinct databases and left none of those names in the catalog.
Compilation was excluded. Sequential local runs cannot establish a speedup.

| Pilot | Prepare s | Parity s | Template teardown s |
| --- | ---: | ---: | ---: |
| Python | 0.806 | 3.508 | 0.064 |
| Rust | 0.680 | 3.166 | 0.071 |

Each row covers three eight-case batches in the ABBAAB schedule below.
The last three columns are medians over 24 cases, using millisecond-rounded
samples. Python included execution and cleanup in elapsed time without
reporting those phases separately.

| Pilot | Workers | Mode | Eight-case seconds | Provision ms | Execute ms | Cleanup ms |
| --- | ---: | --- | --- | ---: | ---: | ---: |
| Python | 1 | Fresh | 7.874, 7.190, 6.390 | 699 | — | — |
| Rust | 1 | Fresh | 6.847, 7.005, 6.490 | 649.5 | 70 | 78 |
| Python | 1 | Clone | 2.027, 1.754, 1.682 | 67 | — | — |
| Rust | 1 | Clone | 1.758, 1.930, 1.754 | 72 | 73 | 74 |
| Python | 4 | Fresh | 2.205, 2.034, 2.053 | 856.5 | — | — |
| Rust | 4 | Fresh | 2.376, 2.365, 2.322 | 966 | 85 | 119 |
| Python | 4 | Clone | 0.635, 0.597, 0.693 | 137 | — | — |
| Rust | 4 | Clone | 0.738, 0.745, 0.625 | 146.5 | 83.5 | 111.5 |

Before retiring Python, the Rust pilot also rejected a duplicate tenant
(23505), an unexpected pagination entry, changed seed data in a clone and
a changed migration checksum on recloning. SIGINT and SIGTERM during CREATE
returned 130 and 143 respectively. Independent catalog checks found none of
the logged database names after each failure or interruption.

A repeat with bounded child processes passed parity and all 96 timed
executions at one and four workers. All 101 database names were absent
afterward. Preparation took 1.257 s, verification 6.039 s and teardown
0.210 s. Fresh batches totaled 80.814 s and cloning including those job
costs took 24.064 s. Application isolation ran concurrently on the same
host with a separate database. Use this repeat for correctness only.

### Original #658 timing and decision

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
