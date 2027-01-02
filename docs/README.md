# FleetIQ documentation map

## TL;DR

- Start with [CONTRIBUTING.md](../CONTRIBUTING.md), then use this map to load
  only the sources relevant to the task.
- Product intent, current implementation, architecture, engineering rules, and
  durable decisions have separate canonical homes.
- Update this map when a canonical source moves or a recurring task lacks a
  clear route.
- Rust API detail belongs in rustdoc; add a crate README only when that crate
  has an independent contributor or operator workflow.

## Purpose and authority

This page is the progressive-disclosure entry point for contributors and
coding agents. It routes readers to canonical sources rather than repeating
their policy. [AGENTS.md](../AGENTS.md) routes installed Matt Pocock workflows;
[CONTRIBUTING.md](../CONTRIBUTING.md) owns technical verification and safety.
See [issue tracker](agents/issue-tracker.md), [triage labels](agents/triage-labels.md)
and [domain docs](agents/domain.md) for skill configuration.

Read the rows that match the work. Do not bulk-read every guide or ADR. When a
change affects product behavior or a dependency boundary, always consult the
product scope and relevant architecture page.

## Route by task

| Task or changed area | Read before changing it | Verify or consult as needed |
|:--|:--|:--|
| Product vocabulary, supported outcomes, or non-goals | [Product scope](product/README.md) | [Current state](development/current-state.md), relevant [ADRs](adr/README.md) |
| Capability ownership, dependency direction, or deployment boundaries | [Architecture overview](architecture/README.md), [dependency rules](architecture/dependency-rules.md) | [Engineering standards](development/engineering-standards.md), `cargo xtask architecture` |
| Rust implementation, API design, or tests | [Engineering standards](development/engineering-standards.md), [testing standard](development/testing-standard.md) | Relevant capability page, `cargo xtask repository`, complete Rust gate |
| PostgreSQL schema, SQLx query, migration, or persisted meaning | [SQL migration criteria](development/sql-migrations.md), relevant persistence ADR | `cargo xtask migrations --base origin/main`, `.sqlx` metadata, database-backed quality gate |
| Protocol packages, framing, sessions, or Wasm execution | [Extensible ingestion](architecture/ingestion.md), [guest authoring](../examples/custom-protocol/README.md), [FleetIQ TCP framing](../packages/fleetiq-tcp/README.md), [Teltonika support](../packages/teltonika/README.md), [artifact admission](operations/protocol-package-admission.md), [route commissioning](operations/protocol-route-commissioning.md), [diagnostics and measured load](operations/ingestion-diagnostics.md) | Relevant ingestion ADRs and host-boundary tests |
| FleetIQ TCP wire major 2 | [Reviewed rc.3 distribution and consumer pins](../contracts/fleetiq-tcp/v2/README.md) | [Wire specification](../contracts/fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3/SPECIFICATION.md), [joint testing plan](../contracts/fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3/JOINT-TESTS.md) |
| Provisional MQTT software gateway | [Profile and synthetic examples v1](../contracts/mqtt/v1/README.md) | [Broker trust](adr/0167-authorize-mqtt-delivery-and-receipts.md), [first receipt](adr/0168-preserve-mqtt-first-receipt.md), [pilot research](development/mqtt-ingestion-research.md), [subscriber qualification](development/mqtt-client-qualification.md), [recovery evidence](development/mqtt-recovery.md) |
| Hardware qualification and capture evidence | [TCP hardware qualification](../contracts/hardware/README.md), [MQTT hardware evidence v1](../contracts/hardware/mqtt/v1/README.md), [CANRover hardware evidence v2](../contracts/hardware/mqtt/v2/README.md) | [Qualification decision](adr/0160-qualify-hardware-with-scoped-evidence.md) |
| Asset graph, signal binding, or property attribution | [Semantic asset graph](architecture/semantic-asset-graph.md) | [Telemetry processing](architecture/telemetry-processing.md), [durable semantic worker](operations/semantic-worker.md), relevant ADRs |
| Calculators, projections, or live telemetry behavior | [Telemetry processing](architecture/telemetry-processing.md) | [Semantic asset graph](architecture/semantic-asset-graph.md), relevant ADRs |
| Server composition, identity, authorization, or HTTP API | [Architecture overview](architecture/README.md), [current state](development/current-state.md) | [Security policy](../SECURITY.md), [browser identity](operations/browser-identity.md), relevant ADRs |
| HTTP response contract, client generation, or fixtures | [Backend-owned HTTP contract](../contracts/http/README.md), [OpenAPI maintenance skill](../.agents/skills/openapi/SKILL.md), [HTTP versioning ADR](adr/0048-establish-versioned-http-api-boundary.md) | Server contract tests and relevant protected-route tests |
| Bootstrap, deployment, readiness, or local runtime behavior | [Operations index](operations/README.md), [development guide](development/README.md) | [Backend image publication](operations/image-publication.md), [Runtime and migrations](operations/runtime-and-migrations.md), [Platform bootstrap](operations/platform-bootstrap.md), Compose smoke checks |
| Recurring repository sensor or modular HTTP contract work | [xtask scoped agreement](../harness/xtask/AGENTS.md), [HTTP scoped agreement](../contracts/http/AGENTS.md); load only the owning scope | [Scoped guidance policy](development/harness.md#scoped-guidance), repository and relevant sensor fixtures |
| Build, CI, repository policy, agent guidance, or developer experience | [Coding harness](development/harness.md), [harness protection](development/harness-protection.md), [verification inventory and evidence](development/verification.md), [development guide](development/README.md) | Structural, history, secret, bypass, and reviewed CI wiring checks; complete applicable gate |
| Dependency additions, advisories, licenses, sources, or update proposals | [Dependency rules](architecture/dependency-rules.md), [dependency management](development/dependency-management.md) | `cargo xtask architecture`, `cargo deny check`, `cargo machete --with-metadata --skip-target-dir` |
| Milestone or issue planning | [Milestones](roadmap/milestones.md), [issue tracker](agents/issue-tracker.md) | Relevant product and architecture sources |
| Vulnerability reporting or security-sensitive behavior | [Security policy](../SECURITY.md) | Relevant architecture and ADRs |

## Canonical collections

- [Product](product/README.md) defines users, vocabulary, goals, and non-goals.
- [Architecture](architecture/README.md) describes system boundaries,
  information flow, trust, and direct dependency policy.
- [HTTP contracts](../contracts/http/README.md) contain backend-owned client artifacts.
- [Development](development/README.md) contains setup, engineering, migration,
  current-state, and harness guidance.
- [Operations](operations/README.md) contains installation and runtime
  procedures.
- [ADRs](adr/README.md) record durable choices and their lifecycle.
- [Roadmap](roadmap/milestones.md) groups intended delivery into outcome
  milestones.
- [Security](../SECURITY.md) defines vulnerability reporting and expectations
  for security-sensitive changes. [CODE_OF_CONDUCT.md](../CODE_OF_CONDUCT.md)
  defines community behavior.

## Keeping the map useful

A change must update this page when it adds, moves, renames, or removes a
canonical source or creates a recurring task without a route. Avoid listing
short-lived implementation details. `cargo xtask repository` checks mechanical
documentation policy and repository-local links; semantic accuracy and stale
guidance still require review.

For bounded asset/property history and immutable evidence, use the
[property-history operations guide](operations/property-history.md) and
[ADR 0119](adr/0119-expose-bounded-property-history.md).
For the opt-in synthetic listener see [private specialist history](operations/private-specialist-history.md).

For bounded metadata exploration, use the
[semantic graph operations guide](operations/semantic-graph.md) and
[ADR 0120](adr/0120-explore-bounded-semantic-graphs.md).

For durable current-property materialization, authorized snapshots and atomic replay,
use the [current-state operations guide](operations/current-property-state.md) and
[ADR 0121](adr/0121-materialize-durable-current-property-state.md).

For demand-driven current-property SSE, scoped resume and recovery, use the
[live operations guide](operations/property-live-updates.md) and
[ADR 0122](adr/0122-deliver-authorized-property-state-over-sse.md).

For selected numeric alert rules and durable evidence-driven lifecycle execution,
use [alert lifecycle operation](operations/alert-lifecycle.md) and
[ADR 0131](adr/0131-evaluate-durable-alert-lifecycles.md).

For authorized observed-alert queue/detail and bounded transition history, use
[tenant alert reads](operations/alert-reads.md) and
[ADR 0132](adr/0132-publish-bounded-alert-reads.md).

For audited alert operator intent and exact-version command retry semantics, use
[alert acknowledgement](operations/alert-acknowledgement.md) and
[ADR 0133](adr/0133-acknowledge-exact-alert-versions.md).

- [Alert notifications](operations/alert-notifications.md): explicit trusted delivery worker and bounded incident convergence.

- [Operational work diagnostics](operations/work-diagnostics.md): independent operations.read, sampled work states and coverage limits.

- [Audited work recovery](operations/work-recovery.md): exact-generation retries, queue controls and quiescent rollout.

For conservative read-only lifecycle eligibility and protected anchors, use the
[retention preview guide](operations/retention-preview.md) and
[ADR 0147](adr/0147-preview-retention-eligibility.md).

- [Verified hot-payload reclamation](operations/hot-retention.md) and [ADR 0148](adr/0148-reclaim-verified-hot-payloads.md) describe explicit approval, archived coverage, audit and rollback.

- [Versioned numeric downsampling](operations/numeric-downsampling.md) and [ADR 0149](adr/0149-produce-versioned-numeric-downsampling.md) cover explicit summary production, exact arithmetic and immutable source coverage.

- [Bounded historical exports](operations/historical-exports.md) and [ADR 0150](adr/0150-produce-bounded-historical-exports.md) cover frozen exact selections, shared admission and artifact expiry.

- [ADR 0151](adr/0151-deliver-authorized-export-downloads.md) and the [export operations guide](operations/historical-exports.md) cover current authority and bounded same-origin attachments.
