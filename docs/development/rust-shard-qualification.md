# Hosted qualification of parallel Rust gates

## TL;DR

**No-go. Keep the full PR gates.** [Issue #662](https://github.com/stanimirivanov/fleetiq-platform/issues/662)
requires a median saving of at least 120 seconds, no p90 regression under
comparable load, at most 20% extra runner time and identical coverage with all
negative controls intact. Across ten pairs the optimistic concurrent estimate
was **267 seconds slower** at the median, p90 rose by 183 seconds and runner
time including warming rose by 62.8%.

## Comparison

The [dispatch measurements](rust-shard-runs.csv) cover 19 December 2026 on
[`604e57c`](https://github.com/stanimirivanov/fleetiq-platform/commit/604e57cb33f4c7e6d51a9f83a4787c4116c1c40a).
Each pair consists of one application and one isolation dispatch, attempt 1.
Within each dispatch the full command and pilot used the same revision and
runner class (Ubuntu 26.04). Pair 1 overlapped main cache warming and missed.
Pair 2 ran alone after warming. Pairs 3–6 and 7–10 formed two bursts of
eight dispatches each, starting within 20 seconds via four refs per burst.
Pairs 2–10 restored exact application cache hits. Isolation and all producers
always started cold. Only one pair measured a cold application control.

Elapsed times in seconds. A negative saving means the candidate was slower.

| Scope | Pairs | Full median | Candidate median | Median paired saving | Full p90 | Candidate p90 |
|:--|--:|--:|--:|--:|--:|--:|
| Application | 10 | 496.5 | 671.5 | −187 | 641 | 806 |
| Isolation | 10 | 588.5 | 909.5 | −305 | 863 | 1,046 |
| Concurrent | 10 | 638 | 909.5 | −267 | 863 | 1,046 |
| Concurrent during bursts | 8 | 638 | 918 | −271.5 | 891 | 1,106 |

The cold pair saved 14 seconds concurrently. The standalone warm pair lost
267 seconds. Even the faster application slices had to absorb a cold build.
Median application test compilation took 178 seconds on producers and 79.5
on full controls. Across both pilots, median slower-slice execution took
215.35 seconds versus 352.04 for the unsplit archive. Archives were about
1.28 GB each. Median upload took 11 seconds, slice download 22 and slice
extraction plus discovery 22.54. Eligible jobs waited 6–234 seconds.

Take elapsed time from run creation, including scheduling, setup, transfers,
publication and cleanup. The candidate runs the producer, then two concurrent
workers, then verification. GitHub waits for the full command and the unsplit
archive control too. Remove only the wait for those two controls by adding
the observed verifier queue after **all** dependencies finished and its entire
job duration to the later slice finish. The verifier still checks the third
receipt. This estimates the changed path under the observed load. The actual
pilot ends after all controls and verification.

For the concurrent estimate, align both dispatches at creation and take the
slower environment on each side per pair. Shared static and release-worker jobs
were absent from dispatches. They remain required and could mask any speedup.
These measurements cannot establish a full PR wall time. Report the median
of paired differences and nearest-rank p90 on the same pairs. Small groups
describe these samples only.

## Runner cost

Sum job durations before billing rounding. Full controls cost 11,655 seconds.
Producers, both slices and verifiers cost 19,628 seconds. The unsplit archive
controls added 9,065 seconds to the experiment alone. The unchanged
[main warm-up](https://github.com/stanimirivanov/fleetiq-platform/actions/runs/50461032985)
missed both caches and took 763 application plus 276 static runner seconds
(`node scripts/measure-rust-cache.mjs 50461032985/1`). Charge those 1,039
seconds once per policy across all ten pairs. Full commands cost 211.57
runner minutes versus 344.45 for the candidate. The actual experiment used
689.78 minutes including both controls and one warm-up.

## Coverage and failure behavior

All 20 dispatches and all 120 participating jobs succeeded (0% failure).
No failed, skipped or cancelled samples were discarded. All full controls
ran 1,288 tests with seven skipped and 35 passing doctests.
For every dispatch, the full log's named Nextest passes matched the runnable
manifest, the unsplit receipt and the disjoint union of two 644-test receipts.
The hosted verifiers also checked both measured fixtures and artifact digests.
All 137-suite inventories, including ignored flags and empty suites, had SHA-256
`4ce841ca0a0a0b3e7975bca661aa36a9d21c673a5362454782b062a3ed193004`
over `json.dumps(manifest["inventory"], sort_keys=True, separators=(",", ":")).encode()`.

The ordinary producer does not run separate application doctests. The full
application command does, so a replacement would still owe that work. The
isolated producer builds committed source without `harness/` using offline
SQLx and runs doctests before archiving. Keep both full commands, static checks
and release-worker verification in **Rust quality**. Mutation scope, thresholds,
regressions and failure handling stay unchanged. The manual dispatches have been retired. No production switch or hosted rollback was needed.

On this revision all eight [archive fixtures](https://github.com/stanimirivanov/fleetiq-platform/blob/1b86a5184b723b9a1d64f31e3662cb81fe52d446/scripts/tests/test_application_shards.py)
passed, including tampered evidence, missing or overlapping coverage, failing
tests and broken isolated doctests. Both verifier modes rejected each missing,
skipped, cancelled or failed predecessor locally (40 cases). A local simulation
of the generated rollup predicate accepted only the all-success case among
256 status combinations. The 38 CI wiring tests and `cargo xtask verify --check-ci`
passed. These controls do not simulate hosted scheduling.

## Scope of the retired controls

[Application #660](https://github.com/stanimirivanov/fleetiq-platform/issues/660)
and [isolation #661](https://github.com/stanimirivanov/fleetiq-platform/issues/661)
used the same two measured fixtures and complete test selection. The
[pre-retirement guide](https://github.com/stanimirivanov/fleetiq-platform/blob/1b86a5184b723b9a1d64f31e3662cb81fe52d446/docs/development/verification.md#local-qualification-and-decision)
also preserves the local revisions, timings, costs, setup and failure observations
for both comparisons. The tables above and the CSV are the paired hosted evidence.

| Original assertions | Where they run now |
|:--|:--|
| Git checkout and index separation, clean tracked sources, no harness or untracked rescue, missing runtime fixture, failing doctest and recovery | The [committed Cargo fixtures](../../harness/xtask/src/verification/isolation/application_tests.rs) use the harness Git boundary and private source tree. The full isolation job still builds, runs Nextest and runs doctests from that tree. |
| Missing, ignored or filtered measurements, both reports, correct schemas and retained diagnostics on failure | Both full runners require [fresh reports](../../harness/xtask/src/verification/measurements.rs). The Cargo fixtures exercise missing, renamed and ignored tests, wrong binaries, stale files, wrong schemas, missing or malformed observations and ignored panics. The [Nextest tests](../../harness/xtask/src/verification/nextest.rs) reject selection overrides, version drift and ambient options. |
| Full locked selection, separate doctests, pinned tools and failure propagation | [Catalogue tests](../../harness/xtask/src/verification/catalogue.rs), [process tests](../../harness/xtask/src/verification/process.rs), [runner tests](../../harness/xtask/src/verification/runner.rs) and both unpartitioned gates. |
| Required jobs, independent PostgreSQL migrations, profile scope, no tolerated failures, rollup and dependency updates | [Generated CI tests](../../harness/xtask/src/verification/ci/tests.rs) check every combination of success, missing, skipped, cancelled and failed results across all four required jobs. |
| Archive-only discovery comparison including duplicate test names across binaries, ignored bits, empty suites, slice counts, overlap, gaps, duplicate passes and exact union | Pinned inventory and isolated archive fixtures below. The full paths have no partitions or archive baseline. |
| Fresh archive targets, fixed scratch symlink rejection, wrong producer or ordinary archive in isolation, revision, attempt, archive, manifest, job, receipt and measurement identities or digests, missing files, no publication after failure, verification without archive bytes | Pinned CLI fixtures below, including tampered evidence with recomputed hashes. |
| Manual guards, worker services and dependencies, digest outputs, debug profiles, download action and verifier predecessor checks | Pinned workflow tests and both five-job matrices below. |

## Hosted reproduction

For the original hosted runs use the pinned [application](https://github.com/stanimirivanov/fleetiq-platform/blob/1b86a5184b723b9a1d64f31e3662cb81fe52d446/docs/development/verification.md#application-shard-pilot) and
[isolation](https://github.com/stanimirivanov/fleetiq-platform/blob/1b86a5184b723b9a1d64f31e3662cb81fe52d446/docs/development/verification.md#application-isolation-shard-pilot) procedures while
logs and receipts are retained. For each `run`, read the Actions attempt and
jobs, check `head_sha` and all six outcomes, and match the producer, run,
attempt and revision in the manifest. Check the verifier and compare its
counts with the full Nextest log, the manifest and all three receipts.

CSV times are seconds. Blank means inapplicable. Timing components overlap
and are already included in the job durations.

- `full`, `build`, `one`, `two`, `archive` and `verify` are job durations for
  the independent control, producer, both slices, unsplit archive control
  and verifier. Each `_q` measures delay from eligibility to start, using
  run creation for roots and latest predecessor completion otherwise.
- `cache` and `restore` use the full control's Rust cache log and restore step.
  `_locked`, `_test` and `_doc` are Cargo profile times within the verification
  or production step for the isolated build, Nextest compilation and doctest
  compilation. Isolation producers compile doctests before the test archive.
  `full_exec` is the Nextest summary duration.
- `archive_s` and `bytes` come from manifest build time and archive size.
  `upload` and `_download` time the archive transfer steps. `_extract`,
  `_exec` and `_passed` use each receipt's extraction plus discovery time,
  execution time and number of passes.

From the repository root, recompute count, baseline and candidate medians,
median saving, both p90s and runner seconds for baseline, candidate and all
jobs before adding the single warmer.

```sh
python3 - docs/development/rust-shard-runs.csv <<'PYTHON'
import csv, math, sys
from statistics import median

def measure(r):
    def elapsed(k):
        return int(r[k + '_q']) + int(r[k])
    candidate = elapsed('build') + max(elapsed('one'), elapsed('two')) + elapsed('verify')
    cost = sum(int(r[k]) for k in ('build', 'one', 'two', 'verify'))
    return elapsed('full'), candidate, int(r['full']), cost, int(r['archive'])

def p90(values):
    return sorted(values)[math.ceil(.9 * len(values)) - 1]

with open(sys.argv[1]) as source:
    rows = list(csv.DictReader(source))
assert len(rows) == len({r['run'] for r in rows}) == 20
assert {int(r['pair']) for r in rows} == set(range(1, 11))
assert all(r['conclusion'] == 'success' and r['one_passed'] == r['two_passed'] == '644'
           and r['archive_passed'] == '1288' for r in rows)
groups = {'app': [], 'iso': [], 'both': [], 'burst': []}
for app, iso in zip(rows[::2], rows[1::2], strict=True):
    assert (app['pilot'], iso['pilot']) == ('app', 'iso')
    assert app['pair'] == iso['pair'] and app['load'] == iso['load']
    assert iso['cache'] == 'off' and app['cache'] == ('miss' if app['pair'] == '1' else 'exact')
    groups['app'].append(measure(app))
    groups['iso'].append(measure(iso))
    full_elapsed, candidate_elapsed, full_cost, candidate_cost, archive_cost = zip(
        groups['app'][-1], groups['iso'][-1]
    )
    both = (
        max(full_elapsed), max(candidate_elapsed),
        sum(full_cost), sum(candidate_cost), sum(archive_cost),
    )
    groups['both'].append(both)
    if app['load'].startswith('burst'):
        groups['burst'].append(both)

for scope, group in groups.items():
    if group:
        full_elapsed, candidate_elapsed, full_cost, candidate_cost, archive_cost = zip(*group)
        print(
            scope, len(full_elapsed), median(full_elapsed), median(candidate_elapsed),
            median(x - y for x, y in zip(full_elapsed, candidate_elapsed)),
            p90(full_elapsed), p90(candidate_elapsed),
            sum(full_cost), sum(candidate_cost),
            sum(full_cost) + sum(candidate_cost) + sum(archive_cost),
        )
PYTHON
```

## Replay the retired pilots locally

The hosted measurements used `604e57cb33f4c7e6d51a9f83a4787c4116c1c40a`.
The last pre-retirement replay used [#709](https://github.com/stanimirivanov/fleetiq-platform/pull/709)
at the revision below. From a full platform clone containing that commit, use
a Linux shell with Git, tar, Python 3.11+, Rustup with the pinned Rust 1.100.1
toolchain, cargo-nextest 0.9.145, a native linker, executable temporary space
and the locked harness dependencies cached or available from Cargo.
Use a shell outside Git hooks and Actions. No database or hosted jobs
are needed. Keep this shell in the detached clone for both commands.

```sh
set -eu
unset NEEDS_JSON CARGO_TARGET_DIR
rev=1b86a5184b723b9a1d64f31e3662cb81fe52d446
replay=$(mktemp -d)
git clone --no-hardlinks --no-checkout . "$replay"
cd "$replay"
git switch --detach "$rev"
test "$(git rev-parse HEAD)" = "$rev"
test -z "$(git status --porcelain)"
python3 -B -m unittest -v scripts/tests/test_application_shards.py
cargo test --locked --manifest-path harness/Cargo.toml -- verification::ci::tests
cargo xtask verify --check-ci
```

Extend the two successful fixture verifications in memory. Keep the actual
manifests, digests and receipts, changing one predecessor at a time. Each
rejection must name the affected job and each restored verification must pass.

```sh
python3 -B - <<'PY'
import json, unittest
from scripts.tests.test_application_shards import Shards

class Matrix(Shards):
    def check_command(self, command, error):
        run = super().check_command
        run(command, error)
        if error or "verify" not in command or "NEEDS_JSON" not in self.env:
            return
        original = self.env["NEEDS_JSON"]
        jobs = json.loads(original)
        self.assertEqual(len(jobs), 5)
        for job in jobs:
            for status in ("missing", "skipped", "cancelled", "failure"):
                needs = jobs.copy()
                if status == "missing":
                    del needs[job]
                else:
                    needs[job] = {"result": status}
                self.env["NEEDS_JSON"] = json.dumps(needs)
                run(command, "missing or unsuccessful job: " + job)
            print(job, "rejected all four")
        self.env["NEEDS_JSON"] = original
        run(command, None)
        self.exercised = True

    def tearDown(self):
        self.assertTrue(getattr(self, "exercised", False))

suite = unittest.TestSuite(Matrix(name) for name in (
    "test_inventory", "test_isolated_shards_require_committed_sources_and_complete_evidence"))
raise SystemExit(not unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful())
PY
test -z "$(git status --porcelain)"
```

Before retirement, all eight fixtures passed (16.191 s). Both matrix tests
passed (8.335 s). Each verifier accepted the intact evidence before and after
20 rejections. These are local CLI results, including the isolation xtask,
with no simulation of hosted scheduling. The disposable clone can now be removed.
