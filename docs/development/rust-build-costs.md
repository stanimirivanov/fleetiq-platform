# Rust build and tool setup costs

## TL;DR

[Issue #659](https://github.com/stanimirivanov/fleetiq-platform/issues/659)
compares the [CI profiles](verification.md#rust-build-profiles) with Cargo
defaults at `993bca9` on x86_64 Linux with 20 logical CPUs and Rust 1.100.1.
Keep the existing SQLx CLI install. The local samples exclude network time.
[Hosted cache measurements](verification.md#hosted-rust-cache-measurements)
are needed to quantify runner and transfer costs.

## SQLx CLI setup

Run the following command with a fresh install root and empty target per pass,
using a populated registry. Compare the current install (A) with
`CARGO_PROFILE_DEV_DEBUG=0` scoped to the install (B), in A/B/B/A order.

```bash
dir=$(mktemp -d)
CARGO_TARGET_DIR="$dir/target" /usr/bin/time -f '%e %U %S' \
  cargo install sqlx-cli --version 0.9.0 --locked --debug \
  --no-default-features --features rustls,postgres --offline --root "$dir"
du -sb "$dir/bin" "$dir/target"
```

| Setup | Wall s | CPU s (user + system) | Installed bin bytes | Build target bytes |
| --- | --- | --- | ---: | ---: |
| A | 11.34, 11.92 | 94.89, 100.86 | 182,491,768 | 693,453,646 |
| B | 11.25, 12.21 | 81.48, 88.71 | 38,850,568 | 404,791,148 |

B reduced CPU and disk use but mean wall time rose from 11.63 to 11.73 s.
Each install compiled 177 packages and warned about the same five yanked
transitive versions. The SQLx CLI archive SHA-256 matched the local crates.io
index and the extracted lock matched the archive. Cargo install records
confirmed 0.9.0, disabled defaults and the postgres and rustls features.
Both binaries reported 0.9.0 and each binary's SHA-256 repeated within its arm.

Both installs passed online `cargo sqlx prepare --check --workspace -- --all-targets --all-features`
on PostgreSQL 18.6 with 59 migrations installed and all 829 query metadata
files unchanged. The second check reused the first check's build target,
so these checks establish compatibility only.

## Application compilation and execution

Use a fresh `git archive` and empty target per pass, an offline populated
Cargo registry, and `-D warnings` in both `RUSTFLAGS` and `RUSTDOCFLAGS`.
Select the same four packages throughout with `--all-features --locked`
and `-p` for each of `fleetiq-domain`, `fleetiq-history`, `fleetiq-ingestion`
and `fleetiq-protocol-sdk`. Run normal defaults, normal line tables,
isolated line tables, then isolated defaults. In isolation remove `harness/`
from the copy, set `CARGO_INCREMENTAL=0` and start with
`SQLX_OFFLINE=true cargo build`. Use the profile settings linked above only
for the line table passes.

Time `cargo test --no-run` twice, then `cargo nextest run --profile ci`
and `cargo test --doc`. The repeat uses the same local build directory.
Nextest 0.9.145 reports execution time separately from compilation.
Times are seconds. Sizes are decimal MB after doctests, before failure probes.
The binary column sums the 11 linked test executables. Dependency size
approximates cache impact using non-workspace files under `target/debug/build`
in this Cargo layout. Isolation restored no cache.

| Environment | dev build | test build | repeat | Nextest wall / execution | docs | target MB | 11 binaries MB | dependency MB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Normal default | — | 13.09 | 0.12 | 0.54 / 0.154 | 0.96 | 1111.3 | 291.8 | 656.4 |
| Normal reduced | — | 11.14 | 0.09 | 0.47 / 0.130 | 0.86 | 738.8 | 162.5 | 452.0 |
| Isolated default | 3.00 | 12.06 | 0.11 | 0.51 / 0.114 | 0.92 | 1014.8 | 287.9 | 707.6 |
| Isolated reduced | 3.01 | 10.40 | 0.11 | 0.46 / 0.105 | 0.89 | 678.9 | 161.6 | 502.8 |

Each pass ran 161 Nextest tests with no skips and nine doctests including
five compile-fail examples. Cold test compilation fell from 13.09 to 11.14 s.
Combined isolated build time fell from 15.06 to 13.41 s, with little change
in the initial dev build. A single pair per environment cannot establish
a full-workspace speedup or a change in execution time.

## Failure controls and rollback

After each clean pass, add two tests to a disposable copy under
`crates/domain/tests/diagnostic659.rs`. Call a non-inlined helper containing
`debug_assert!(std::hint::black_box(false), "diagnostic659")` from the first.
Execute `let _ = std::hint::black_box(u8::MAX) + 1;` in the second.

```bash
RUST_BACKTRACE=1 cargo test -p fleetiq-domain --locked --all-features --test diagnostic659
```

All four runs exited 101 with both failures. The helper and caller frames
retained file, line and column. The overflow reported its source location
and "attempt to add with overflow". Keep line tables for CI. If diagnostics,
failure detection or isolation regress, or hosted timings show a slowdown,
revert the profile settings and their policy test, regenerate CI with
`cargo xtask verify --write-ci` and rerun both application groups.
