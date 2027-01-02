# Current implementation state

## TL;DR

- [Digest-pinned export](../operations/saved-dashboards.md#digest-pinned-export)
  checks an exact publication before releasing its portable file.

- [Assigned layouts](../operations/saved-dashboards.md#assigned-layouts) retain customer edits and caller-private widths separately from published equipment packages.
- [Reviewed packages](../operations/saved-dashboards.md#portable-packages) support offline transfer of typed templates, local approval, compatible installation and independent equipment assignments with retained history.

- [Coordinated telemetry reads](../operations/property-history.md#coordinated-dashboard-reads) provide one authorized projection checkpoint or bounded event-time window for up to 100 signals. A bounded live queue absorbs short bursts without raising the eight-reader limit.

- Tenant-scoped [dashboard drafts](../operations/saved-dashboards.md) support immutable, consecutive revisions with implicit or explicit responsive panel widths, portable equipment templates and ordered presentation settings. Reading definitions and telemetry requires independent grants.

- M05-PR15 adds [explicit durable notification delivery](../operations/alert-notifications.md) to a configured Alertmanager endpoint, with generation fencing, bounded retries, restart refresh and resolved reconciliation. Remote HTTP acceptance and downstream receiver delivery have separate evidence. Installation packaging and product qualification are tracked in fleetiq-deploy.

- The [durable semantic worker](../operations/semantic-worker.md) now queues committed decoded outputs, pins binding selection and atomically appends history with fenced progress. Unresolved/exhausted outcomes remain retained; public history, durable current-property snapshots and authorized exact-property SSE now exist.

- [Bounded TCP ingestion](../operations/tcp-ingestion.md) now accepts explicitly
  configured identity-v1 channels through isolated live execution and fenced durable
  results. Identifier routing is not device authentication; D06 remains deferred.

- [Stateful protocol replay](../operations/protocol-replay.md) now persists exact
  accepted/pre-state inputs and fenced claims, and commits decoded effects and
  checkpoints atomically through an isolated Linux worker. Historical recovery never replies;
  D06 and full-profile qualification remain deferred.

- Kubernetes plan D02 adds source-owned immutable backend image qualification and explicit maintainer publication; no environment deployment is performed. See [image production](../operations/image-publication.md).

- Kubernetes plan D01 adds [explicit migration and checked runtime commands](../operations/runtime-and-migrations.md), deterministic embedded migration inventory and bounded mounted OIDC CA trust. Backend image production and explicit maintainer publication are implemented through D02. Environment packaging, activation and installed product qualification are owned by fleetiq-deploy.

- [Relationship and signal-binding commands](../operations/metadata-revisions.md)
  now expose attributed immutable appends and explicit corrections; their existing
  exact revision reads are included in the published HTTP baseline.

- The repository includes the first runnable backend composition root and a
  provider-neutral, PostgreSQL-backed identity and tenant authorization
  boundary. The `fleetiq-access` crate owns authentication and
  authorization policy and evidence; `fleetiq-identity` owns the actor, grant,
  tenant, and bootstrap use cases and ports. PostgreSQL supplies their adapters.
  The `fleetiq-metadata` crate owns asset-graph use cases and ports;
  `fleetiq-ingestion` owns durable acceptance, decoded-result persistence,
  and package-catalogue ports; `fleetiq-history` owns exact durable-observation
  semantic processing and the property-change append and exact read ports. Asset,
  semantic-definition, relationship, communication-device, and
  signal-binding operations consume exact
  authorization evidence. Configured-credential HTTP exact asset, bounded
  asset catalogue, communication-device, exact definition,
  relationship-revision, signal-binding-revision,
  bounded asset-relationship snapshot, bounded source-binding snapshot, and
  bounded target-asset binding snapshot queries use those boundaries;
  actor administration now exposes provisioning, lifecycle, catalogue, and audit
  HTTP operations; external-identity and platform-grant administration also have
  authenticated HTTP operations. Tenant provisioning, lifecycle, catalogue and
  lifecycle audit now have [HTTP administration](../operations/tenant-administration.md)
  under distinct exact platform permissions. Tenant grant/revoke, current grants
  and audit now require exact tenant access.manage independently of platform grants.
  The authenticated caller can
  discover bounded active tenants and exact current actions through
  [operator tenant discovery](../operations/operator-tenants.md); hints never
  replace independent per-operation authorization.
- Asset definitions, assets, relationships, devices, signal bindings, accepted
  messages, decoded results, semantic property changes, and protocol releases
  have PostgreSQL contracts.
- Protocol framing and processing are bounded and a versioned WIT component
  boundary is admitted and invoked through Wasmtime.
- Semantic resolution, calculator output, and `fleetiq-live` projection
  contracts exist; property-change append and exact reads are durable, and PostgreSQL calculator stores, checked runners and fenced scheduled work are implemented. Current-property materialization and authorized SSE consume durable state.
- Platform development Compose supports isolated loopback database/API and opt-in TCP processes. Normal installation topology and product qualification are tracked in fleetiq-deploy.
- The HTTP surface exposes version discovery and bounded problem details under
  `/api/v1`, plus optional authenticated and authorized exact asset, bounded
  asset catalogue, device, asset-type-definition, property-definition,
  relationship-type-definition,
  exact relationship- and signal-binding-revision reads, and a bounded
  bitemporal relationship snapshot for one asset, a bounded source-binding
  snapshot for one decoded signal, and a bounded binding snapshot targeting one
  asset.
- Exact platform authorization is distinct from tenant-scoped access, and an
  authorized command provisions a tenant, its initial access, and immutable
  audit evidence atomically.
- Platform administration now consumes action-typed evidence; a grant for one
  platform action cannot be routed to another protected use case.
- A one-time atomic bootstrap establishes the first platform operator, exact
  external identity, platform-access, identity-management, and
  tenant-provisioning grants, and immutable root audit fact;
  an explicit one-shot process command invokes it without opening an HTTP route.
- A backend-owned OpenAPI 3.1 UI baseline documents version discovery,
  bounded asset catalogue and exact asset reads, pinned semantic definitions,
  and bounded relationship and signal-binding snapshots. It remains a partial
  contract: live semantic state and some
  protected routes are not yet described. Browser OIDC login and operator
  sessions, tenant discovery, actor administration, external-identity
  administration, platform-grant administration, tenant provisioning/lifecycle,
  and tenant-access administration are included in the
  additive baseline.
- Immutable semantic definitions now have protected publication and bounded
  collection/version catalogues; exact metadata.manage and metadata.read remain
  separate. See [commissioning](../operations/semantic-definitions.md).
- Asset and communication-device registration now expose create-only HTTP commands with exact metadata.manage, atomic immutable actor/time evidence and content-checked retries; see [registration](../operations/metadata-registration.md).
- Calculator, alert and operational APIs are implemented as described below. Customer-provider and field-device qualification, archival completeness and production observability require target-specific evidence. Operator UI implementation and browser qualification are tracked in fleetiq-ui.

## Capability and verification boundaries

Implemented capabilities below describe merged platform source and its runbooks.
Verification identifies the exercised boundary. Production qualification requires
evidence for the selected provider, hardware, retained volume and deployment.

| Capability | Implemented boundary | Verification evidence | Remaining qualification |
|:--|:--|:--|:--|
| HTTP runtime | Checked serving, pool limits and bounded shutdown | [Database-lock/pool tests](../../crates/server/src/runtime/tests.rs) and [open-SSE SIGTERM test](../../crates/server/tests/http_shutdown.rs) | Target roles, provider trust and supervisor budgets |
| Ingestion | Commissioned TCP, fenced replay and durable semantic/current-state workers | [Measured TCP/storage fixture](../operations/ingestion-diagnostics.md) and [replay integration tests](../../crates/postgres/tests/replay.rs) | Device interoperability, channel security and installed load |
| Calculator storage | Immutable terminal envelopes and fenced scheduled completion | [Storage tests](../../crates/postgres/tests/calculator_evaluations.rs) and [work tests](../../crates/postgres/tests/calculator_work.rs) | Retention volume and installed worker capacity |
| Alerts and operations | Lifecycle, notification delivery, sampled diagnostics and audited recovery | [Lifecycle tests](../../crates/postgres/tests/alert_lifecycle.rs), [notification process test](../../crates/server/tests/notification_worker.rs) and operational runbooks | Installed routing/receiver behavior and recovery procedures |

The recorded [F-PR8 acceptance run](https://github.com/stanimirivanov/fleetiq-platform/pull/395)
passed all canonical checks, including 1,212 workspace tests with one existing
skipped test. It includes the F-PR2 shutdown and F-PR7 diagnostic changes.
Reproduce platform checks with the [verification guide](verification.md).

[Retained-history alert measurements](../operations/alert-selection-measurements.md)
record selector plans/buffers, latency and full worker turns, including late and
equal-end correctness. F6's measurement deliverable is complete. Choosing a
production history budget or a selector optimization requires target evidence.

Normal installation and product qualification are owned by
[fleetiq-deploy](https://github.com/stanimirivanov/fleetiq-deploy).
Operator UI and browser qualification are owned by
[fleetiq-ui](https://github.com/stanimirivanov/fleetiq-ui).

## Browser operator authentication

Provider-neutral OIDC authorization-code login and same-origin server sessions
are implemented. The backend validates signed identity tokens, resolves an
already provisioned actor, stores opaque credential digests in PostgreSQL, and
rechecks current actor mapping and tenant grants for every metadata read.
Cookie, expiry, callback replay, origin/CSRF, trust-domain reconfiguration, and
rollback policies are in the
[browser identity procedure](../operations/browser-identity.md).
The browser-safe contract supports connected UI consumers in fleetiq-ui. Customer
provider onboarding, public ingress and production deployment qualification remain
installation-specific responsibilities.

## Semantic metadata foundation

The domain and PostgreSQL adapters support:

- tenant-scoped immutable versions of asset types, property definitions, and
  relationship types;
- assets with internal identity, a pinned asset-type version, and typed external
  identifiers;
- revisioned, effective-dated relationships between tenant-owned assets;
- communication devices and ordered extensible endpoints; and
- revisioned, effective-dated signal bindings from device sources to exact
  asset property versions.

Repository operations enforce tenant-safe references, append order, bitemporal
selection, and validated row-to-domain reconstruction. The current model does
not prescribe locomotive, road-vehicle, refrigeration, or other industry
schemas.

## Protocol contracts and host policy

The protocol SDK and trusted host implement:

- bounded incremental framing over fragmented and coalesced input;
- bounded opaque connection state with atomic whole-state replacement;
- proposed replies with processing or durability release conditions;
- a two-stage framing and complete-frame processing contract;
- atomic validation of output counts, reply counts and bytes, and state bytes;
- ownership-preserving failure values for retry; and
- a bounded session turn that extracts and processes at most one frame.

The explicit Linux [TCP ingestion process](../operations/tcp-ingestion.md)
resolves configured identity-v1 handshakes through commissioned device/channel
routes and runs bounded durable sessions through fixed sibling executors. The
source-built [Teltonika package](../../packages/teltonika/README.md) supports an
IMEI handshake and TCP Codec 8/8 Extended subset, retaining source timestamps and
raw unknown IO. Component and real TCP/PostgreSQL fixtures cover ACK and durability
boundaries. Field-device interoperability and channel security need deployment
qualification.

The [synthetic MQTT gateway decoder](../../packages/mqtt-gateway/README.md)
has isolated payload qualification and trusted proposal checks. The
[MQTT first-receipt store](../operations/protocol-replay.md#mqtt-first-receipt-and-rollout)
commits the immutable origin, exact frame and stateless replay input together.
A freshly authorized exact retry recovers the original acceptance even after
completion. [MQTT commissioning](../operations/protocol-route-commissioning.md#mqtt-gateway-commissioning)
checks trusted deployment mappings and exclusive broker grants against
registered identities and active routes. Deployment supplies the evidence and
enforces broker policy. The opt-in [MQTT process](../operations/mqtt-ingestion.md)
checks isolated proposals and durable acceptance before subscriber ACK and
application receipt. Fenced replay validates origin-backed work independently.
[Recovery drills](mqtt-recovery.md) cover connection ownership, durable
retries and queue loss. Replay has no guaranteed tenant fairness bound.
This software profile does not qualify physical devices.

The opt-in [CANRover test route](../operations/protocol-route-commissioning.md#canrover-test-route)
checks independent broker grants, registered routing, commit authority and
each live effect for one synthetic device. The route library opens no listener.
The [isolated CANRover broker drill](../../harness/mqtt/README.md#run-the-isolated-canrover-transport-drill)
uses the separate FMS subscriber with a controlled commit, receipt, then
subscriber PUBACK. A separate [isolated boot test](../../contracts/mqtt/canrover/v1/VERIFY.md#isolated-boot-event)
validates an admitted CANRover guest and exact receipt inputs. The opt-in
[boot subscriber](../operations/protocol-route-commissioning.md#boot-acceptance)
commits the first publication and pending application delivery together.
It confirms authorized journal retries against complete stable bytes.
[Quarantine](../operations/protocol-route-commissioning.md#damaged-event-delivery)
retains damaged copies and pending operator alerts. A verified permanent
boot failure or conflict earns its own quarantine receipt. Unverifiable
damage leaves the key free. [Recovery](../operations/protocol-route-commissioning.md#recovery-delivery)
shares the original outcome across topics and quarantines verified stored
bytes on either ring. External alert delivery remains separate.
The [simulator drill](../../harness/mqtt/README.md#prove-the-first-canrover-receipt)
verifies both publisher versions through receipt loss, restart and
confirmation of the same pending event. The private
[retained state view](../operations/protocol-route-commissioning.md#retained-device-state)
orders device reports, tracks per-slot list evidence and reconciles queue
alerts independently of subscriber connectivity. The opt-in
[application handoff](../operations/protocol-route-commissioning.md#application-catch-up)
accepts events, device alarms and diagnostics while the tenant worker is
offline. The worker later commits each projection and its progress
together. [Device alarm reconciliation](../operations/protocol-route-commissioning.md#device-alarm-reconciliation)
preserves history across status changes and reboots.
[Sequence reconciliation](../operations/protocol-route-commissioning.md#sequence-reconciliation)
records bounded loss intervals after two eligible reports, independent
of consumer progress. [Boot clock evidence](../operations/protocol-route-commissioning.md#boot-clock-evidence)
resolves event, alarm and diagnostic acquisition times and supplies
bounded telemetry estimates. The opt-in
[synthetic battery decoder](../../contracts/mqtt/canrover/v1/VERIFY.md#synthetic-battery-catalogue)
verifies isolated observations against raw frames and retains separate FMS
evidence. The [equipment timeline](../../contracts/mqtt/canrover/v1/VERIFY.md#equipment-alarm-timelines)
derives alarm changes, silent measurements and unknown-ID events from
verified first revisions. The opt-in
[telemetry subscriber](../operations/protocol-route-commissioning.md#telemetry-custody)
commits the first revision, equipment state and ordered outbox with the raw
winner. With exact output grants the [normaliser](../operations/protocol-route-commissioning.md#normaliser-delivery)
resumes committed telemetry, equipment alarms and data events, including
confirmed losses, across interruptions. [Historical corrections](../operations/protocol-route-commissioning.md#decoded-corrections)
append higher revisions for better clock evidence or an explicit synthetic
catalogue selection. The first turn still determines equipment effects.
[Inspect and history](../operations/protocol-route-commissioning.md#inspect-canrover-observations)
resolve each battery reading against its installation at acquisition.
History retains earlier interpretations. Only the newest committed
decode of a batch can supply current state after projection.

## WebAssembly protocol components

The Wasmtime integration implements:

- raw artifact limits before compilation;
- rejection of undeclared host imports and unsupported table shapes;
- deterministic fuel and external wall-clock interruption;
- explicit approximate guest stack, linear-memory, and table limits;
- validated pointer-length transfer for the earlier core-module experiment;
- a versioned WIT world for framing and processing;
- exact-world admission with typed pre-instantiation bindings;
- host validation of lifted values; and
- fresh bounded stores and component instances for each invocation.

Admitted components retain their immutable package release and host-computed
SHA-256 artifact digest. PostgreSQL catalogue registration is implemented
separately from admission, including exact retry, immutable-content collision,
tenant-scoped lookup, and the complete unsigned artifact-size range. Device/channel activation and internal scoped routing are implemented;
the opt-in TCP listener consumes those routes. Artifact admission, commissioning and distribution require explicit operator selection. Source-built Rust guest authoring and conformance are implemented in the
[custom protocol example](../../examples/custom-protocol/README.md). An opt-in
identity world returns bounded, redacted external identity proposals; resolving
and authorizing those claims remains a separate host routing responsibility.

## Durable ingestion

The `fleetiq-ingestion` application capability and PostgreSQL adapters
implement two append-only boundaries:

1. accepted messages retain tenant, device, package release, receipt time, and
   exact wire bytes; and
2. decoded results retain one completion marker and the complete ordered set of
   typed observations per result. A CANRover battery message can have
   multiple verified results, one per immutable decode revision.

Both distinguish first append, exact retry, and immutable identity collision.
Decoded marker and child rows append atomically, including zero-output results.
Ingestion orchestration withholds decoded values and durability-gated replies
until their required append succeeds and returns exact pending work on failure.
A PostgreSQL recovery harness covers suppressed successful responses and exact
retry across both durability stages.

## Semantic and live contracts

The semantic resolver applies bitemporal bindings and exact property
definitions, returning explicit unresolved outcomes for missing or incompatible
configuration. Successful binding produces asset property change candidates
with event-time basis and deterministic interpretation identity.
Its read ports and snapshot query belong to semantic policy; PostgreSQL
implements the ports directly, and metadata re-exports the query for its
callers. `fleetiq-history` composes the resolver and an append-only
property-change port for one decoded observation with explicit event-time and
knowledge choices. It can load an exact tenant-owned durable observation before
processing it; absence, lookup failure, and unresolved attribution are distinct.
PostgreSQL verifies the candidate against durable decoded and binding facts
and records its exact interpretation identity and event-time basis. The
processor preserves unresolved observations and safe retry input. An exact
history read returns the immutable source, target, event time, and first-append
resolution context without re-resolving corrected metadata. A bounded keyset
page lists all immutable interpretations of one exact decoded output with a
shared source read. The durable semantic worker now owns fenced recovery and
atomic history completion; protected property-window reads remain separate.

Analytics contracts represent versioned calculator evaluations and typed
semantic outputs, plus bounded canonical input manifests, finalized event-time
windows, immutable configuration identities and logical replay keys. Terminal
classifications distinguish completion, insufficient evidence and bounded failure.
PostgreSQL stores and checked runners enforce immutable envelope, provenance and
atomic-completion invariants. The `fleetiq-live` crate owns full snapshots, forward-only
deltas, cursor continuity, and resnapshot reasons. A tenant-owned immutable first-party calculator registry and checked-schema
`register-calculator` command now persist exact input/output declarations.
Atomic terminal evaluation envelopes now persist pinned input references and
ordered calculated outputs with provenance checks and exact retry comparison; see
[calculator evaluation storage](calculator-evaluation-storage.md).
The checked-schema `calculate-once` command now runs the first-party window mean
with immutable preparation, explicit decimal truncation and atomic terminal append.
The same execution paths now support the versioned [median/MAD detector](../adr/0127-explain-window-mad-anomalies.md),
with exact explanation values, dimensionless 0/1 output and replayable input evidence.
The explicit checked-schema [analytics worker](../operations/analytics-worker.md) now
enumerates bounded fixed windows with durable cursors, database-clock claims,
three-attempt fencing and atomic terminal completion. Protected configuration revisions and serialized explicit activation now use
separate `analytics.manage` with metadata-read discovery. Protected
[evaluation/output evidence](../operations/calculator-evidence.md) now provides
bounded terminal summary pages, exact input manifests and separate output pages
under `telemetry.read`, without raw preparation expansion. Independent operations.read diagnostics and operations.manage recovery controls
are implemented. Installed UI qualification is tracked with the installation and
UI repositories. Protected
[alert-rule configuration](../operations/alert-rule-configuration.md) now retains
closed numeric-threshold-v1 revisions with independent alerts.read/manage grants
and optimistic selection, inactive by default. Missing evidence remains unknown;
the explicit analytics worker now persists event-time alert lifecycle transitions,
deduplicated evidence receipts and atomic notification intents. Historical/one-shot
evidence cannot create live transitions. Protected
[alert reads](../operations/alert-reads.md) now expose the observed queue, exact
pinned detail and bounded transition history with separate alerts.read authority.
Independent alerts.acknowledge now records immutable exact-version operator intent
with current-authority fencing and annotations on existing reads; it does not resolve
or suppress a condition. The opt-in [notification worker](../operations/alert-notifications.md) now delivers firing/resolved snapshots to an operator-configured Alertmanager endpoint with fenced leases, bounded retry and restart-safe reconciliation. Exact-property subscription transport now uses the authorized SSE boundary.

## Runtime and data

The workspace is Rust 2024 on Rust 1.100.1. PostgreSQL adapters are organized
by access, identity, metadata, ingestion, history and projection capability inside one crate. A
private codec keeps persisted platform and tenant action names consistent
across policy, administration, catalogue, and audit paths. PostgreSQL 18.6
stores metadata and ingestion facts under checked SQL migrations. SQLx macros validate queries
against a migrated database. Committed offline query descriptions permit
database-independent image builds while online checks remain authoritative.

The `fleetiq-server` process separates explicit migration, checked serving,
bootstrap and worker commands. `serve --check-schema` validates the complete
embedded migration inventory without DDL, exposes liveness and database-backed
readiness, and serves the protected versioned HTTP contract. Browser OIDC sessions
and configured workload bearer authentication are separate listener modes. See
[runtime and migrations](../operations/runtime-and-migrations.md).

The serving pool has a three-second acquisition limit and a five-second
PostgreSQL statement limit, with narrower transaction-local limits preserved.
SIGINT/SIGTERM starts one seven-second budget for HTTP drain, browser cleanup and
pool closure. Deadline expiry exits with status 1. Real database-lock, held-pool
and open-SSE subprocess tests cover these bounds. Interrupted writes can have an
uncertain outcome, so recovery inspects durable state before retrying.

The local Compose deployment builds that binary in a multi-stage image, waits
for PostgreSQL readiness, publishes both services only on loopback, and runs the
backend as a non-root user with a read-only filesystem and dropped Linux
capabilities. It is disposable development infrastructure rather than a
production manifest.

## Identity and tenant access

The domain defines a stable internal actor identity that does not encode an
identity provider. The access authorization service evaluates an explicit
actor, tenant, and action tuple through a consumer-owned policy port. Only an
allow decision produces typed, exact-operation authorization evidence; missing
grants and policy failures fail closed.
Tenant evidence also carries its action in its Rust type, so protected
metadata and access-administration use cases reject incompatible grants at
compile time.

PostgreSQL persists internal actor existence and exact tenant action grants. Its
policy adapter performs one complete-tuple existence query for each operation,
so a deleted grant affects the next decision without cache delay. Constraints
require valid existing actors and tenants, reject unknown actions, and prevent
duplicate grants. Integration tests cover actor, tenant, and action isolation,
revocation, vocabulary alignment, and durable constraints.

Tenant provisioning uses a separate platform authorization scope because no
tenant exists before provisioning succeeds. PostgreSQL persists the exact
`(actor_id, tenant.provision)` grant, and current-state policy evaluation makes
revocation effective on the next decision. Platform grants and tenant grants
do not imply one another.

The provisioning service consumes exact platform evidence and derives the
provisioner identity from it. One transaction records immutable provisioning
evidence, creates the tenant, and grants the existing initial-administrator
actor `metadata.read`, `metadata.manage`, and `access.manage`. Host-assigned
provisioning identity and tenant identity are both unique arbiters. Exact
retries return the durable outcome; changed content is a collision; concurrent
exact commands have one winner; and any failed reference rolls back every row.
The initial platform operator can be established once through a separate
unauthorized bootstrap boundary. One transaction claims an immutable singleton
record, creates the actor and exact external-identity mapping, and grants
the explicit `platform.access.manage`, `identity.manage`, `tenant.provision`,
and `tenant.lifecycle.manage` actions. Exact actor and identity retries resolve
safely,
including under concurrency; another bootstrap identity is rejected; and
dependent-write failure rolls back the claim. The
`bootstrap-platform-operator` process command
validates dedicated environment values, applies migrations, invokes this
capability without binding an HTTP listener, prints only its disposition, and
exits. No HTTP or deployment-job adapter invokes bootstrap.

An actor-provisioning service consumes exact `identity.manage` evidence and
derives its trusted provisioner from that evidence. One transaction creates the
stable internal actor, its exact initial external-identity mapping, and
immutable provisioning evidence. Provisioning ID, actor ID, and external
identity are independent idempotency arbiters; exact retries return the durable
outcome, changed content is a collision, and concurrent exact commands have one
winner. A new actor receives no platform or tenant grant implicitly.

Platform grant administration consumes exact `platform.access.manage`
evidence and derives its trusted administrator from that evidence. Grant and
revoke commands serialize through the bootstrap singleton, mutate current
state, and append immutable audit evidence atomically. Platform-scoped command
identities distinguish exact retries from changed-content collisions, and the
recorded effect distinguishes a state change from an already-satisfied request.
Revocation affects the next policy decision. The final
`platform.access.manage` grant cannot be revoked, preventing administrative
lockout while allowing authority to move after explicit delegation.

Platform-grant administration now has authenticated grant/revoke, actor-scoped
current-grant and immutable audit HTTP routes. Delivery retries retain first
receipt time; revocation preserves the final active administrator. See
[the operating procedure](../operations/platform-access-administration.md).

The same exact platform administration authorization protects bounded,
newest-first audit queries. Stable keyset cursors use recorded time and the
platform-scoped change identity, including deterministic ordering when several
commands share one timestamp. It also protects bounded current-state queries
for one selected actor's exact platform grants. Those pages follow stable
persisted action-name order and remain separate from immutable change history.

Actor lifecycle administration consumes exact `identity.manage` evidence and
atomically activates or deactivates a stable actor with immutable audit
evidence. Deactivation retains external identities, grants, and historical
references while making new exact identity resolution and current tenant or
platform policy evaluation fail closed. Activation restores those retained
paths. Global serialization preserves exact retry behavior and prevents
deactivation of the final active identity administrator or platform-access
administrator. The same exact identity-management authorization protects
bounded, newest-first lifecycle audit queries. Stable keyset cursors use
recorded time and the platform-scoped lifecycle change identity. Previously
issued typed authorization evidence is not recalled. The same exact identity
management authorization protects a bounded platform-wide actor catalogue
ordered by stable actor identity, with explicit active or deactivated current
state and no external-identity subject disclosure.

Actor provisioning, activation/deactivation, bounded actor catalogue, and bounded
lifecycle audit now have HTTP administration routes on configured authenticated
listeners. Each consumes exact current platform identity.manage evidence. Browser
commands share logout's exact-origin/CSRF guard; HTTP deliveries retain the first
durable host receipt time, while existing immutable commands keep strict time
equality. See [ADR 0100](../adr/0100-expose-actor-administration-over-http.md) and
the [operating procedure](../operations/actor-administration.md). Tenant
grant administration, tenant administration, and administration UI remain separate.


Tenant lifecycle administration uses a separate exact
`tenant.lifecycle.manage` platform action. One transaction activates or
suspends the stable tenant boundary and appends immutable audit evidence.
Suspension retains tenant-owned data and grants while fresh tenant
authorization decisions fail closed; activation restores the retained grants.
The bootstrap operator receives the new action explicitly, and later
delegation uses audited platform grant administration. Previously issued typed
authorization evidence is not recalled. The same exact lifecycle-management
authorization protects bounded, newest-first lifecycle audit queries. Stable
keyset cursors use recorded time and the platform-scoped lifecycle change
identity. It also protects a bounded platform-wide tenant catalogue ordered by
stable tenant identity, with explicit active or suspended current state.
Internal protocol handoff eligibility honors current tenant suspension.
The TCP process rechecks current tenant/route eligibility around bounded turns;
its [runtime procedure](../operations/tcp-ingestion.md) defines session limits and
shutdown behavior.

External identities use an exact trusted-authority and opaque-subject key that
resolves to one stable internal actor. Subjects remain case-sensitive and are
never normalized. One actor may have multiple mappings, but mapping existence
grants no tenant action. A provider-neutral application service now requires a
credential-specific authenticator to validate credentials before resolving the
external identity and producing typed authenticated-actor evidence. Rejected
credentials never reach identity resolution, and valid but unregistered
principals fail closed. Tenant authorization consumes that evidence and builds
its policy request internally, so a bare or caller-supplied actor identifier
cannot enter the public authorization API.

Identity administration consumes exact `identity.manage` evidence and derives
the administrator from it. Attach and detach commands serialize globally,
mutate the exact current mapping, and append immutable audit evidence in one
transaction. Exact retries preserve their original effect, changed-content
identity reuse is rejected, and an external identity already assigned to
another actor is never rebound implicitly. Detach cannot remove an actor's
final external identity. Deferred insertion assertions still require bootstrap
and actor-provisioning evidence to create the exact initial mapping, while that
historical evidence no longer permanently pins a mapping after an authorized
replacement.

The same exact identity-management authorization protects bounded, newest-first
queries over immutable external-identity change evidence. Stable keyset cursors
use recorded time and the platform-scoped change identity. Authorized results
retain the exact authority and opaque subject, while routine Rust debug output
redacts the subject. It also protects bounded current-state queries for one
selected actor's external identities, ordered by exact authority and subject.
Catalogue entry and cursor diagnostics redact the opaque subject, and the query
does not provide platform-wide principal enumeration.

External-identity attachment/detachment, actor-scoped current mappings, and bounded
change history now have protected HTTP routes. Each request rechecks exact current
identity.manage authority. Browser mutations use the shared origin/CSRF guard;
redelivered commands retain the original time and effect without undoing later
mapping changes. Detaching a session's login mapping invalidates its next request.
See [ADR 0101](../adr/0101-expose-external-identity-administration-over-http.md) and
[operations](../operations/external-identity-administration.md).

The application can grant or revoke an exact tenant action only with consumed
`ManageAccess` authorization evidence. Tenant and administrator identity come
from that evidence. Each host-identified command atomically changes current
grant state and appends immutable audit evidence containing its actors, action,
operation, recorded time, and state effect. Exact retries return the original
effect, different-content identity reuse is rejected, and concurrent commands
are serialized per tenant. The same exact authorization protects bounded,
newest-first audit queries. Stable keyset cursors use recorded time and change
identity, and repository tenant scope comes only from authorization evidence.

`fleetiq-metadata` application services now cover assets, immutable semantic
definitions, revisioned relationships, communication devices, and revisioned
signal bindings. Asset and device registration plus relationship and binding
revision append consume exact `ManageMetadata` evidence and reject aggregates
owned by another tenant before persistence. Definition publication derives its
tenant from the same evidence because definitions do not carry tenant identity.
Asset, definition, relationship, graph-snapshot, device, and binding lookup
consume exact `ReadMetadata` evidence and derive repository tenant scope from
that evidence, so callers cannot independently select a tenant. Neither action
implies the other.

In workload mode, one configured opaque bearer credential authenticates a single external
identity for exact asset and bounded tenant asset catalogue reads, the exact
asset's nested `/device` resource, exact asset-type, property-definition, and
relationship-type lookup, exact recorded relationship-revision lookup,
exact recorded signal-binding-revision lookup, a bounded asset-relationship
snapshot, a bounded source-binding snapshot, and a bounded target-asset binding
snapshot. In that mode, the process mounts those routes only when the token, authority, and
subject are configured together. The
current actor mapping and exact `metadata.read` tenant grant are checked on
every request before the metadata repository is called. Browser mode instead
uses the provider-neutral operator sessions described above. Customer provider
and deployment qualification and membership or role models remain future work.
Platform and tenant administration now have protected HTTP adapters. See the
[protected asset query procedure](../operations/asset-query.md),
[device query procedure](../operations/device-query.md),
[asset-type query procedure](../operations/asset-type-query.md),
[property query procedure](../operations/property-query.md),
[relationship-type query procedure](../operations/relationship-type-query.md),
[relationship revision query procedure](../operations/relationship-revision-query.md),
[signal-binding revision query procedure](../operations/signal-binding-revision-query.md),
[asset relationship snapshot procedure](../operations/asset-relationship-snapshot.md),
[signal-binding snapshot procedure](../operations/signal-binding-snapshot.md),
and [asset-binding snapshot procedure](../operations/asset-binding-snapshot.md).

The protected surface also includes calculator configuration/evidence, alert
configuration/lifecycle reads, acknowledgements and operational diagnostics/recovery.
The linked runbooks describe their distinct grants and bounds. Provider onboarding,
production infrastructure and service-level objectives require installation evidence.

## Deliberate limitations

- Field-device interoperability, authenticated/encrypted device channels and
  remote device commands need separately scoped delivery and qualification.
- Bounded history and graph APIs exist. Archival completeness, retention
  enforcement and production backup/restore/cost policy need installation evidence.
- Customer identity-provider onboarding, production SLOs, capacity, network policy
  and disaster recovery require target-specific qualification.
- The retained-history alert selector has a measured warm synthetic baseline.
  Production volume/budget qualification and any selector optimization remain open.
- Operator UI and normal installation status are maintained in fleetiq-ui and
  fleetiq-deploy, including their browser and installed product evidence.

The intended sequence is maintained in
[implementation milestones](../roadmap/milestones.md). Update this document when
a merged capability materially changes what the repository can do.

## Tenant-access HTTP administration

Exact tenant access.manage now authorizes grant/revoke commands, an actor's
bounded current grants and tenant-scoped immutable audit. Platform grants never
substitute. Commands preserve first durable receipt time and effect on retries;
strict timestamp commands retain their existing meaning. No schema change is
needed. Final tenant-administrator self-revocation remains possible; no platform
bypass or tenant recovery API is introduced. See the
[operator procedure](../operations/tenant-access-administration.md) and
[execution plan](plans/tenant-access-administration-http.md).

## Semantic definition commissioning

Original plan PR 8 exposes collection GET/POST and per-identity version catalogues
for asset, property and relationship types. Publication resolves exact complete
content on retry and rejects changed content under an immutable version. Existing
exact GETs and strict Rust insert behavior remain unchanged. Catalogues use one
bounded summary query; no migration or attributed publication audit is added.
See [ADR 0106](../adr/0106-publish-and-discover-immutable-semantic-definitions.md)
and the [execution plan](plans/semantic-definition-publication.md).

## Protocol artifact admission

Issue #317 adds tenant-scoped bounded PostgreSQL artifacts and explicit protected
registration/read/admission routes. Admission uses a supervised Linux worker and
retains exact release/world/policy evidence; ordinary metadata authority does not
permit it. Revisioned device/channel activation and scoped identity handoffs and the opt-in TCP listener are implemented. See the
[admission procedure](../operations/protocol-package-admission.md).

## Protocol device routing

Issue #319 adds exact admitted package/world selection per registered device and
host channel, immutable generations, historical retry receipts and explicit
retirement. Internal lookup constrains tenant/issuer/channel/decoder and revalidates
current eligibility before each bounded turn. Routing does not authenticate
peers or activate network listeners. See the [commissioning guide](../operations/protocol-route-commissioning.md).

## Bounded ingestion diagnostics

The opt-in [CANRover resource](../operations/ingestion-diagnostics.md#inspect-canrover-recovery)
separates subscriber and status observations, terminal outcomes, advisory
receipt latencies, quarantine, drop and loss ranges, application leases,
and the oldest pending outbox cursor. No liveness or hardware claim follows.

The ingestion service and PostgreSQL adapter expose an authorized, read-only 64-frame diagnostic snapshot and bounded observed-source discovery. Durable processing states do not imply process/socket health; both liveness fields are explicitly unknown. The [real TCP/PostgreSQL measured fixture](../operations/ingestion-diagnostics.md) records transport/storage throughput, ACK latency and process memory separately from excluded Wasm/vendor costs. D06 and full-profile infrastructure qualification remain deferred.

## Bounded property history and provenance

Delivery plan PR 22 (issue #333) adds exact tenant `telemetry.read`, typed history
services, an indexed set-based PostgreSQL page query with a five-second local
statement timeout, and protected HTTP history/provenance routes. Page sizes are
1–100 and mandatory half-open event windows span at most seven days. Cursors
bind exact target and window; pages preserve late-data limitations, all original
interpretations and precise string-encoded numeric values. See the
[property history guide](../operations/property-history.md). Authorized exact-property SSE is implemented as described below. Archive
completeness and target-specific D06/full-profile qualification remain separate.

## Bounded semantic graph exploration

Delivery-plan PR 23 (issue #335) adds metadata-owned graph budgets, traversal
and consistent-read ports, set-based PostgreSQL frontier queries, and protected
HTTP graph reads. Current `metadata.read` authority permits a root-scoped graph
at explicit effective/known cutoffs, with at most four hops, 100 assets and
200 links of each kind. Corrected revisions, cycles, self-links and shared
vertices retain their meaning; truncation is explicit and returned links have
closed endpoints. See [the operations guide](../operations/semantic-graph.md).
D06 and full-profile qualification remain deferred.

## Durable current property state

Delivery-plan PR 24 (issue #337) adds application-owned projection policy and
ports, transactional interpretation enqueue/backfill, bounded per-tenant atomic
batches, event-time/full-identity winner arbitration and consistent authorized
exact-property snapshots. `project-current` and explicit `rebuild-current` process
modes check schema without DDL. Rebuild advances generation/revision and preserves
later pending commits. The [current-state guide](../operations/current-property-state.md)
records role grants, deadlines, freshness, correction limits and recovery.
Inspector live activation is implemented in fleetiq-ui PR #89. D06 and full-profile qualification remain deferred.


## Authorized current-property SSE

Delivery-plan PR 26 (issue #339) adds one exact-property live operation with
scope-bound generation/revision ids, complete coalesced replacements, explicit
resnapshot/terminal controls and fresh authority around reads. The stream is
pull-driven, with bounded connection/payload/time budgets and no new SQL state
or background producer queue. See the [live operations guide](../operations/property-live-updates.md).
PostgreSQL, transport and Rust acceptance evidence is recorded per verified
revision; target-specific D06/full-profile qualification remains separate. Inspector activation is implemented in fleetiq-ui PR #89. This is latest-state
synchronization, not lossless history replay or a capacity/deployment qualification.

## Observed fleet locations and coverage

Product-plan PR 28 (issue #341) adds one dual-authorized tenant fleet read with
explicit exact-version coordinate mapping, conservative source/device-time
coherence, exact coordinates, unlocated asset rows and whole-tenant inventory /
projection coverage counts. Reads reuse existing metadata/history/current state
in a bounded repeatable view without new schema or a fleet worker. See the
[fleet snapshot guide](../operations/fleet-location-snapshots.md). Geodetic map
and overview consumers are PRs 29–30. D06 and full-profile qualification remain
deferred; no device-health or connectivity inference is provided.

## Operational diagnostics and recovery

Independent operations.read publishes bounded tenant work diagnostics. Notification
samples exclude completed reconciliation history and prioritize failed, then
eligible work before other unfinished positions. Counts and oldest eligible time
describe the sample. Worker liveness and notification seeding remain unobserved.
See [coverage, ordering and statement limits](../operations/work-diagnostics.md).

Independent operations.manage enables audited exact-work retry and tenant queue
pause/resume controls, with stable request receipts and monotonic fences.
[Rollout and recovery limits](../operations/work-recovery.md) require compatible
post-0051 workers and explicit grants. Pausing controls new claims/scheduling
while in-flight work retains its existing semantics.


## Verified archive publication

M06 archive-only processing now has explicit trusted one-turn composition, frozen
tenant-owned membership, existing work-budget admission and fenced manifest
publication after complete-object verification. Upload/commit interruption and
corruption are exercised against real PostgreSQL and pinned S3 infrastructure.
See [ADR 0144](../adr/0144-publish-verified-archive-manifests.md) for selection
bounds, retry semantics, policy fencing and retained-volume limits. No polling
worker starts automatically; hot evidence is retained. Restore, retention,
and installed-product qualification were separate slices.


## Bounded archived-evidence restore

M06 restore now has explicit trusted request/one-turn composition and temporary
tenant-owned staging of exact verified files. Request generations, attempt leases,
manifest membership, whole-object checks and tenant budgets gate atomic availability.
One-hour expiry/cancellation hide the copy; bounded cleanup preserves archive and
hot evidence. Real PostgreSQL/S3 tests exercise corruption and interrupted retry.
See [ADR 0145](../adr/0145-restore-archived-evidence-into-bounded-staging.md) for
bounds, shared-admission effects and rollout. History HTTP/query integration is
M06-PR8; automatic processing/cleanup and installed qualification remain pending.


## Explicit restored-history coverage

Property-history lists now opt in to a selected restore generation through
`hot_and_restored` mode. Verified staging and hot rows merge without duplicate
identities; coverage stays explicitly limited to the selected manifest. Cursor
scope includes restore generation and state, and unavailable selections cannot
continue. Legacy hot reads and exact provenance lookup retain their behavior.
See [the history guide](../operations/property-history.md) and
[ADR 0146](../adr/0146-query-restored-history-with-explicit-coverage.md).


## Read-only retention preview

Independent operations.read now publishes a bounded interpretation sample with
policy, verified-receipt age and conservative tenant-wide consumer protections.
Estimates cover potential logical projection fields only; lineage/idempotency
anchors remain retained and no reclamation is supported. Public sixty-second
context is rechecked against fresh state, never accepted as deletion authority.
See [the retention guide](../operations/retention-preview.md) and
[ADR 0147](../adr/0147-preview-retention-eligibility.md). Execution, precise
reachability and retained-volume/installed qualification remain later work.

## Explicit verified hot reclamation

M06-PR10 adds a private trusted one-manifest retention turn with separate current-
policy operator approval, complete provider verification, atomically excluded
consumer writers and immutable completion receipts. Only three hot projection
timestamps are cleared; identity/source/binding/manifest anchors remain. Current
projection winners and pending work stay protected. No migration, startup worker,
preview token or operations.read grant activates it.

Baseline.33 makes reclaimed hot history/provenance explicitly unavailable (409);
selected verified restore returns original evidence. New incomplete calculator
preparations fail closed, and current projection rebuild preserves protected winners.
Removed logical field bytes are not net/physical savings. See
[the operations guide](../operations/hot-retention.md) and
[ADR 0148](../adr/0148-reclaim-verified-hot-payloads.md). Installed/provider and
retained-volume qualification remain pending.

## Versioned numeric downsampling

M06-PR11 adds explicit trusted production of numeric-fixed-v1 snapshots over
epoch-aligned full buckets (seven days, 64 buckets, 100 unique interpretations).
Good samples contribute exact count/min/max/sum; mean is the exact sum/count pair.
Invalid/uncertain qualities remain in lineage/excluded counts. Values remain exact
normalized decimal strings; units/kinds are not coerced.

One repeatable-read capture combines hot evidence and an optional explicit ready
restore. Unavailable coverage fails rather than becoming empty output. Immutable
series/revisions preserve original input lineage; unchanged content reuses its
receipt and late evidence adds a revision without regressing a newer input set.
Existing budget/current-policy fences apply. No startup worker is added. See [the operations guide](../operations/numeric-downsampling.md)
and [ADR 0149](../adr/0149-produce-versioned-numeric-downsampling.md).
M06-PR12 exposes telemetry.read-protected bounded summary pages under HTTP baseline.34.
Range/resolution and selected manifest/generation are explicit; continuation pins
immutable revision and rechecks current grants. Exact strings and numeric_summary
representation distinguish derived buckets from raw history. Missing publications
return 404; malformed/cross-scope cursors return 400. No production or raw fallback
occurs. UI and installed/volume qualification remain later slices.

## Bounded historical exports

M06-PR13 adds explicit trusted request_export/export_once compositions with no
startup worker. A tenant-scoped idempotency key
freezes one exact property-version/window/optional restored-generation selection.
At most sixteen unique interpretations, seven days and one 2 MiB property-history-v1
file are accepted, without truncation or raw-history replacement. Asynchronous
workers verify the frozen file rather than re-querying current sources.

Pending/ready exports last at most one hour, consuming one shared slot and a
conservative 4 MiB allowance. Current policy, tenant, independent attempt and
commit-time fences protect publication. Cancellation/expiry remove availability;
uncertain running work retains quota until acknowledgement or lease expiry.
Exact retries preserve generation, membership and terminal state. See
[the operations guide](../operations/historical-exports.md) and
[ADR 0150](../adr/0150-produce-bounded-historical-exports.md).

M06-PR14 publishes baseline.35 export creation/status/cancellation and same-origin
GET/HEAD attachments. Every operation rechecks telemetry.read; mutations also consume
operations.manage for the same actor and browser mutation protection. Pending creation
starts a bounded one-turn worker. Downloads require separate tenant admission and
one of eight global transfer slots, with five-second/expiry deadlines, 2 MiB files,
64 KiB frames, fixed safe attachment headers and conservative partial-transfer cleanup.
HEAD reads metadata only. No public object URL, credential, new action vocabulary,
startup polling scheduler or UI is added. See
[ADR 0151](../adr/0151-deliver-authorized-export-downloads.md).


Baseline.36 exposes protected archive restore requests and exact-generation
status. Pending requests start a bounded one-turn attempt against configured
private archive storage. Exact retries preserve the original generation and
lifetime. See [ADR 0152](../adr/0152-expose-authorized-archive-restore.md).

The explicit `archive-worker` server command publishes verified archive
manifests for one configured tenant using existing storage inputs and lifecycle
admission. It checks the migrated schema before work and retains frozen
selections through shutdown. See [ADR 0153](../adr/0153-expose-executable-archive-worker.md).

The explicit `reclaim-once` server command exposes one verified manifest turn
for an existing approval. It checks the installed schema and reports a closed
outcome. See [ADR 0154](../adr/0154-expose-bounded-hot-reclamation-command.md).

The explicit `summarize-once` server command produces one versioned numeric
summary for a trusted operator target and reports the series and revision.
See [ADR 0155](../adr/0155-expose-one-shot-numeric-summary-command.md).

Baseline.38 adds a companion tenant operations.read endpoint for committed
manifest lengths and retained export bytes, with separate downloadable, pending
and expired classes. See [lifecycle storage usage](../operations/lifecycle-storage-usage.md).
