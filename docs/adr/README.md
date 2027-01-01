# Architecture decision records

## TL;DR

Use an ADR for durable choices that affect contracts, persisted meaning,
security, deployment topology, foundational technology, or several crates.
Accepted ADRs are historical records: supersede them instead of rewriting their
decision. The architecture pages describe the current system.

## Lifecycle

1. Copy [`0000-template.md`](0000-template.md) to the next zero-padded number
   and a short kebab-case title.
2. Use status `Proposed` while the decision is under review.
3. Change it to `Accepted` when the change is approved. When reconciling a
   proposed record, name the actual human approval or reviewed merge evidence
   in its status section. Implemented code, passing tests, or authorization to
   start work alone do not accept an architectural decision.
4. Use `Superseded by ADR NNNN` when a later decision replaces it, and record
   the reciprocal `Supersedes` reference in that later record. A later ADR may
   use a qualified `Supersedes` reference for a scoped refinement that does not
   replace the earlier decision's remaining lifecycle.
5. Use `Rejected` for a proposal retained to prevent repeated investigation.
6. When publishing the next record, add its index coverage and advance
   `LATEST_PUBLISHED_ADR` in `harness/xtask/src/repository/adr.rs`. This retained
   high-water mark makes deletion of the newest historical record detectable.

Do not renumber records. Correct spelling or broken links in an accepted ADR,
but do not rewrite its context, decision, alternatives, or consequences to make
history match the current system.

Write required headings, lifecycle and supersession metadata, and index entries
in plain Markdown. Raw HTML comments may explain authoring, but raw HTML
elements must not carry checked ADR fields.

## Required content

Every record states status, context, decision, consequences, and alternatives.
Include compatibility, migration, security, operational, and rollback effects
when relevant. Link the code, schema, or contract whose meaning the ADR governs.

The range links open the first record in that group; neighboring numbered files
contain the subsequent decisions. Search this directory by concept before
introducing a new record.

## Index

