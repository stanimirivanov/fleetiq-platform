# FleetIQ platform testing standard

## TL;DR

- Prove observable behavior at the smallest boundary with enough fidelity.
- Use real PostgreSQL, Wasmtime, and protocol fixtures where their behavior
  determines the result. Keep a small set of checks for real process wiring.
- Use the coverage map to select focused checks, then follow the applicable
  [verification gate](../../CONTRIBUTING.md#verification).

## Choose the boundary

Follow the [crate ownership and dependency rules](../architecture/dependency-rules.md).
Use domain and policy tests for value invariants, decision tables, and projection
rules. For application use cases, run the real capability and policy with
controlled inputs and outbound fakes. Assert results, durable effects, and
required ordering. Assert a particular interaction when it is itself a
requirement, such as authorizing before reading protected data.

Give a fake and its real adapter shared behavioral examples when a
consumer-owned port has semantics that could diverge. For example, a consumer
of the accepted-message port needs to distinguish an exact retry from conflicting
content and retain the original receipt time. Apply the same cases to both
implementations through their public behavior. Prove uniqueness, locking, and
transaction semantics separately in PostgreSQL. Keep infrastructure fixtures
with their owning adapters and process-composition suites.

Use real PostgreSQL for SQL constraints, mappings, isolation, snapshots, and
rollbacks. Use the real Wasmtime adapter for component admission, lifted values,
and execution budgets. At the server boundary, use the router for HTTP behavior
and the real process for TCP, startup, shutdown, or worker wiring. Substitute
controlled peers at OIDC, object storage, TokenReview, and notification boundaries
where the scenario permits. Keep fixtures synthetic, bounded, and reproducible.

Anchor HTTP compatibility in the [published contract](../../contracts/http/README.md).
Check operation behavior, statuses, headers, and payloads against the committed
bundle. For consumer-sensitive changes, check the relevant shape against the
[UI's pinned contract](https://github.com/stanimirivanov/fleetiq-ui/blob/main/docs/design-docs/0003-pinned-asset-catalogue-contract.md).
For WIT evolution, identify supported released worlds and exercise admission and
invocation with a representative previously built guest. Schema and WIT checks
cover interface shape. Runtime tests cover what the interface does.

For generated domain tests, follow the [strict-text property guide](strict-text-properties.md)
to choose a law, explore additional inputs and replay a failure.
The [aggregate collection properties](../../crates/domain/tests/aggregate_properties.rs)
use the same settings. Substitute `--test aggregate_properties` and omit the
name filter to inspect all nine laws. Each law checks bulk construction and
incremental additions against raw declarations. Asset equality compares the
raw scope and set of complete identifier triples in both directions. Three
equivalent permutations exercise transitivity. Removing identifiers or changing
one scope field must break equality without changing how either builder exposes
the supplied order. The duplicate-key laws also
check the complete public state after each rejected addition and any subsequent
valid additions.

Run the [effective interval properties](../../crates/domain/tests/interval_properties.rs)
with `--test interval_properties` and the same settings. The four laws check
overlap, membership, invalid ends and effective lookup on relationships and
signal bindings. The reference range uses an exclusive upper bound one
millisecond beyond `i64::MAX` for open intervals.

Run the [alert lifecycle properties](../../crates/analytics/tests/alert_lifecycle_properties.rs)
with `-p fleetiq-analytics --test alert_lifecycle_properties` and the same
settings. The first law challenges unequal hold and resolution timers at
threshold neighbors. The second inserts one rejected action among 2–12
accepted windows. Each history records evidence, window bounds, both timers
and resumption. Replay the printed actions from an empty lifecycle or restore
the phase, candidate and last event at any prefix and run the suffix.
The oracle measures time from the first end of the uninterrupted evidence
run. It omits rejected actions and checks all three public fields on every
path. See the [dependency and replay review](model-based-testing-research.md#analytics-alert-histories-667).

Run the [numeric downsampling properties](../../crates/history/tests/downsampling_properties.rs)
with `-p fleetiq-history --test downsampling_properties` and the same settings.
Replay the printed evidence by indexing the assignments in arrival order.
Repeated indices submit identical evidence. The oracle groups by assigned
bucket and compares exact integer millionths for good values. Two further
laws change only quality or value in a conflicting pair and isolate 100/101
unique identities from 116/117 raw arrivals. See the
[dependency and replay review](model-based-testing-research.md#history-numeric-downsampling-668).

Run the [session framing properties](../../crates/protocol-host/tests/framing_properties.rs)
with `-p fleetiq-protocol-host --test framing_properties` and the same settings.
Replay each printed history with an empty buffer at the given limit. Concatenate
the frames and suffix. Each `Read(n)` takes the next n bytes and `Poll` requests
the next known frame or waits if incomplete. The last frame lacks one byte.
`Overflow(n)` tries n extra 0xff bytes without advancing the stream. `Wait`,
`PackageFailure` and `Oversize(n)` specify package responses. Compare each step
with the unread queue, including exact refills after two short frames and
extractions at and beyond the midpoint. See the
[dependency and replay review](model-based-testing-research.md#protocol-host-session-framing-669).

Run the [fleet location properties](../../crates/projection/tests/location_properties.rs)
with `-p fleetiq-projection --test location_properties` and the same settings.
Each case starts with two mapped changes. Read axis 0 as latitude and axis 1
as longitude. The success law packs expected text into E7 or degree inputs
and checks both coordinate views, combined quality and borrowed source identity.
The precedence law draws one mismatch per case. It compares the broken pair
with its repair, first in isolation and then with invalid quality, exceeded
bounds or both. For example, `Output` copies the other index while keeping
the signals distinct. Statistics report the drawn mismatch and axis.
See the [dependency and replay review](model-based-testing-research.md#projection-fleet-location-670).

Run the [live cursor property](../../crates/live/tests/cursor_properties.rs)
with `-p fleetiq-live --test cursor_properties` and the same settings. Start
from a retained revision or a snapshot, including zero and the numeric limit.
Draw 1–12 steps. A retry or duplicate expands into two deliveries of the same
delta. A later snapshot replaces the caller’s state. The independent model
records every matching attempt with its step, ordered changes and outcome.
For example, a failed 4→7 followed by success and a duplicate must call the
consumer twice and commit once. The caller stages changes until success.
Compare the typed result, callback history, committed items and cursor after
each action to catch premature progress and rejection of legal jumps.
Statistics describe histories containing each event, so percentages overlap.
See the [dependency and replay review](model-based-testing-research.md#live-revision-cursors-671).

Run the [telemetry identifier properties](../../crates/telemetry/tests/identifier_properties.rs)
with `-p fleetiq-telemetry --test identifier_properties` and the same settings.
Every law exercises accepted-message IDs, protocol package IDs and opaque
package versions through construction and parsing. Check borrowed, displayed,
reparsed and consumed text against the original. For invalid text, compare
the complete typed error and require a nonempty diagnostic. Construction
determines the expected class without consulting either validator. For
example, moving a tab from the edge to the interior of a 129-scalar value
changes the error from `SurroundingWhitespace` to `ControlCharacter`.
Statistics include space runs, length classes and control positions.
See the [dependency and replay review](model-based-testing-research.md#telemetry-pipeline-identifiers-672).

## Coverage map

The suite names below point to existing coverage and the place to extend it
when a new case is needed. A focused target uses
`cargo nextest run --locked -p <package> --test <target>`.
For a library module, use
`cargo nextest run --locked -p <package> --lib -E 'test(<module>::)'`.
Omit `--test` for a whole-package run. Follow the
[prerequisite guide](verification.md#prepare-prerequisites) before running a
suite that builds checked SQL or uses services.

| Invariant | Observable result | Focused entry point |
| :-- | :-- | :-- |
| Valid domain values, typed authority, capability outcomes | Invalid values and wrong action evidence are rejected. The capability applies the permitted operation and limits its durable effects to the authorized scope. | `fleetiq-domain` library and integration targets `strict_text`, `strict_text_properties`, `aggregate_properties` and `interval_properties`, `fleetiq-access` target `authentication_and_authorization`, and the owning application suite, such as `fleetiq-ingestion` target `protocol_package_service`. Check compile-fail authorization examples through the separate doctest gate. |
| First receipt and exact retries | One same-key concurrent append wins. Exact retries return the original receipt and conflicting content is rejected. | `fleetiq-postgres`, `accepted_message_log`. |
| Login attempt consumption and recovery administrator protection | A browser-bound attempt is consumed once. Concurrent grant changes preserve an active recovery administrator and consistent audit state. | `fleetiq-postgres`, `browser_identity_repository` and `platform_access_administration`. |
| Temporal attribution and append lineage | Changing the effective or recorded cutoff selects the appropriate recorded revision. Cross-tenant or forged evidence cannot create history. | `fleetiq-postgres`, `semantic_graph` and `asset_property_change_log`. |
| Bounded diagnostics and privacy | Frame, observation, and source truncation reflect their respective bounds. A permitted response omits private wire and decoded values. | `fleetiq-postgres`, `replay` diagnostics module, and `fleetiq-server` library module `ingestion_diagnostics`. |
| Replay fencing and rollback | Failed completion leaves pending state intact. Recovery can reclaim expired work after lock release, and stale work cannot commit effects. | `fleetiq-postgres`, `replay`; FizzBee durable replay lease fencing. |
| Migration ledger and checked startup | A fresh install or supported upgrade preserves schema and data invariants. Checked startup accepts the expected ledger and rejects incompatible state. | `fleetiq-server` target `migration_commands` and library module `runtime`, plus the [migration criteria](sql-migrations.md) for a representative upgrade. |
| Framing, guest admission, and reply release | Host policy and guest output remain bounded. Invalid output cannot become a host effect. A TCP reply follows its declared processing or durable-acceptance condition. | `fleetiq-protocol-host` library, `fleetiq-protocol-wasm` targets `component_turn`, `custom_protocol`, and `teltonika`; `fleetiq-server` library module `tcp_ingestion`. Release builds use the `wasm-release-workers` verification group. |
| Browser identity, workload access, and guarded mutations | Browser mutations require exactly one `Origin` matching the configured public origin and exactly one `X-FleetIQ-CSRF: 1` header. Missing, invalid, or duplicate guard headers are rejected. Protected browser requests that combine a session cookie and a bearer `Authorization` header are rejected. A denied operation leaves durable state intact. Workload authorization follows the supported listener and route. OIDC callbacks enforce token trust, while existing sessions follow the configured trust binding. | `fleetiq-server` library module `browser_identity` and protected-route targets such as `platform_access_administration_contract`. See the [browser workflow](../operations/browser-identity.md#browser-workflow). |
| Published HTTP behavior | Status, headers, and payloads match the relevant operation, including bounded error behavior. | `fleetiq-server`, `openapi_contract` and the owning route contract target; `cargo xtask verify --group openapi`. |
| Live projection and SSE recovery | Snapshot and replacement preserve generation and revision rules. Reconnect obeys the cursor contract and revocation stops delivery. | `fleetiq-live`, `guarded_application`; `fleetiq-postgres`, `current_state`; `fleetiq-server` library module `live_updates`. |
| Archive publication and scoped restore | Verified objects retain their expected contents. Restore accepts only eligible evidence and hides an expired copy. | `fleetiq-archive`, `codec` and `objects`; `fleetiq-server`, `archive_publication` and `archive_restore`. |
| Alert acknowledgement and notification delivery | Acknowledgement binds to an exact alert version. Worker turns persist submission evidence and recover or reconcile delivery according to retained state. | `fleetiq-server` integration tests `alert_acknowledgement_contract` and [`notification_worker`](../../crates/server/tests/notification_worker.rs) (binary restart), and [`alert_delivery::tests::retry_reconciliation`](../../crates/server/src/alert_delivery/tests/retry_reconciliation.rs) (`--lib`); FizzBee exact-version alert acknowledgement. |
| Fenced observer TokenReview | A permitted reviewed identity can read scoped state. Denied, malformed, or unavailable review fails closed. | `fleetiq-server`, `token_review_startup` and library module `current_state`. |

For a race, synchronize at the contested operation with an explicit checkpoint
or observable lock state. A start barrier alone establishes that both callers
are ready. Bound waits and assert the resulting durable state, including what
rolled back. Use injected clocks or explicit timestamps for temporal cases.
Exercise crash recovery with durability settings appropriate to the claimed
guarantee.

## Required gates and qualification

The [verification inventory](verification.md#select-an-explicit-group) and
[contributor agreement](../../CONTRIBUTING.md#verification) define the required
commands. Run these checks when changing their respective boundaries:

- Run `cargo xtask architecture` to verify crate dependency direction and
  ownership.
- Run `cargo sqlx prepare --check --workspace -- --all-targets --all-features`
  against the supported migrated PostgreSQL database to verify checked SQL
  metadata. Follow the [SQLx prerequisites](verification.md#prepare-prerequisites).
- For WIT changes, compare the candidate world with each supported released
  world for interface compatibility. Verify admission and invocation with a
  representative released guest.

The workspace runtime gate uses the pinned Nextest configuration with
retries disabled, reviewed resource groups, and isolated SQLx databases on the
supported PostgreSQL 18.6 service. Nextest runs each test in its own process.
Keep doctests in their separate Cargo gate. Report checks and prerequisites using
the [verification result rules](verification.md#execution-and-result-semantics).

The [FizzBee group](../../harness/model-based-testing/README.md) checks bounded
safety and requires reachable witnesses for both checked-in models.
`cargo xtask verify --group fizzbee` checks the models. Pair relevant witnesses
with Rust or PostgreSQL tests that exercise production entry points and compare
observable results. Record the model bounds when describing its evidence.

The deployment repository owns the
[installed-product qualification](https://github.com/stanimirivanov/fleetiq-deploy/blob/main/docs/operations/installed-product-qualification.md).
Run its `pnpm qualify:product` for applicable installed-product changes. It
proves browser sign-in and cookies through the TLS edge, synthetic device traffic
through the installed ingest path, and downstream delivery to a private fixture.
Platform suites separately prove route behavior, durable reply ordering, and
notification worker submission. Alertmanager HTTP acceptance alone gives
submission evidence.

## Adopting additional tools

Pilot one concrete capability at a time. Candidate work includes schema-guided
administrative workflows and replayable model traces against PostgreSQL. Start
with the existing router, fixtures, model checks, and acceptance gates. A pilot
earns a merge gate when it exercises a previously uncovered behavior, detects a
known bad result, produces sanitized evidence that another contributor can
reproduce, and has measured bounded runtime and a named owner. Use a disposable
environment and preserve the canonical test inventory during any runner change.

The approach draws on [Spotify's testing honeycomb](https://engineering.atspotify.com/2018/1/testing-of-microservices),
[Rainsberger's analysis of integrated tests](https://blog.thecodewhisperer.com/permalink/integrated-tests-are-a-scam),
and [Dodds's emphasis on behavior](https://kentcdodds.com/blog/write-tests).
