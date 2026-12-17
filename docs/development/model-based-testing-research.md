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
  See the [pilot evidence](#strict-domain-text-hegel-pilot-652).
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
| Strict domain text validation | Hegel `hegeltest` 0.54.7 checks seven public constructor/parser entry points using a tagged Unicode oracle. It retains explicit assertions, reports input-class statistics and reproduced a shrunk typed error against a temporary exact-limit mutation. [Pilot evidence](#strict-domain-text-hegel-pilot-652). |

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

[The Hegel property](../../crates/domain/tests/strict_text_properties.rs) uses
only public constructors, the `AssetId` and `TenantId` borrowed `FromStr`
parsers, and public text accessors. `AssetName`, `DeviceEndpointName` and
`DefinitionName` each retain their exact error type. Hegel draws a bounded
fragment of curated Unicode scalars, a whitespace scalar, a control scalar
and an additional length in 1–270. Each generated case constructs 22 tagged
inputs and checks seven constructor/parser entry points. The fixed prefix
includes a combining sequence, multibyte and supplementary-plane scalars.
Every case exercises the counts 127/128/129 and 199/200/201, empty and
all-whitespace values, both whitespace edges, interior whitespace, interior
controls and competing errors above the limits. The tags and constructed
scalar counts supply the oracle independently of production predicates and
constants.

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
alone or adopting another PBT library. Retiring the pilot would remove its
single test-only dependency and restore the mapped explicit cases.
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
sensor approves only the domain development edge by its canonical package name.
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

### Assertion mapping before consolidation

`original_examples` is an explicit Hegel case with all the exact literals
below, executed regardless of seed. It invokes the same property checker as
generated cases, testing the original public entry point and every original
assertion. The successful cases compare `as_str`, `AsRef<str>`, `Display` and
`into_inner` exactly. The rejected cases compare the concrete error enum.

| Original test | Coverage of each original assertion |
| :-- | :-- |
| `identifier::tests::identifiers_preserve_valid_external_text` | `AssetId::new("asset:machine/primary")` preserves both `as_str` and `Display` via `original_examples`. |
| `identifier::tests::rejects_empty_and_whitespace_only_values` | `TenantId::new("")` and `TenantId::new("   ")` both return `IdentifierError::Empty` via `original_examples`. |
| `identifier::tests::rejects_surrounding_whitespace_without_silently_normalizing` | `AssetId::new(" asset-1")` and `AssetId::new("asset-1 ")` both return `IdentifierError::SurroundingWhitespace` via `original_examples`. |
| `identifier::tests::rejects_control_characters` | `AssetId::new("asset\n1")` returns `IdentifierError::ControlCharacter` via `original_examples`. |
| `asset::tests::rejects_invalid_names_without_normalizing_them` | `AssetName::new("")`, `AssetName::new(" Machine")` and `AssetName::new("Machine\nA")` return `EmptyName`, `NameHasSurroundingWhitespace` and `NameContainsControlCharacter`, respectively, via `original_examples`. |
| `device::tests::endpoint_name_validation_preserves_operator_input` | `DeviceEndpointName::new("Primary CAN interface")` preserves `as_str`; `" Primary CAN interface"` and `"CAN\ninterface"` return `SurroundingWhitespace` and `ControlCharacter`, respectively, via `original_examples`. |
| `definition::tests::rejects_invalid_definition_names` | `DefinitionName::new("")`, `" Temperature"` and `"Temperature\nreading"` return `Empty`, `SurroundingWhitespace` and `ControlCharacter`, respectively, via `original_examples`. |
| All nine tests in `strict_text.rs` | Retained unchanged: both exact 128-scalar identifier boundaries, all three 200-scalar name boundaries, three error-precedence checks across constructor/parser/name types, and opaque-subject whitespace. |
| `asset::tests::name_limit_counts_unicode_scalar_values` | Retained unchanged: exact asset name limit, one above the limit, and typed error with counts. |
| `identifier::tests::identifier_types_can_hold_the_same_text_without_becoming_interchangeable` and `AssetId` compile-fail doctest | Retained unchanged: equal underlying text, distinct types. |
| `identity::tests::*` | All four tests retained unchanged, including opaque case/whitespace preservation, typed validation, and both debug-redaction checks. |
| `relationship::tests::interval_is_inclusive_at_start_and_exclusive_at_end` | Retained unchanged, including the exclusive-end mutation control. |

### Reproducible verification

Run `HEGEL_STATISTICS=1 cargo nextest run --locked -p fleetiq-domain
--profile ci --test strict_text_properties --success-output immediate` for
input-class evidence. The test compiles in the default seeded backend, seed
652, 64 generated cases, explicit/generate/target/shrink phases, disabled
example database and strict nondeterminism detection. The statistics report
64 passing, zero invalid cases and 100% of cases for each of the six reported
classes: empty, surrounding whitespace, control character, legal at both
limits, legal only at the name limit and over both limits. No external service
or additional framework command is needed. The synthetic failure evidence is a
shrunk `#[hegel::reproduce_failure("…")]` attribute and the exact typed
mismatch in Nextest output. For reproduction, temporarily add the printed
attribute below `#[hegel::test]`, rerun the focused command, then remove it;
record persistent regressions as reviewed explicit cases.

At baseline `21ed943`, ordinary locked Nextest ran 51/51 tests in 0.044 s
(the first compile and command took 4.64 s); both domain doctests passed.
With Hegel added and all original tests still present, Nextest ran 52/52
in 0.083 s, including the Hegel property in 0.050 s. The statistics run took
0.055 s. After consolidation, Nextest ran 45/45 in 0.081 s with the property
in 0.054 s (1.14 s for the command). The final run used Cargo offline; both
doctests (including compile-fail), strict domain Clippy and the SDK replay
fingerprint test passed. The runs used the pinned Rust compiler, the CI profile
and a scoped persistent local Cargo target. Times are local measurements, with
Nextest execution duration compared separately from cold compilation.

A temporary exact-limit mutation of the production identifier comparison,
with the property selected alone, produced a typed `TooLong { maximum: 128,
actual: 128 }` mismatch on an accepted input. Hegel printed the blob
`AXicY2NgYGBkZOBiZAAxGKAMFIoRAAQ7ADc=`. Adding its `reproduce_failure`
attribute while the temporary mutation was present reproduced the same
mismatch. Both temporary edits were restored. The existing domain mutation
controls remain mandatory: before the change, at `21ed943`,
`mutation-identifier` selected 6 mutants (3 caught, 3 unviable, exact-limit
control caught, 0 missed, 0 timed out, 11.209 s); `mutation` selected 40
(18 caught, 22 unviable, relationship exclusive-end control caught, 0 missed,
0 timed out, 15.157 s).