| Range | Decisions |
|:--|:--|
| [0001](0001-postgresql-sqlx-persistence.md) | PostgreSQL and SQLx persistence |
| [0002–0008](0002-decoded-observation-contract.md) | Telemetry, semantic resolution, accepted messages, property changes, analytics, and live projection |
| [0009–0020](0009-bounded-incremental-protocol-framing.md) | Host framing, session state, replies, Wasmtime limits, invocation, and transfer |
| [0021](0021-lock-revision-head-before-dependent-read.md) | PostgreSQL revision locking and fresh-snapshot reads |
| [0022–0028](0022-versioned-protocol-package-component-contract.md) | Versioned WIT component admission and bounded session invocation |
| [0029–0037](0029-append-accepted-messages-idempotently.md) | Idempotent raw and decoded ingestion durability and recovery |
| [0038–0040](0038-bind-admitted-components-to-release-and-artifact.md) | Protocol artifact identity and immutable release catalogue |
| [0041](0041-establish-single-backend-composition-root.md) | Backend composition root, runtime, and health surface |
| [0042](0042-establish-per-action-tenant-authorization-boundary.md) | Provider-neutral actor identity and per-action tenant authorization |
| [0043](0043-persist-exact-tenant-action-grants.md) | PostgreSQL actors, exact tenant action grants, and policy evaluation |
| [0044](0044-administer-tenant-grants-with-atomic-audit.md) | Authorized idempotent grant administration with atomic immutable audit |
| [0045](0045-handle-all-accepted-message-unique-arbiters.md) | Accepted-message idempotency across every unique arbiter |
| [0046](0046-map-external-identities-to-internal-actors.md) | Exact external identity mapping to stable internal actors |
| [0047](0047-require-authenticated-actor-evidence-for-authorization.md) | Authenticated actor evidence required by tenant authorization |
| [0048](0048-establish-versioned-http-api-boundary.md) | Versioned HTTP discovery and bounded problem details |
| [0049](0049-separate-platform-from-tenant-authorization.md) | Exact platform authorization distinct from tenant access |
| [0050](0050-provision-tenants-atomically-with-initial-access.md) | Atomic tenant, initial access, and immutable provisioning audit |
| [0051](0051-bootstrap-the-first-platform-operator-once.md) | One-time atomic establishment of the first platform operator |
| [0052](0052-invoke-bootstrap-through-an-explicit-process-command.md) | Explicit one-shot process command for controlled platform bootstrap |
| [0053](0053-provision-actors-atomically-with-initial-identity.md) | Authorized atomic actor provisioning with an initial external identity |
| [0054](0054-administer-platform-grants-with-atomic-audit.md) | Authorized idempotent platform grant administration with atomic immutable audit |
| [0055](0055-query-platform-access-audit-with-keyset-pages.md) | Authorized bounded platform access audit queries with stable keyset pagination |
| [0056](0056-administer-external-identities-with-atomic-audit.md) | Authorized external-identity lifecycle with atomic immutable audit |
| [0057](0057-query-external-identity-audit-with-keyset-pages.md) | Authorized bounded external-identity audit queries with redacted diagnostics |
| [0058](0058-administer-actor-lifecycle-with-atomic-audit.md) | Reversible actor activation with atomic immutable audit and recovery safeguards |
| [0059](0059-query-actor-lifecycle-audit-with-keyset-pages.md) | Authorized bounded actor lifecycle audit queries with stable keyset pagination |
| [0060](0060-administer-tenant-lifecycle-with-atomic-audit.md) | Reversible tenant suspension with exact platform authority and atomic immutable audit |
| [0061](0061-query-tenant-lifecycle-audit-with-keyset-pages.md) | Authorized bounded tenant lifecycle audit queries with stable keyset pagination |
| [0062](0062-query-tenant-catalogue-with-keyset-pages.md) | Authorized bounded tenant catalogue queries with stable keyset pagination |
| [0063](0063-query-actor-catalogue-with-keyset-pages.md) | Authorized bounded actor catalogue queries without external-identity disclosure |
| [0064](0064-query-current-external-identities-by-actor.md) | Authorized bounded discovery of one actor's current external identities |
| [0065](0065-query-current-platform-grants-by-actor.md) | Authorized bounded discovery of one actor's current platform grants |
| [0066](0066-enforce-capability-dependency-policy.md) | Executable package roles and direct workspace dependency policy |
| [0067](0067-enforce-repository-documentation-policy.md) | Executable documentation and repository policy |
| [0068](0068-enforce-supply-chain-policy.md) | Pinned dependency auditing, update review, and fixture-tool alignment |
| [0069](0069-own-semantic-read-ports-in-policy.md) | Consumer-owned semantic read ports without an application dependency |
| [0070](0070-extract-access-policy-boundary.md) | Authentication and authorization policy owned outside broad application orchestration |
| [0071](0071-type-tenant-authorization-evidence.md) | Action-typed tenant authorization evidence and compile-time use-case routing |
| [0072](0072-type-platform-authorization-evidence.md) | Action-typed platform authorization evidence and compile-time use-case routing |
| [0073](0073-extract-identity-application-capability.md) | Identity administration use cases and ports owned by a dedicated application capability |
| [0074](0074-extract-asset-graph-application-capability.md) | Asset graph use cases and ports owned by a dedicated metadata application capability |
| [0075](0075-extract-ingestion-application-capability.md) | Durable ingestion orchestration and ports owned by a dedicated application capability |
| [0076](0076-extract-live-projection-contracts.md) | Revisioned live projection contracts owned by a transport-independent crate |
| [0077](0077-organize-postgres-adapters-by-capability.md) | Capability-aligned PostgreSQL adapter modules and exact persisted action codecs |
| [0078](0078-retire-application-compatibility-facade.md) | Direct capability imports and retirement of the flat application facade |
| [0079](0079-protect-initial-asset-query.md) | Configured bearer credential and first authorized asset query |
| [0080](0080-expose-communication-device-detail.md) | Authorized communication-device detail nested beneath its asset |
| [0081](0081-read-exact-asset-type-versions.md) | Authorized exact-version asset-type definition query |
| [0082](0082-read-exact-property-definitions.md) | Authorized exact-version property-definition query |
| [0083](0083-read-exact-relationship-type-versions.md) | Authorized exact-version relationship-type definition query |
| [0084](0084-read-exact-relationship-revisions.md) | Authorized exact recorded relationship revision query |
| [0085](0085-read-exact-signal-binding-revisions.md) | Authorized exact recorded signal-binding revision query |
| [0086](0086-page-bitemporal-asset-relationships.md) | Authorized bounded bitemporal relationship snapshot for one asset |
| [0087](0087-page-bitemporal-source-bindings.md) | Authorized bounded bitemporal signal-binding snapshot for one decoded source |
| [0088](0088-page-tenant-asset-catalogue.md) | Authorized bounded tenant asset catalogue of summaries |
| [0089](0089-page-bitemporal-asset-target-bindings.md) | Authorized bounded binding snapshot targeting one asset |
| [0090](0090-persist-immutable-semantic-property-changes.md) | Append-only semantic property-change history with exact source lineage |
| [0091](0091-compose-semantic-history-processing.md) | One-observation resolution and durable append with aligned event time and exact retry |
| [0092](0092-process-exact-durable-decoded-observation.md) | Exact tenant-scoped durable observation lookup followed by semantic history processing |
| [0093](0093-read-exact-semantic-interpretation.md) | Exact tenant-scoped semantic history read with immutable source and binding provenance |
| [0094](0094-page-observation-interpretations.md) | Bounded keyset page of one decoded output's immutable semantic interpretations |
| [0095](0095-authenticate-browser-operators-with-oidc-sessions.md) | Provider-neutral OIDC and same-origin browser operator sessions |
| [0096](0096-enforce-external-dependency-ownership-and-lint-inheritance.md) | Exact external dependency ownership, nonmember path rejection, and shared lint inheritance |
| [0097](0097-protect-published-history-and-sensitive-artifacts.md) | Trusted-base migration immutability, pinned redacted secret detection, and policy ownership |
| [0098](0098-coordinate-reproducible-verification-and-evidence.md) | Authoritative verification inventory, explicit groups, reviewed CI generation, and metadata-only result evidence |
| [0099](0099-discover-current-operator-tenant-access.md) | Advisory actor-scoped current tenant and action discovery |
| [0100](0100-expose-actor-administration-over-http.md) | Actor administration HTTP with shared mutation protection and first-receipt retries |
| [0101](0101-expose-external-identity-administration-over-http.md) | Exact external-identity HTTP administration, bounded mapping/audit pages, and first-receipt retries |
| [0102](0102-expose-platform-access-administration-over-http.md) | Platform-grant HTTP administration with first-receipt retries and active recovery protection |
| [0103](0103-expose-tenant-administration-over-http.md) | Tenant provisioning and lifecycle HTTP with distinct platform permissions and safe first-receipt retries |
| [0104](0104-bound-parallel-rust-tests-and-cache-dependencies.md) | Bounded cross-binary Rust tests, explicit doctests, and trusted-main dependency caching |
| [0105](0105-expose-tenant-access-administration-over-http.md) | Tenant-scoped grant HTTP commands, bounded current grants and immutable audit |
| [0106](0106-publish-and-discover-immutable-semantic-definitions.md) | Immutable definition publication with content-checked retries and bounded version discovery |
| [0107](0107-register-assets-and-communication-devices.md) | Atomic asset/device registration with content-checked retries and original actor/time evidence |
| [0108](0108-expose-attributed-metadata-revision-commands.md) | Attributed immutable relationship/binding corrections with exact retry semantics |
| [0109](0109-separate-production-serving-from-schema-migration.md) | Explicit migration execution, no-DDL production serving/bootstrap and additive OIDC CA trust |
| [0110](0110-publish-qualified-immutable-backend-artifacts.md) | Source-owned build-once backend OCI images, migration inventory and explicit maintainer publication |
| [0111](0111-add-opt-in-protocol-identity-handoff.md) | Optional untrusted identity world and source-built guest conformance |
| [0112](0112-store-and-isolate-protocol-admission.md) | Immutable bounded protocol artifacts and isolated policy-versioned admission |
| [0113](0113-activate-revisioned-device-protocol-routes.md) | Revisioned admitted device/channel activation, scoped identity routing and session revalidation |
| [0114](0114-add-bounded-teltonika-protocol-component.md) | Source-built bounded Teltonika TCP decoding, source signals and gated ACK proposals |
| [0115](0115-persist-fenced-stateful-protocol-replay.md) | Exact stateful replay inputs, fenced recovery and atomic decoded checkpoint completion |
| [0116](0116-accept-bounded-durable-tcp-sessions.md) | Bounded live TCP ownership, isolated proposals and staged durable reply sequencing |
| [0117](0117-publish-bounded-ingestion-evidence.md) | Bounded operational evidence and observed-source sampling without inferred liveness |
| [0118](0118-run-durable-semantic-processing.md) | Durable semantic claims, pinned selection and atomic history completion |
| [0119](0119-expose-bounded-property-history.md) | Bounded telemetry-authorized property history and immutable provenance |
| [0120](0120-explore-bounded-semantic-graphs.md) | Snapshot-consistent bounded semantic graph exploration |
| [0121](0121-materialize-durable-current-property-state.md) | Atomic durable current-property projection, replay and authorized snapshots |
| [0122](0122-deliver-authorized-property-state-over-sse.md) | Demand-driven authorized SSE replacement delivery and scoped recovery |
| [0123](0123-expose-observed-fleet-locations-and-coverage.md) | Explicit observed locations and consistent fleet inventory/coverage reads |
| [0124](0124-pin-calculator-execution-evidence.md) | Bounded canonical input evidence, finalized windows and immutable calculator replay keys |
| [0125](0125-execute-pinned-window-means.md) | Durable one-shot input preparation and explicit bounded mean arithmetic |
| [0126](0126-schedule-fenced-calculator-work.md) | Durable fixed-window scheduling and generation-fenced completion |
| [0127](0127-explain-window-mad-anomalies.md) | Exact latest-point median/MAD anomalies with replayable evidence |
| [0128](0128-activate-calculator-configurations.md) | Authorized immutable calculator revisions and serialized activation |
| [0129](0129-read-bounded-calculator-evidence.md) | Bounded authorized evaluation manifests and ordered output pages |
| [0130](0130-configure-versioned-alert-rules.md) | Closed numeric alert grammar, immutable revisions and explicit optimistic activation |
| [0131](0131-evaluate-durable-alert-lifecycles.md) | Event-time lifecycle checkpoints, immutable evidence receipts and atomic notification intents |
| [0132](0132-publish-bounded-alert-reads.md) | Authorized observed-alert queue, exact detail, bounded transition history and evidence references |
| [0133](0133-acknowledge-exact-alert-versions.md) | Independent acknowledgement authority, immutable exact-version receipts and annotated reads |
| [0134](0134-deliver-durable-alert-notifications.md) | Destination-scoped durable Alertmanager delivery with bounded refresh and reconciliation |
| [0135](0135-read-bounded-operational-work-evidence.md) | Independent operational-read authority and bounded work evidence without health inference |
| [0136](0136-recover-work-with-monotonic-fences.md) | Audited operational retry and pause/resume with monotonic fencing and retained inputs |
| [0137](0137-prioritize-actionable-notification-diagnostics.md) | Notification diagnostics exclude completed reconciliation and prioritize failures and due work |
| [0138](0138-minimize-native-runtime-libraries.md) | Minimal Distroless runtime with explicit libgcc package evidence and unchanged vulnerability policy |
| [0139](0139-define-tenant-lifecycle-policies.md) | Explicit disabled-by-default tenant lifecycle policies and retained evidence protection contracts |
| [0140](0140-report-tenant-logical-storage-usage.md) | Tenant-scoped logical storage reconciliation with explicit methods and unmeasured classes |
| [0141](0141-enforce-tenant-history-work-budgets.md) | Transactional tenant history-work reservations, bounded HTTP execution and conservative expiry recovery |
| [0142](0142-encode-exact-archive-segments.md) | Bounded exact Parquet archive segments with tenant isolation and validated provenance |
| [0143](0143-store-immutable-archive-objects.md) | Create-only verified archive objects with bounded S3 transport and real provider qualification |
| [0144](0144-publish-verified-archive-manifests.md) | Frozen archive membership, durable fenced jobs and verified manifest publication |
| [0145](0145-restore-archived-evidence-into-bounded-staging.md) | Exact verified restore staging with request/attempt fences, expiry and shared tenant budgets |
| [0146](0146-query-restored-history-with-explicit-coverage.md) | Opt-in bounded restored-history union with explicit selected-manifest coverage and scoped continuation |
| [0147](0147-preview-retention-eligibility.md) | Bounded read-only retention assessment with conservative age/consumer protections and expiring context |
| [0148](0148-reclaim-verified-hot-payloads.md) | Explicit verified hot reclamation, retained anchors and atomic consumer/audit protections |
| [0149](0149-produce-versioned-numeric-downsampling.md) | Exact bounded numeric snapshots with immutable revisions, quality/coverage lineage and atomic admission |
| [0150](0150-produce-bounded-historical-exports.md) | Produce bounded historical exports | Proposed |
| [0151](0151-deliver-authorized-export-downloads.md) | Deliver authorized export downloads | Proposed |
| [0152](0152-expose-authorized-archive-restore.md) | Expose authorized archive restore | Proposed |
| [0153](0153-expose-executable-archive-worker.md) | Expose the executable archive worker | Proposed |
| [0154](0154-expose-bounded-hot-reclamation-command.md) | Expose a bounded hot-reclamation command | Proposed |
| [0155](0155-expose-one-shot-numeric-summary-command.md) | Expose a one-shot numeric summary command | Proposed |
| [0156](0156-read-provenance-from-selected-restore.md) | Read provenance from a selected restore | Proposed |
| [0157](0157-report-lifecycle-storage-usage.md) | Report lifecycle storage usage | Proposed |
| [0158](0158-expose-bounded-history-expiry-command.md) | Expose bounded history expiry cleanup | Proposed |
| [0159](0159-expose-selected-restore-history-membership.md) | Expose selected restore history membership | Proposed |
| [0160](0160-qualify-hardware-with-scoped-evidence.md) | Qualify hardware with scoped evidence | Proposed |
| [0161](0161-publish-original-frozen-export-bytes.md) | Publish original frozen export bytes | Proposed |
| [0162](0162-complete-identity-keyset-pages-in-the-application.md) | Complete identity keyset pages in the application | Proposed |
| [0163](0163-guard-live-delta-application.md) | Guard live delta application | Proposed |
| [0164](0164-bind-deferred-replies-to-durable-frame-acceptance.md) | Bind deferred replies to durable frame acceptance | Proposed |
| [0165](0165-validate-semantic-read-results.md) | Validate semantic read results | Proposed |
| [0166](0166-align-event-time-on-semantic-history-append.md) | Align event time on semantic history append | Proposed |
| [0167](0167-authorize-mqtt-delivery-and-receipts.md) | Authorize MQTT delivery and receipts | Proposed |
| [0168](0168-preserve-mqtt-first-receipt.md) | Preserve MQTT first receipt | Proposed |
| [0169](0169-isolate-synthetic-gateway-exports.md) | Isolate synthetic gateway exports | Proposed |
| [0170](0170-fence-canrover-route-authority.md) | Fence CANRover route authority | Proposed |
| [0171](0171-validate-canrover-boot-evidence.md) | Validate CANRover boot evidence | Proposed |
| [0172](0172-commit-canrover-boot-events.md) | Commit CANRover boot events | Proposed |
| [0173](0173-preserve-canrover-quarantine.md) | Preserve CANRover quarantine | Proposed |
| [0174](0174-settle-canrover-recovery.md) | Settle CANRover recovery against the original outcome | Proposed |
| [0175](0175-reconcile-canrover-state.md) | Reconcile CANRover state | Proposed |
| [0176](0176-consume-canrover-application-work.md) | Consume CANRover application work | Proposed |
| [0177](0177-reconcile-canrover-device-alarms.md) | Reconcile CANRover device alarms | Proposed |
| [0178](0178-reconcile-canrover-sequences.md) | Reconcile CANRover sequences | Proposed |
| [0179](0179-resolve-canrover-acquisition-times.md) | Resolve CANRover acquisition times | Proposed |
| [0180](0180-verify-canrover-battery-samples.md) | Verify CANRover battery samples | Proposed |
| [0181](0181-derive-canrover-equipment-alarms.md) | Derive CANRover equipment alarms | Proposed |
| [0182](0182-commit-canrover-telemetry.md) | Commit CANRover telemetry | Proposed |
| [0183](0183-deliver-canrover-normaliser-messages.md) | Deliver CANRover normaliser messages | Proposed |
| [0184](0184-correct-canrover-decoded-revisions.md) | Correct CANRover decoded revisions | Proposed |
| [0185](0185-attribute-canrover-observations.md) | Attribute CANRover observations | Proposed |
| [0186](0186-inspect-canrover-recovery.md) | Inspect CANRover recovery | Proposed |
| [0187](0187-fleetiq-tcp-record-custody.md) | Separate FleetIQ TCP record custody from frame acceptance | Accepted |
| [0188](0188-bind-delegated-logins.md) | Bind each synthetic specialist issuance to its original actor | Proposed |
