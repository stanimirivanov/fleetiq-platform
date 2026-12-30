# HTTP contract artifacts

## TL;DR

Baseline.53 adds [digest-pinned export](../../docs/operations/saved-dashboards.md#digest-pinned-export)
of published dashboard packages. Existing export clients remain compatible.

Baseline.52 adds [assigned layouts](../../docs/operations/saved-dashboards.md#assigned-layouts) and dashboards.personalize. Upgrade closed action readers before granting it.

Baseline.51 adds [portable dashboard packages](../../docs/operations/saved-dashboards.md#portable-packages) and five independent dashboard grants. Upgrade closed action readers before granting them.

Baseline.50 adds [dashboard presentation settings](../../docs/operations/saved-dashboards.md#presentation-settings) to the definition union. Upgrade readers before saving schema 4.

Baseline.49 adds the read-only, browser-protected [coordinated telemetry query](../../docs/operations/property-history.md#coordinated-dashboard-reads). Clients can continue using current, SSE, history and summary reads independently.

The backend owns this partial OpenAPI 3.1 description of `/api/v1`. It
publishes actor-scoped current tenant/action discovery, version discovery, bounded asset catalogue and exact asset reads,
immutable semantic definition publication/discovery, asset/device registration and ordered device reads, attributed relationship/binding
revision commands and exact revision reads, and bounded bitemporal relationship and
signal-binding snapshots. Other implemented routes remain outside this
client-facing subset. The additive baseline includes operator OIDC login,
callback, session discovery, and sign-out. Metadata reads use either browser
cookies or configured workload bearer plus current tenant `metadata.read` access;
publication, registration and revision commands require exact tenant `metadata.manage`. Protocol artifact storage/admission requires separate exact `protocol.manage`; baseline.13 expands the closed action vocabulary, so regenerate clients before delegating it. No existing grant is upgraded automatically. Registration atomically retains original actor/time evidence on exact retries; see [commissioning](../../docs/operations/metadata-registration.md). A server listener selects
exactly one mode. Operator discovery uses that same
authentication boundary and returns only the caller's current active tenant
grants, without requiring a tenant to be selected first. Baseline.21 corrects
the discovery action-array bound to all five supported grants; clients pinned to
the earlier three-action limit must regenerate before consuming such operators.
Baseline.22 adds explicit calculator configuration revisions and activation with
separate `analytics.manage`, expanding discovery to six exact actions without
upgrading grants. Regenerate clients before delegating the new capability.
Baseline.24 adds exact alert-rule head/revision reads and revision/activation
commands with independent `alerts.read` and `alerts.manage`. Discovery now admits
eight exact actions. Regenerate clients before delegation; existing grants are
unchanged. See [alert rules](../../docs/operations/alert-rule-configuration.md).
Baseline.25 adds the observed-alert queue, exact detail and bounded transition
history under alerts.read, linking to exact calculator evidence without implying
telemetry.read. See [alert reads](../../docs/operations/alert-reads.md).

Baseline.44 adds `getCalculatorInputHistory`. A client can follow one
[evaluation input](../../docs/operations/calculator-evidence.md#follow-an-input)
to the existing exact interpretation read under current `telemetry.read`.
Existing clients can keep their pins. Regenerate from the merged bundle
before adopting the new route.

Baseline.26 adds independent alerts.acknowledge, guarded exact-version commands and
optional transition acknowledgement annotations. Discovery now admits nine actions;
regenerate strict clients before rollout/delegation. See
[acknowledgement](../../docs/operations/alert-acknowledgement.md).

Baseline.29 adds operations.read-protected logical storage usage for accepted payloads,
decoded rows and semantic interpretation rows. Methods and unmeasured archive/export/physical
classes are explicit; totals are exact strings, never disk usage or billing.

Baseline.30 adds explicit 429 history-work budget rejection for configured tenants
on property history and exact provenance reads. Existing telemetry authority and
page/window bounds remain unchanged; disabled policies preserve unmetered reads.

Baseline.31 adds opt-in hot_and_restored history with explicit selected-manifest coverage
and restore/state-bound continuation. Legacy hot-only responses remain unchanged.
Regenerate clients before opting in; selected coverage is not interval completeness.

Baseline.32 adds operations.read-protected read-only retention preview/recheck, with
explicit bounded-sample protections and logical estimates. It grants no deletion authority.

Baseline.34 adds telemetry.read-protected numeric summary pages with exact strings,
explicit resolution/coverage and immutable revision-bound continuation. Raw history
is unchanged; reads select existing publications and never trigger production.
See [numeric downsampling](../../docs/operations/numeric-downsampling.md).

Baseline.35 adds authorized export creation/status/cancellation and same-origin
bounded attachments. All operations require current telemetry.read; creation and
cancellation additionally require existing operations.manage for the same actor and
browser mutation protection. No new grant vocabulary or public storage URL is added.
See [historical exports](../../docs/operations/historical-exports.md).

Baseline.37 adds paired manifest and restore generation parameters to exact
property provenance reads. Existing hot-only callers keep their response
semantics. Clients using restored inspection must regenerate from this baseline.

Baseline.38 adds a companion operations.read endpoint for logical committed
archive and retained export totals. The original storage-usage response keeps
its existing measurement classes. See
[storage accounting](../../docs/operations/lifecycle-storage-usage.md).

[The modular UI baseline](openapi/openapi.yaml) is the committed source of
truth, not output copied from a running instance. Paths and reusable components
live in adjacent domain and component files. The committed
[bundled JSON artifact](dist/openapi.json) is generated from that entrypoint
for Rust contract tests and downstream client/server tooling; do not edit it
by hand. A contract change updates the source, regenerates the bundle, and
checks both together. `info.version` tracks revisions of this documented
subset; the path major version remains v1.

The current configured bearer is a temporary server-side adapter for one
principal. The [browser identity boundary](../../docs/operations/browser-identity.md) uses
provider-neutral OIDC and same-origin server sessions. Native mobile identity
remains separate. Never embed the workload credential in a web or mobile
client.

Relationship snapshots are scoped to one asset. Target-binding snapshots are
scoped to one asset, and source-binding snapshots to one decoded signal.
Each uses explicit effective and known times, bounded pages, and an opaque
continuation cursor. These diagnostic reads are not a whole-graph query,
current semantic property-state projection, or live telemetry feed. Pinned
definitions identify the exact version named by an asset, relationship, or
binding. Synthetic examples are suitable for client fixtures.

When changing a described route, update the modular source, bundled
artifact, response examples,
server compatibility tests, and client-consumption plan in the same change.
A frontend should pin an exact merged backend commit or released artifact,
regenerate transport types, validate unknown payloads at its feature boundary,
and keep sample mode visibly separate from live data. Pinning this expanded
contract allows typed mock-driven UI work; connected UI activation requires a qualified OIDC deployment, provisioned
operators, and the frontend connection slice.

From the repository root, run `pnpm lint:openapi` to lint the modular source,
`pnpm bundle:openapi` to regenerate the committed standalone JSON, and
`pnpm check:openapi` to run sensor regression fixtures, lint, and verify the bundle is current. Rust contract tests read
the bundle at compile time; generate it before running those tests after a
source edit.

Bundle freshness compares exact bytes. The generated `dist/openapi.json` uses LF,
and [the repository attributes](../../.gitattributes) preserve those bytes on
Windows and Unix checkouts, including Git's `core.autocrlf=true` setting. Keep an
explicit checkout policy for generated artifacts compared byte for byte; do not
normalize their contents during verification. Regenerate with
`pnpm bundle:openapi` if an older working copy retains CRLF. The regression suite
requires Git and exercises fresh disposable checkouts under Windows-style and
LF-preserving settings. Both the repository-wide LF default and a narrower
artifact-specific LF rule are supported. A fixture-local attribute override
lets only the synthetic control file follow `core.autocrlf`; the bundle keeps
the copied repository attributes unchanged. This proves conversion is active
without assuming unrelated files use CRLF. Missing bundle LF protection and
noncanonical bundle bytes remain failing cases. The `text=auto` setting still
detects binary files; the LF policy applies to files Git identifies as text.

OpenAPI 3.1 uses JSON Schema 2020-12 for Schema Objects. Contract tests
validate examples against their schemas and compare covered examples with
in-process HTTP responses. They do not prove every undocumented route, every
database state, or every possible response variant.
## Maintaining modular ownership

Register each source file exactly once in the root path or component index.
Extension fields and incidental references do not count as registration.
Component keys match their filename and category. Path files use
`paths/<lowercase-kebab-domain>/<lowercase-kebab-resource>.yaml`; parameters
and headers use lowercase kebab-case names. The source tree contains only
regular `.yaml` files. Source entries, including ancestors inside the checkout,
cannot redirect through symlinks or Windows junctions.

Every reference names a contained source file using `./` or leading `../`
segments and forward slashes. Avoid absolute paths, remote URLs, URL-encoded
filenames, query options, redundant traversal, and filename casing changes.
Root index references name whole files; nested references may use JSON Pointer
fragments, whose resolution is checked by Redocly. Each registered resource
must resolve to its own source document. Whole-file aliases can hide an
intermediate reference edge when a resolver collapses their chain; express
schema reuse through explicit composition, such as `allOf`, instead.

Path and operation parameters reference registered parameter components.
Inline path schemas may contain at most fifteen expanded YAML mapping or
sequence entries. Nested entries count toward the budget, even in a one-line
flow mapping or when a YAML alias repeats a structure. Comments, scalar text,
and quoting do not add structural entries. Larger schemas belong in registered
schema components. Recursive YAML aliases fail; ordinary schema `$ref` reuse
remains supported.

The `x-fleetiq-event-data` SSE metadata is literal extension data. Its schema
pointers use `#/components/schemas/<Name>` against the assembled entrypoint;
Redocly deliberately does not resolve or rewrite extension payloads. Register
each named schema in the root index. Rust contract tests resolve every event
pointer and validate the published event examples against those schemas.

## Sensor regression tests

On Unix, `pnpm test:openapi` and `pnpm check:openapi` require `mkfifo` on
`PATH`. The CLI test creates a named pipe to verify that both bundle operations
reject it without reading or replacing it. Windows skips this test. Production
does not require `mkfifo`.

`pnpm test:openapi` runs database-independent Node tests without rewriting the
contract. The fixtures cover accepted YAML syntax, real root registration,
reference containment and casing, parameter extraction, schema complexity,
malformed YAML, symlinks/junctions, reference-chain ownership, and byte-exact
bundle freshness. Live Redocly fixtures use the repository configuration and
require the `fleetiq/layout` diagnostic for layout violations, so removing or
disabling the custom rule fails the test suite.

The layout rule uses Redocly's public parsed-document visitor API rather than
an independent YAML parser or line regular expressions. The
[OpenAPI CLI](../../scripts/openapi/cli.mjs) accepts one purpose (`lint`,
`check`, or `bundle`). All three validate the source path, use the pinned
Redocly installation and filter ambient `REDOCLY_CLI_*` options. The `check`
step compares fresh temporary output against the committed bytes. Only
`bundle` stages output beside the destination and renames it into place after
Redocly succeeds. Both clean temporary output on success and failure.
The existing two reviewed OAuth redirect suppressions remain unchanged. Only those exact rule/path/pointer exceptions are accepted; ignore files cannot suppress structural findings.
Failed launches, nonzero exits, missing output, and stale bundles fail the
check and never replace the committed artifact. `pnpm check:openapi` includes
these tests in the same OpenAPI gate used locally and in CI.
The structural walker visits the supported registered resource kinds and real
JSON Schema keyword containers. Media examples, named `Example.value`, schema
`const`/`default`/`enum`/`examples`, and specification extension payloads are
opaque JSON data, so reserved-looking property names do not become API rules.
The fifteen-entry budget still counts every expanded entry of an inline schema.
Named Example Object references and actual schema references remain resolved
and checked. Path parameter references must target registered files under
`components/parameters/`, including when a contained fragment otherwise has
a valid Parameter Object shape.

Redocly's documented `resolve.doNotResolveExamples` setting prevents singular
example payloads from being interpreted as references. Its public type-extension
metadata marks only literal annotation and extension values as nonresolvable;
existing normative field validators and `no-unresolved-refs` remain enabled.
Paired live fixtures prove literal data stays intact and missing real references
still fail. This is a traversal configuration, not an independent schema validator.

Baseline.5 adds actor provisioning, lifecycle administration, the actor catalogue,
and lifecycle audit under /api/v1/admin. Every operation requires exact current
platform identity.manage; browser mutations also require exact origin and CSRF
protection. See the [operating procedure](../../docs/operations/actor-administration.md)
for command retry and paging semantics. Existing operation IDs and payloads remain
unchanged.

Baseline.6 adds explicit attach/detach commands, actor-scoped current mapping pages,
and immutable external-identity audit under exact identity.manage authority.
[The operating procedure](../../docs/operations/external-identity-administration.md)
explains replacement, first-receipt retry, paired cursors, and subject-safe logging.
Existing operation IDs and payloads remain unchanged.

## UI compatibility and administrative contract pilot

The catalogue compatibility check reads the UI snapshot directly. It checks
the first page, follows its returned cursor to the second page, and checks the
401 response through the asset router with controlled downstream policy and
data. Every request includes the page limit. The scenarios use
the request shape of the [UI asset reader](https://github.com/stanimirivanov/fleetiq-ui/blob/d4c9b1af241ffeabb59b112ff318cf034066a70f/apps/web/src/features/assets/api/live-metadata-reader.ts).
For each request, the check validates the path and query parameter values and the actual response status,
media type and JSON shape against both bundles.

Use FleetIQ UI baseline `1.0.0-baseline.39` from the UI pin commit
[`d4c9b1a`](https://github.com/stanimirivanov/fleetiq-ui/blob/d4c9b1af241ffeabb59b112ff318cf034066a70f/contracts/http/source.json).
The pin records platform revision `a40217ae14c467ec91de163e46ced68590731f6b`,
artifact `contracts/http/dist/openapi.json`, and SHA-256
`da4bcd28f497adbbfd2ca10f6280cb233480190bc98ef54bd60211e3465d106d`.
Set the path to the snapshot in that checkout. The check limits the file read
to approximately 1 MiB and verifies the digest before parsing its schemas.

```bash
export FLEETIQ_UI_CONTRACT=/absolute/path/to/fleetiq-ui/contracts/http/fleetiq-v1-ui-baseline.openapi.json
cargo nextest run --locked -p fleetiq-server --lib --run-ignored only \
  -E 'test(asset_catalogue_matches_pinned_ui_contract)'
```

For the opt-in administrative pilot, follow the
[database and tool prerequisites](../../docs/development/verification.md#prepare-prerequisites)
with a disposable local PostgreSQL 18.6 instance. Run on Unix with Python 3.12
or later and uv. Python 3.14.7 and uv 0.13.7 were used for this evaluation. The
pilot uses a fresh migrated SQLx test database, an in-process application
router, and the loopback TLS OIDC issuer fixture. It follows login and callback
redirects, reads the operator session, then uses that session and the required
browser headers to provision a synthetic tenant. The catalogue read-back
returns the new tenant in the active state.

```bash
uv sync --locked --no-config --script scripts/schemathesis-pilot.py
cargo nextest run --locked -p fleetiq-server --lib --run-ignored only \
  --success-output immediate -E 'test(schemathesis_admin_pilot)'
```

### Validator comparison and decision

**Keep Schemathesis 4.32.4 as a locked, opt-in check.** The engines disagree
on a referenced identifier constraint. Running only Rust would also lose an
independent check of how an OpenAPI consumer selects response schemas and
decodes JSON. The existing router and database tests remain the merge gate.
Platform HTTP contract maintainers own this fixed workflow.

Rust makes the altered copies once, after the real router has returned.
Both validators use those same cases and `contracts/http/dist/openapi.json`.
Rust follows local response references, selects the operation's
`application/json` schema and supplies the bundle components to `jsonschema`
for nested references. Schemathesis loads the bundle independently and checks
the POST request body and both HTTP responses by operation. It also checks
the provision outcome and matches the requested tenant to an active entry.
Neither body schema alone establishes that cross-step relationship.

| Input on `/api/v1/admin/tenants` | Rust | Schemathesis |
| --- | --- | --- |
| Original POST request, POST 201 and GET 200 | Accept all | Accept all |
| POST request with a leading ASCII space in `tenant_id` | Reject | Reject |
| POST request with leading U+FEFF in `tenant_id` | Reject | Accept |
| POST 201 with unknown `outcome` | Reject | Reject |
| GET 200 with unknown `tenants[0].state` | Reject | Reject |
| GET 200 without `next_after` | Reject | Reject |

The U+FEFF probe exercises `AdministrationIdentifier` through the request's
`tenant_id` reference. Rust treats this character as whitespace for the
pattern's `\s` check, while the Python validator accepts it. This describes
the pinned engines only. No altered input reaches a handler.

Rerun the command above to see each control. Rust reports the instance and
schema paths (`#` denotes the document root). Schemathesis reports the method, case, response status when
applicable and validity. For example, `missing_cursor` must produce
`Negative control: GET 200 rejected after removing required next_after`.
The pilot omits raw validation errors and sends only synthetic bodies,
status and media type to the offline child. Writing and waiting share a
30-second deadline.

Three local runs after warm-up gave the following medians with Rust 1.100.1
in the test profile, `jsonschema` 0.66.1 and cached uv dependencies.

| Elapsed time | Rust | Schemathesis |
| --- | ---: | ---: |
| Bundle load and schema or operation preparation | 30.16 ms | 164.26 ms |
| Eight case checks | 0.21 ms | 2.19 ms |
| Whole validator call | 33.88 ms | 398.96 ms |

Setup starts at bundle loading. Case checks include diagnostics and any
lazy preparation. Schemathesis also builds response objects. The whole
Python call includes serialization, uv, interpreter startup, imports and
process exit. The Rust call includes cleanup in the test process. The
complete test including SQLx setup took a median 1.055 s. These measurements
describe the cost of this workflow and set no performance threshold.

## Platform-access administration

Baseline.7 adds exact platform grant/revoke commands, actor-scoped current grants,
and immutable platform-access audit under fresh platform.access.manage authority.
See [the operating procedure](../../docs/operations/platform-access-administration.md)
for delegation, pagination and uncertain self-revocation recovery. Tenant grants
and administration UI remain separate. Existing baseline.6 payloads are retained.

## Tenant administration

Baseline.8 adds tenant provisioning under tenant.provision and catalogue, lifecycle
and lifecycle audit under tenant.lifecycle.manage. Browser mutations reuse the
exact-origin/CSRF boundary. Provisioning is atomic with initial grants; retries
retain the original result without undoing subsequent administration.
See [the operating procedure](../../docs/operations/tenant-administration.md).
Existing baseline.7 paths and payloads remain unchanged.

Tenant-access administration adds three paths in baseline.9. All require fresh
exact tenant access.manage; platform authority never substitutes. Current grants,
atomic grant/revoke and immutable audit remain distinct. See the
[operator procedure](../../docs/operations/tenant-access-administration.md)
for retries, pagination, browser guards and final-administrator self-revocation.

Baseline.10 adds immutable definition publication and bounded collection/version
catalogues. Existing exact reads remain unchanged. See [semantic commissioning](../../docs/operations/semantic-definitions.md) for separate read/write permissions, content-checked retries and audit limits.

Baseline.14 adds protected revisioned device/channel protocol commissioning.
GET inspects current configuration; PUT receipts may resolve historical exact
retries and never roll back the head. See [route commissioning](../../docs/operations/protocol-route-commissioning.md).

## Ingestion diagnostics baseline

Baseline.15 adds `getDeviceIngestionDiagnostics` under exact tenant `protocol.manage`. It returns bounded durable processing evidence and sampled source identities; worker/connection liveness remain `not_observed`. See the [operator and measurement procedure](../../docs/operations/ingestion-diagnostics.md).

Baseline.40 adds `getDeviceMqttDiagnostics` at the opt-in `/mqtt` child path.
It nests the original closed snapshot unchanged and adds subscriber evidence
and sampled MQTT receipt identities. Existing clients can keep the baseline.39
pin. See [MQTT adapter evidence](../../docs/operations/ingestion-diagnostics.md#mqtt-adapter-evidence).

Baseline.42 adds `getDeviceCanroverDiagnostics` at the opt-in `/canrover`
child path under current `protocol.manage`. The base and `/mqtt` responses
remain unchanged. Existing clients can keep their pins. Before consuming
the new resource, pin the merged bundle, regenerate transport types, and
check absent stages, truncation, and expiry against the
[operator procedure](../../docs/operations/ingestion-diagnostics.md#inspect-canrover-recovery).

Baseline.43 adds `getDeviceIngestionFrame` under the same exact
`protocol.manage` grant. The [exact frame lookup](../../docs/operations/ingestion-diagnostics.md#look-up-one-accepted-frame)
returns one closed frame without changing recent diagnostics. Existing
clients may keep their pins. Regenerate from the merged bundle before
consuming the new operation.

## Property history baseline

Baseline.16 adds protected asset/property-version history windows and exact
interpretation provenance. Both require independently granted `telemetry.read`;
metadata or protocol grants imply no access. Integer/decimal values, binding
revisions and millisecond times are exact strings. Follow returned opaque
cursors with unchanged tenant/target/window; restart to discover late appends
behind a cursor. See [the operations contract](../../docs/operations/property-history.md).
Deploy readers/client types for this expanded action vocabulary before issuing
new grants. Online SQLx freshness, Rust/HTTP integration and OpenAPI gates run
in CI for this task at the owner's request.

Baseline.41 adds `estimated` and `anchored` to `event_time_basis` for
[CANRover boot-relative acquisitions](../../docs/operations/property-history.md#ordering-and-completeness).
Existing sources, tokens and grants keep their meanings. Before enabling
the pilot or migrating retained pilot messages, pin the merged bundle and
regenerate transport types. The UI owner must also extend the evidence model
and `parse-property-evidence.ts`. Strict clients on baseline.39 reject the
new bases. Require null device UTC, preserve the original receipt and use
the resolved event time for the binding cutoff. Verify history, exact
provenance, current and live responses against the two published examples,
both existing bases and an unknown-basis rejection. Scope rollout to
updated clients. Keep the pilot disabled for older consumers.

## Semantic graph baseline

Baseline.17 adds `exploreSemanticGraph` under the selected tenant/asset, using
current `metadata.read`. Explicit effective/known cutoffs, depth and independent
node/link limits govern a consistent bounded subgraph; truncation is mandatory
and no pagination/completeness claim across requests is made. Existing asset,
relationship and binding response shapes are reused. See
[the graph operations guide](../../docs/operations/semantic-graph.md).

## Current property snapshot

Baseline.18 adds `getCurrentPropertySnapshot` for one installed asset/property
version with fresh telemetry.read. The complete zero/one-item snapshot carries
tenant-scoped decimal generation/revision/processed counters, committed pending
work and evaluation-time freshness while reusing immutable history evidence.
No stream continuation or automatic correction retraction is promised. See the
[current-state guide](../../docs/operations/current-property-state.md).


Baseline.19 adds `streamCurrentProperty`, the exact-property `/live` SSE sibling.
Only snapshot/replacement events advance their opaque SSE id; terminal recovery
requires discarding the baseline. The response's `x-fleetiq-event-data` extension
publishes the five JSON data schemas while the wire content remains
text/event-stream. This is coalesced latest-state replacement, not replay of all
interpretations. See the [live protocol guide](../../docs/operations/property-live-updates.md).

## Fleet snapshot

Baseline.20 adds the dual-authorized tenant fleet read. Explicit property/version
mapping and encoding, unlocated asset states, conservative coordinate provenance,
whole-tenant inventory/coverage totals and bounded C-ordered pages follow
[ADR 0123](../../docs/adr/0123-expose-observed-fleet-locations-and-coverage.md).
The [operations guide](../../docs/operations/fleet-location-snapshots.md) defines
query context, quality/age, receipt-time exclusions and count semantics. No map,
health or installation qualification follows from publishing this contract.

Baseline.23 adds bounded calculator evaluation summaries, exact retained manifests
and separate ordered output pages under existing `telemetry.read`; values/times
remain exact strings and no new grants are implied. See
[calculator evidence](../../docs/operations/calculator-evidence.md).

Baseline.27 adds independent operations.read and bounded work-diagnostics reads.
Discovery admits ten exact actions; regenerate strict clients before delegation.
No prior grant implies this capability. See [operational diagnostics](../../docs/operations/work-diagnostics.md).

Baseline.28 adds operations.manage, bounded dual-authorized recovery preparation and
request-ID commands for failed work and queue pause/resume. Discovery admits eleven
actions; regenerate clients before delegation. See [work recovery](../../docs/operations/work-recovery.md).

Baseline.33 adds archived-history 409 responses after explicit hot reclamation, projection/archived preview protections and the trusted retention capability indicator. No HTTP deletion authority is added.


Baseline.36 publishes exact manifest restore requests and generation status.
Requests need current telemetry.read and operations.manage with the listener's
browser mutation guard. Status needs telemetry.read. Configured archive storage
and tenant lifecycle policy enable the bounded attempt. See
[ADR 0152](../../docs/adr/0152-expose-authorized-archive-restore.md).

Baseline.45 adds `getReplayAttempts` under current tenant `operations.read`.
The newest sixteen actual claims for one exact message carry independent
database and executor timing. Missing measurements stay null. Existing
`getWorkDiagnostics` responses are unchanged. Apply migration 0077 before
upgrading writers and readers. See [attempt semantics and retention](../../docs/operations/work-diagnostics.md#protocol-replay-attempts).

## Baseline.46

[Saved dashboard drafts](../../docs/operations/saved-dashboards.md) add latest and exact revision reads and a guarded append command. Tenant discovery now accepts up to fourteen explicit actions. Regenerate closed clients before granting dashboards.read, dashboards.create or dashboards.edit. Existing grants and property read requirements stay unchanged.

## Baseline.47

[Dashboard layout](../../docs/operations/saved-dashboards.md) adds schema version 2 with required standard or wide panel widths. Version 1 remains valid without widths. Update strict readers before saving the first version 2 document. Routes, grants and revision receipts are unchanged.

## Baseline.48

[Equipment templates](../../docs/operations/saved-dashboards.md#equipment-templates) add schema 3 to the existing draft endpoints. Regenerate closed readers before enabling writers. Save checks structure, distinct role IDs, at least one required position and the expanded panel bound. Target compatibility and authorization remain separate.
