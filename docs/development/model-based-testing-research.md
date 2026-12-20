# Model-based testing for FleetIQ Platform

## TL;DR

- FizzBee checks the bounded alert acknowledgement and durable replay lease
  fencing models with named reachability witnesses. Native Rust integration
  tests exercise their runtime boundaries against PostgreSQL.
- Quint generates two frozen first-receipt traces. The async SQLx replay tests
  use those fixtures, with a separate Quint Connect evaluation recorded in the
  pilot. External model-based test runners remain optional experiments.
- Hegel generates bounded Unicode input for the public strict domain text
  constructors and parsers, with fixed examples and reproducible shrinking.
  See the [dependency and replay review](#strict-domain-text-hegel-pilot-652).
- Retain the canonical runtime suite. Consolidate an example only when its
  replacement preserves the original boundary and assertions.

## Implementation results

The research below records the options considered on 7 December 2026. The
following implementation decisions supersede its proposed pilot work.

| Pilot | Delivered evidence |
| --- | --- |
| Exact-version alert acknowledgement | FizzBee v0.5.4 model, deterministic Axum/PostgreSQL conformance traces, and named witnesses. The pending-to-firing example was consolidated into the trace while retaining real PostgreSQL race tests. [PR #492](https://github.com/stanimirivanov/fleetiq-platform/pull/492), [PR #494](https://github.com/stanimirivanov/fleetiq-platform/pull/494). |
| Durable replay lease fencing | FizzBee model of stale completion before and after the current worker commits, paired with a PostgreSQL snapshot check. A separate lock-first regression observes expiry while completion holds a database lock. [PR #496](https://github.com/stanimirivanov/fleetiq-platform/pull/496), [PR #498](https://github.com/stanimirivanov/fleetiq-platform/pull/498), [design note](plans/durable-replay-lease-fencing-model.md). |
| First-receipt idempotency | Quint v0.35.0 frozen traces and native async PostgreSQL replay distinguish an exact retry from an identity collision. A separate Quint Connect 0.1.2 experiment compared captured states and rejected a misclassified duplicate. [PR #634](https://github.com/stanimirivanov/fleetiq-platform/pull/634), [pilot evidence](../../harness/model-based-testing/first-receipt/README.md). |
| Strict domain text validation | Hegel checks exact text preservation, scalar limits, control positions and error precedence alongside the original examples. [Contributor guide](strict-text-properties.md). |

Use the [model guide](../../harness/model-based-testing/README.md) for the
current FizzBee command, bounds and witnesses. The [testing standard](testing-standard.md)
defines when new tooling becomes a merge gate. Native PostgreSQL tests retain
transaction, locking, rollback, migration and isolation coverage. The Quint
replay pilot has its own opt-in command and recorded evidence.

## Original research (7 December 2026)

## What FizzBee checks

**Model checking** explores reachable states and interleavings in a
Python-like specification. Its safety and liveness results apply to the
encoded actions, invariants, fairness assumptions and configured bounds.
A useful FleetIQ model can expose a missing transition or a contradiction
between retry and revocation rules before an implementation changes.
Record the bounds and check that important scenarios are reachable, since
an action guard or depth cap can make an invariant pass vacuously.
[FizzBee language introduction](https://fizzbee.io/reference/language/introduction/),
[FizzBee verification guide](https://fizzbee.io/reference/verification/).

**Implementation conformance** drives the system under test through an adapter
and checks its observed results against the model. The adapter maps actions,
parameters and observations to real operations. A model that treats a database
transaction as atomic defines the allowed outcomes. Checking whether actual
outcomes fall within that set takes overlapping PostgreSQL transactions and
assertions on their observable effects.
[FizzBee MBT adapter guide](https://fizzbee.io/testing/tutorials/getting-started/).

FizzBee publishes the checker and MBT binaries separately. The latest tagged
releases listed at review were checker `v0.5.4` and MBT runner `v0.2.0`.
The examples document `fizz mbt-scaffold --lang rust` and include both a
Rust counter and an embedded store. The full quick start covers Go. The tagged
Rust binding exposes async initialization, cleanup and action dispatch, with
synchronous state getters.
Its blocking entry point starts a Tokio runtime, exposes an adapter over a
Unix socket and spawns the external runner. The checker release also records a
fix for socket collisions between concurrent Rust test processes. The main
quick start is still Go-focused and uses a PostgreSQL-backed counter. Confirm
the exact binary and binding combination, SQLx fixture lifecycle and Nextest
behavior with a local smoke test before adopting it.
[Checker release](https://github.com/fizzbee-io/fizzbee/releases/tag/v0.5.4),
[MBT release](https://github.com/fizzbee-io/fizzbee-mbt-releases/releases/tag/v0.2.0),
[Rust examples](https://github.com/fizzbee-io/fizzbee-mbt-examples#rust),
[Rust adapter traits](https://github.com/fizzbee-io/fizzbee/blob/v0.5.4/mbt/lib/rust/src/traits.rs),
[Rust runner source](https://github.com/fizzbee-io/fizzbee/blob/v0.5.4/mbt/lib/rust/src/runner.rs),
[FizzBee MBT quick start](https://fizzbee.io/testing/tutorials/quick-start/).

The documented MBT workflow samples bounded sequential and parallel runs and
reports replay seeds. The quick start says shrinking is unavailable and
unimplemented actions can be treated as disabled. The roadmap lists full
transition coverage and OpenAPI-derived adapter generation as planned.
Treat a seed as a way to replay generated choices. A real PostgreSQL overlap
still needs controlled synchronization or an oracle that accepts each legal
serialization. Record action and outcome coverage explicitly and fail on an
unimplemented action in the pilot's declared scope.
[FizzBee MBT quick start](https://fizzbee.io/testing/tutorials/quick-start/),
[FizzBee MBT roadmap](https://fizzbee.io/testing/tutorials/work-in-progress/).

## Options for Rust

| Option | Fit for Platform |
| --- | --- |
| Bounded Rust reference model and an async test loop | Start here for implementation coverage. A small independent model and deterministic action sequences can use the existing `#[sqlx::test]` and Axum helpers with no added tooling. Include named traces for rare cases and persist any generated failure as a replayable fixture. [Existing acknowledgement suite](../../crates/server/src/alert_acknowledgement/tests.rs). |
| `proptest-state-machine` | Generates legal sequential transitions against a Rust reference model and shrinks failures. Its built-in runner is synchronous and sequential. It fits pure lifecycle logic directly. For async PostgreSQL, keep execution in an async harness and use generated cases with explicit replay, or test a carefully isolated runtime bridge. [Reference model API](https://docs.rs/proptest-state-machine/latest/proptest_state_machine/strategy/trait.ReferenceStateMachine.html), [sequential generation and shrinking](https://docs.rs/proptest-state-machine/latest/proptest_state_machine/strategy/struct.Sequential.html), [test runner API](https://docs.rs/proptest-state-machine/latest/proptest_state_machine/test_runner/trait.StateMachineTest.html). |
| Quint and Quint Connect | A formal model with a published Rust library that replays Quint traces and compares projected state. The library documents seed replay and requires the Quint CLI. Its published driver example is synchronous, so test how it would cross the async SQL boundary. Consider it if a single formal specification driving Rust traces is the main priority. [Quint MBT guide](https://github.com/quint-co/quint/blob/main/docs/content/docs/model-based-testing.mdx), [Quint Connect Rust API](https://docs.rs/quint-connect/latest/quint_connect/). |
| Loom | Useful for a self-contained Rust synchronization primitive with Loom-instrumented types. System calls and external database scheduling sit outside that model. PostgreSQL transaction tests still supply that evidence. [Loom documentation](https://docs.rs/loom/latest/loom/#writing-tests). |

Keep the first experiment free of new workspace dependencies. Platform's replay
execution fingerprint includes the exact bytes of `Cargo.lock`. Even a new
development dependency can change the fingerprint stamped into deployed
workers and executors. If the experiment justifies adding a workspace dependency,
review its development edge and plan an upgrade that preserves the ability to
finish work associated with the previous fingerprint.
[Replay fingerprint implementation](../../crates/protocol-sdk/src/replay_wire.rs),
[replay upgrades and compatibility](../operations/protocol-replay.md#upgrades-and-compatibility),
[dependency rules](../architecture/dependency-rules.md).

## Proposed exact-version alert acknowledgement pilot

Model one rule revision in two tenants, two actor identities, each actor's
current acknowledgement grant, pending/firing/resolved phase versions, and a
first-author receipt per tenant and version. Include both tenants using the
same rule and revision identifiers. Actions should include submitting evidence,
acknowledging current and old versions, reading receipts, revoking authority
and retrying. Check that acknowledgement preserves the phase and notification
state, that the first successful receipt remains stable on an authorized
same-author retry even after resolution, and that a pending receipt never
carries to a new firing version. Include denied and stale commands as
observable outcomes so generation exercises them.
[Acknowledgement ADR](../adr/0133-acknowledge-exact-alert-versions.md),
[acknowledgement operations guide](../operations/alert-acknowledgement.md),
[storage migration](../../migrations/0048_alert_acknowledgement.sql).

Build the assertions from the ADR and observable contract. Use the actual
acknowledgement PUT route for commands, the alert read routes for returned
receipts, and the real evidence publisher and lifecycle worker for phase
changes. Check each outcome and the persisted receipt, phase/version and
transition/outbox counts. Compare database-issued receipt time for identity
across retries. Exercise same-author and different-author races through
separate requests. Use a held row lock and wait for both operations at the
checkpoint before releasing them, as the existing race does. Cover both
serialization outcomes with named traces and retain real overlapping SQL
coverage. Seed fixtures per scenario and reuse the supported PostgreSQL
version and migration chain. One useful trace acknowledges pending version 1,
advances the rule to firing version 2, retries version 1 successfully, then
revokes the grant and repeats the retry. Check that the retry is denied and
the original receipt remains intact.
[Alert acknowledgement tests](../../crates/server/src/alert_acknowledgement/tests.rs),
[SQL migration criteria](sql-migrations.md).

Run the model checker and the Rust conformance suite as separate checks.
For the FizzBee MBT experiment, use the same Rust entry points and observable
assertions. A plain test can let the FizzBee runner own Tokio and provision the
isolated fixture in async adapter initialization. Model read actions can
observe async query results directly. Deliberately break first-author
preservation or the current-grant recheck in an isolated trial to show that
the suite fails for the expected reason. Capture the model/tool versions,
search bounds, scenario counts, seed, failing steps and replay result.
Measure runtime and parallel stability against the existing Nextest profile
and record which meaningful action and outcome combinations the pilot adds.
Compare that coverage with the cost of maintaining a formal model, a Rust
reference model and the adapter. If FizzBee or Quint can drive those same
assertions reliably, use that model as the oracle for the overlapping cases.
[Rust runner source](https://github.com/fizzbee-io/fizzbee/blob/v0.5.4/mbt/lib/rust/src/runner.rs),
[Nextest profile](../../.config/nextest.toml),
[Platform verification](../../CONTRIBUTING.md#verification).

Durable replay is a second candidate. Claim, expiry, retry, poison, completion
and restart interact across workers. Model which lease may complete and which
successors are eligible. Drive the real replay repository for lock, rollback
and restart checks. Audited work recovery can then extend the model to
generation fencing, pause and explicit recovery.
[Replay PostgreSQL tests](../../crates/postgres/tests/replay.rs),
[work recovery tests](../../crates/server/src/work_recovery/tests.rs).

Current-state projection is another fit for a small reference model. Generate
duplicates, late observations and rebuilds, then compare the live projection
with the expected final value and exact provenance. Explore how the same state
is recovered after a consumer reconnects with an older SSE cursor. Keep the
existing PostgreSQL commit-order and real TCP tests for those boundaries.
[Current state tests](../../crates/postgres/tests/current_state.rs),
[live network tests](../../crates/server/src/live_updates/tests/network.rs).

## Original criteria for test consolidation

Pure cases that differ only by a sequence of state transitions are the first
candidates. For example, the analytics alert tests exercise pending to firing
to resolution, missing windows and reactivation, and late/equal or invalid
inputs. A Rust reference model can combine overlapping phase sequences.
Its mandatory cases must still cover threshold equality, gaps or missing
evidence, zero timers, invalid state restoration and extreme timestamps if
those original assertions are to move.
[Analytics lifecycle tests](../../crates/analytics/src/alerts/tests.rs).

The real PostgreSQL and HTTP test
`pending_acknowledgement_does_not_carry_to_a_new_firing_version` is a later
conversion candidate. Its mandatory trace must see no current annotation
when the phase advances, return the original receipt on a same-author
retry for version 1, and verify distinct version 1 and version 2 receipts
in history. The broader `acknowledgement_pins_original_author_time_and_never_changes_condition_or_intents`
also checks that PostgreSQL rejects receipt updates and deletes, that
read and command permissions are independent, and that multiple read
projections carry the receipt. Preserve those direct assertions if sharing
the basic transition sequence.
[Alert acknowledgement tests](../../crates/server/src/alert_acknowledgement/tests.rs).

Retain explicit fixtures where the outcome depends on the boundary. The
acknowledgement suite passes through the router and PostgreSQL for revocation,
browser origin/CSRF, checkpoint locking and an injected audit insert failure.
It validates response schemas and `Cache-Control` as part of the HTTP path.
Separate contract tests protect the published OpenAPI artifact. Migration
history, transaction rollback, tenant-scoped SQL, network resume/revocation
and protocol component wire behavior each require tests at their runtime boundary.
[Acknowledgement tests](../../crates/server/src/alert_acknowledgement/tests.rs),
[acknowledgement contract](../../crates/server/tests/alert_acknowledgement_contract.rs),
[OpenAPI suite](../../crates/server/tests/openapi_contract.rs),
[schema tests](../../crates/postgres/tests/schema.rs),
[current state tests](../../crates/postgres/tests/current_state.rs),
[live network tests](../../crates/server/src/live_updates/tests/network.rs),
[Teltonika component tests](../../crates/protocol-wasm/tests/teltonika.rs).

For each proposed deletion, record the old test and its regression, the new
named trace, its production entry point and every observable assertion it
preserves. Verify the replacement fails under a representative defect with the
old case temporarily excluded. Include replay in the deterministic CI path,
verify there are no skipped actions in the mapped scope, and run the complete
applicable repository gate. Generated sequences give broader exploration and
fixed regression traces guarantee that specific behaviors run on every check.
Until a comparison supplies that evidence, keep the existing case.
[Engineering standards](engineering-standards.md),
[Platform verification](../../CONTRIBUTING.md#verification).

This assessment reviewed upstream sources and Platform code and tests on
7 December 2026. The focused baseline command
`cargo test -p fleetiq-analytics --lib --locked alerts::tests` passed all three
selected tests. At the time of this assessment, execution of the FizzBee tools, a prototype
adapter and the database-backed tests was planned. The implementation results
above record the subsequent evidence and decisions.

## Strict domain text Hegel pilot (#652)

The [strict-text properties](../../crates/domain/tests/strict_text_properties.rs)
observe five constructors and the borrowed `AssetId` and `TenantId` parsers.
The [contributor guide](strict-text-properties.md) covers generation, exploration
and reproduction. Keep run-specific evidence in the pull request.

### Dependency and replay review

The domain maintainers own exact crates.io `hegeltest` **0.54.7**, imported
as `hegel` with default and optional features disabled. Hegel is currently
beta. Its frontend uses the Cargo-built `hegeltest-c` 0.53.7 native engine
(with `std`) through a Rust binding and `hegeltest-macros` 0.54.7; all three
published manifests declare MIT and Rust 1.86. The C ABI is linked in-process
through the registry crate. Its `runtime` feature is disabled, both engine
and frontend declare no build script, and there is no separate engine service
or runtime download. This keeps the test target within the application-only
checkout. Hegel's local database is explicitly disabled, so test failures
remain in Nextest output. Alternatives were keeping the existing fixed cases
alone or adopting another PBT library.
[Published crate](https://crates.io/crates/hegeltest/0.54.7),
[native engine](https://crates.io/crates/hegeltest-c/0.53.7),
[upstream source](https://github.com/hegeldev/hegel).

The published Rust changelog records four releases between 7 and 15 December
2026. Each updated the native engine, with 0.54.7 released on 2026-12-15.
The engine 0.53.7 release notes describe fewer redundant shrink attempts
and improved integer shrinking across separate failing ranges. This is
recent maintenance evidence for the pinned frontend and engine.
[Rust release changelog](https://docs.rs/crate/hegeltest/0.54.7/source/CHANGELOG.md),
[engine release changelog](https://docs.rs/crate/hegeltest-c/0.53.7/source/CHANGELOG.md).

The full locked, all-target metadata closure has 69 registry packages (14 new,
55 reused). All have a permitted SPDX choice and all declared MSRVs are at
most 1.86, within the workspace compiler 1.100.1. The application lock adds the
following 14 entries; no existing dependency versions or sources change.

| New locked path | License choice | Declared MSRV |
| :-- | :-- | :-- |
| `hegeltest` 0.54.7, `hegeltest-c` 0.53.7, `hegeltest-macros` 0.54.7 | MIT | 1.86 |
| `dashu-int` 0.6.4, `dashu-base` 0.6.2 | MIT or Apache-2.0 | 1.68 |
| `num-modular` 0.6.5 | Apache-2.0 | 1.65 |
| `static_assertions` 1.1.0 | MIT or Apache-2.0 | Unspecified |
| `miniz_oxide` 0.8.9, `adler2` 2.0.1 | MIT (permitted choice for both) | Unspecified |
| `toml` 1.2.3+spec-1.1.0, `toml_datetime` 1.1.3+spec-1.1.0, `toml_parser` 1.1.7+spec-1.1.0, `serde_spanned` 1.1.3 | MIT or Apache-2.0 | 1.85 |
| `winnow` 1.0.5 | MIT | 1.65 |

The engine reuses locked RNG, collections, synchronization, system and serde
packages, including target-specific platform paths. Macro dependencies reuse
`proc-macro2`, `quote` and `syn`. The new `dashu-int` build script only declares
a compiler cfg. Both registry and RustSec checks remain applicable to the
entire graph. No policy exceptions are added. The dependency architecture
sensor initially approved only the domain development edge by its canonical package name.
The complete workspace all-target normal/build dependency tree contains no
Hegel package.

The replay execution identity intentionally includes the exact application
lock bytes, including development dependencies. With the existing
`fleetiq-replay-policy-2` tag, the fingerprint changes from
`0acae4f7ba5773f29213e83a5d9efb3678877619fa59e4237e1b7a3e034a6e2f`
to `341643b7bae4db7f62e3e4789a2831a3e2bc318a82475acf5b7ef552666c1432`.
Under [the existing replay upgrade procedure](../operations/protocol-replay.md#upgrades-and-compatibility),
drain sessions using their original immutable image before rollout, or retain
that image and its matching schema ledger for those sessions. Deploy the host
and both children from the same immutable new image. The test-only lock change
requires no replay policy-tag bump. The stored fingerprint and durable replay
semantics retain their existing contract.

### Analytics alert histories (#667)

Analytics maintainers own a second development-only edge to the same pinned
Hegel package for [alert lifecycle tests](../../crates/analytics/tests/alert_lifecycle_properties.rs).
The source, enabled features, engine, licenses and compiler requirements
reviewed above carry over unchanged. The lockfile adds only the analytics
reference to `hegeltest`. No new package, build script or normal/build edge
enters the workspace. The tests reuse the domain test settings within the
application checkout.

The exact application lockfile changes the `fleetiq-replay-policy-2` fingerprint
from `e69d5661abf8d2ffa78e09cb4e9406a15aeb3885fb25e561baf2c7dda028feba`
to `0ace0d34b871e0b189816c52b88ac95f8dae4f8521c7a1f67e29b91e0080cee9`.
Follow the [replay upgrade procedure](../operations/protocol-replay.md#upgrades-and-compatibility)
on rollout and rollback. Drain existing sessions or retain their original
immutable image and matching schema ledger. Deploy the host and both children
from one image. The policy tag, stored identities and replay semantics stay
unchanged.

### History numeric downsampling (#668)

History maintainers own a development-only edge to the same pinned Hegel
package for [numeric downsampling](../../crates/history/tests/downsampling_properties.rs).
The domain test settings and the source, feature, engine, compiler and license
review above apply unchanged. Only the history reference to `hegeltest` enters
the lockfile. No new package, build script, policy exception or normal/build
dependency is needed. The oracle uses bounded integer arithmetic and the
existing decimal type at the public boundary.

The application lockfile changes the `fleetiq-replay-policy-2` fingerprint
from `0ace0d34b871e0b189816c52b88ac95f8dae4f8521c7a1f67e29b91e0080cee9`
to `c1ec89e4038f7ba79eba0d767e058307d9fd865144c176cf5cb3ab66d5dea1f7`.
Follow the [replay upgrade procedure](../operations/protocol-replay.md#upgrades-and-compatibility)
for rollout and rollback. Drain existing sessions or retain their immutable
image and matching schema ledger. Deploy the host and both children together
from one image. The policy tag, stored identities and replay semantics stay
unchanged.

### Protocol host session framing (#669)

Protocol host maintainers own a development-only reference to the same pinned
Hegel package for [session framing](../../crates/protocol-host/tests/framing_properties.rs).
The shared test settings, source, engine, features, compiler and license review
above still apply. The lockfile adds only the host reference to `hegeltest`.
No new package, build script, normal or build dependency enters the graph.
The tests use synthetic bytes and a standard library queue in the application
checkout. Fixed TCP and guest tests still exercise the actual adapters.

The application lockfile changes the `fleetiq-replay-policy-2` fingerprint
from `c1ec89e4038f7ba79eba0d767e058307d9fd865144c176cf5cb3ab66d5dea1f7`
to `400d9b67b6f0754a2e20bf6014f62813d83ca7916b17b07d63955a2b2c604537`.
Use the [replay upgrade procedure](../operations/protocol-replay.md#upgrades-and-compatibility)
for rollout and rollback. Drain existing sessions or retain their immutable
image and matching schema ledger. Deploy the host and both children from one
image. The policy tag, stored identities and replay semantics stay unchanged.

### Projection fleet location (#670)

Projection maintainers own a development-only reference to the same pinned
Hegel package for [fleet location](../../crates/projection/tests/location_properties.rs).
The shared settings, source, engine, features, compiler and license review
above still apply. The lockfile adds only the projection reference to
`hegeltest`. No new package, build script, normal or build dependency enters
the graph. Synthetic changes use public constructors in the application
checkout. PostgreSQL tests still cover tenant selection.

The application lockfile changes the `fleetiq-replay-policy-2` fingerprint
from `400d9b67b6f0754a2e20bf6014f62813d83ca7916b17b07d63955a2b2c604537`
to `a1eaf67c67a280bca919030b24f3d679189ce7a44e021003854aa31d02132a99`.
Follow the [replay upgrade procedure](../operations/protocol-replay.md#upgrades-and-compatibility)
for rollout and rollback. Drain existing sessions or retain their immutable
image and matching schema ledger. Deploy the host and both children from one
image. The policy tag, stored identities and replay semantics stay unchanged.

### Live revision cursors (#671)

Live contract maintainers own a development-only reference to the pinned
Hegel package for [cursor histories](../../crates/live/tests/cursor_properties.rs).
The shared settings and the source, engine, features, compiler and license
review above still apply. The lockfile adds only the live reference to
`hegeltest`. No new package, build script, normal or build dependency enters
the graph. The suite uses synthetic changes in one authorized stream.
Server tests still cover reconnection and authorization.

The application lockfile changes the `fleetiq-replay-policy-2` fingerprint
from `a1eaf67c67a280bca919030b24f3d679189ce7a44e021003854aa31d02132a99`
to `79fb852cdfce47fee3ce25d6c9df6ed3828839e4001bab7509f31fdda6e9bd05`.
Follow the [replay upgrade procedure](../operations/protocol-replay.md#upgrades-and-compatibility)
for rollout and rollback. Drain existing sessions or retain their immutable
image and matching schema ledger. Deploy the host and both children from one
image. The policy tag, stored identities and replay semantics stay unchanged.

### Telemetry pipeline identifiers (#672)

Telemetry contract maintainers own a development-only reference to Hegel
for the [identifier properties](../../crates/telemetry/tests/identifier_properties.rs).
The existing source, engine, compiler, feature and license review applies.
The workspace still pins `hegeltest` 0.54.7 with default features disabled.
The only lockfile change adds that reference to `fleetiq-telemetry`.
No package, build script, normal dependency or build dependency was added.
The tests reuse the shared settings and leave domain validation independent.

The application lockfile changes the `fleetiq-replay-policy-2` fingerprint
from `79fb852cdfce47fee3ce25d6c9df6ed3828839e4001bab7509f31fdda6e9bd05`
to `29f0644a3b3a09792b26836dac727436f8273c9cfda26af06938988f985cdb79`.
Follow the [replay upgrade procedure](../operations/protocol-replay.md#upgrades-and-compatibility)
for rollout and rollback. Drain existing sessions or retain their immutable
image and matching schema ledger. Deploy the host and both children from one
image. The policy tag, stored identities and replay semantics stay unchanged.

### Replay worker histories (#674)

Ingestion maintainers own a development-only reference to the existing
`hegeltest` 0.54.7 pin for [worker histories](../../crates/ingestion/src/replay/tests/lease_fencing/histories.rs).
The shared settings and the source, compiler, native engine and license review
above still apply. Default features remain disabled. The application lockfile
adds only the ingestion reference, with no new package, build script, normal
edge or build edge. Keep the deterministic worker and PostgreSQL witnesses
when applying the retirement procedure below.

The `fleetiq-replay-policy-2` fingerprint changes from
`29f0644a3b3a09792b26836dac727436f8273c9cfda26af06938988f985cdb79`
to `99284db1ee389f90cc5da263f38c6b04de6b014e1fadcdadd83ede0e635988df`.
For [upgrade or rollback](../operations/protocol-replay.md#upgrades-and-compatibility),
drain sessions or retain their original immutable image and matching schema
ledger. Deploy the host and both children together from the same image. Leave
the policy tag, stored identities and replay semantics unchanged.

### Shared property settings

All eight property-testing crates depend on [test support](../../crates/test-support/src/lib.rs)
only for development. They still use Hegel directly for macros and generators.
The unpublished tooling crate owns one normal dependency on the same pinned
Hegel package. This adds no third-party package or feature. Keep domain
generators and independent oracles beside their properties so a shared helper
cannot silently change the expected result across suites.

The new workspace member changes the lockfile and therefore the
`fleetiq-replay-policy-2` fingerprint from
`99284db1ee389f90cc5da263f38c6b04de6b014e1fadcdadd83ede0e635988df`
to `0944743e21b627bd4a12f7ce02ccc99cd37967d3053a31669b2cd9917d447cd7`.
For [upgrade or rollback](../operations/protocol-replay.md#upgrades-and-compatibility),
drain sessions or retain the original image with its schema ledger. Deploy
the host and both children together. Replay semantics are unchanged.

### Retiring a Hegel suite

Keep the fixed examples and turn any unique regressions into ordinary tests.
Remove the suite’s generated tests. When its crate no longer uses Hegel,
remove both development dependencies and their architecture approvals, update
the reviewed edge count and refresh the lockfile. Follow the
[replay upgrade procedure](../operations/protocol-replay.md#upgrades-and-compatibility)
for any lockfile change.

Keep the workspace pin, [shared settings](../../crates/test-support/src/lib.rs)
and other crates’ approvals while another suite uses them. When the last suite retires, remove
the pin, test-support member and its policies, then update the edge count.
