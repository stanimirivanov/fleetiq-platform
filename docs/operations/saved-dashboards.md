# Saved dashboards

## TL;DR

Use the tenant dashboard API to create a draft and load its newest or an exact revision. Dashboard definitions contain ordered signal bindings. The viewer supplies the asset and reads each property through the existing current-value endpoint. No definition contains credentials, asset IDs, observations, execution instructions or implied access.

## Portable packages

Use `POST /api/v1/tenants/{tenant_id}/dashboards/{dashboard_id}/packages`
with a JSON `action` and only the arguments in `DashboardPackageCommand`.
Every request needs current `dashboards.read` in that tenant. Browser requests
also need the configured origin and CSRF header. The maximum body is 131072
bytes. A 403 means authorization failed. A 409 means the state, trust or
compatibility check failed. Refresh evidence before issuing a new command.

### Release a revision

1. Save a schema 3 template, optionally wrapped in schema 4. Mark at least one role and
   one signal as required. Verify labels, keys, units,
   instructions and publisher are public, contain no credentials or
   customer-specific details and suit the intended configurations. Preview
   required and optional equipment. The server validates structure and
   resource bounds. A human must review the meaning of free text and the
   suitability of display settings.
2. Use `status` with that revision to check the author and local audit record.
   A different actor with `dashboards.review` sends `review` with revision,
   public publisher slug and a short local change note. This freezes the
   exact public file. A correction requires a new revision.
3. An actor with `dashboards.publish` sends `publish` with the revision and
   reviewed digest. An actor with `dashboards.distribute` can now `export`
   that revision. Save the returned file string as exact UTF-8 bytes with
   no BOM, reformatting or trailing newline. The format 1 manifest contains
   publisher, dashboard ID, revision and definition only. Audit identities,
   notes, assets, bindings, permissions and readings stay local.

### Adopt a file

1. Independently authenticate the publisher and all 64 lowercase SHA-256
   hex digits through a trusted channel separate from file delivery. A
   digest received with the file proves no origin. This workflow relies on
   the two reviewers and channel integrity. There is no signing service.
   A customer reviewer with `dashboards.review` sends `approve` with publisher
   and digest for this dashboard. Each pin permits just one exact file.
2. All equipment commands additionally require `metadata.read` and a local
   asset ID. A separate actor with `dashboards.install` sends `inspect` with
   that file (up to 60000 bytes) and asset. Check the definition and reason,
   then explicitly `install`. Validation checks current type versions,
   positions, properties, units and bindings without querying observations.
   Empty reason means compatible. One version per publisher and revision
   can be installed. No assignment changes.
3. With `dashboards.assign`, use `library` for the latest 20 installations
   and 20 equipment events. Use `preview` with an installed digest to check
   the target again. Send `activate` with digest and current generation.
   Each accepted change advances one generation and applies only to
   authorized tenant readers of this equipment. Finer audience groups are
   outside this version. Telemetry and alert checks remain independent.
4. Use `resolve` with generation zero for the latest selection. Only a
   response at zero permits legacy draft fallback. A positive generation
   reads an exact historical selection under current access. Revalidate
   local bindings at use time because equipment can change after activation.
   Keep the selection unavailable on denial, errors or retirement.
5. For recovery use `rollback` with the current generation and a previously
   active compatible digest, or `retire` with the generation to stop using
   the package. Retirement preserves history. If trust is lost, suspend
   install and assignment grants, retire affected selections and review
   previously pinned digests before restoring access. Pins and audit records
   are append-only. A replacement needs new content and approval.

### Rollout

Migration 0082 expands the closed action lists under exclusive locks on the
grant and access change tables. Size the maintenance window for revalidation.
It creates empty lifecycle tables and grants nothing. Upgrade servers and
clients consuming action lists before enabling the five new actions. Use
assignment-aware readers before activation. To back out, stop new changes,
retire affected selections, revoke new grants and keep compatible readers,
schema and evidence. Old binaries cannot interpret the new access history.
Existing draft endpoints and revisions remain independent.

## Presentation settings

Schema 4 wraps a version 2 layout or version 3 template in `layout`. Each
entry of `views` corresponds to the panel at the same index, before role
expansion. Reorder them together. Choose `value`, `time_series`, `gauge`,
`status`, `table` or `timeline` in the view's `type`. A gauge also requires
strictly increasing signed 32-bit integer `min`, `warning`, `critical` and
`max` boundaries in the signal unit. Gauge bands are display guidance only.
Templates require numeric bindings for charts and gauges. For untyped layouts,
verify the resolved signal before plotting. Render `instructions` as inert
text (empty or up to 128 characters with no controls or surrounding whitespace).
The `alerts` boolean enables an independent alert list and conveys no rights.

Migration 0081 replaces the check constraint and revalidates existing rows
under an exclusive table lock. Allow a maintenance window proportional to table
size. There is no backfill. Upgrade every server and reader before enabling
schema 4 writes. On rollback stop those writes and use an earlier compatible
revision. Keep the migration and a schema 4 reader while those revisions exist.
An old server cannot decode them.

## First traction dashboard

An authorized client sends `PUT /api/v1/tenants/{tenant_id}/dashboards/traction/revisions/1` with JSON. A browser session requires the configured origin and `X-FleetIQ-CSRF` marker. The body limit is 32 KiB.

```json
{
  "schema_version": 1,
  "title": "Traction",
  "panels": [
    {"label": "Supply voltage", "property_id": "electrical.voltage", "version": 1},
    {"label": "Winding temperature", "property_id": "motor.temperature", "version": 1}
  ]
}
```

The versioned document accepts one through twenty panels. Each label, title and property identifier follows strict text rules. Property and dashboard keys exclude relative path segments. Encode identifiers as individual URL segments. The schema version describes the document grammar. Panel versions select exact property definitions. A save does not establish that a given asset supports the property.

- `dashboards.create` permits revision one. `dashboards.edit` permits consecutive successors. PUT returns only the accepted revision. A retry of identical content by the original author returns the same receipt. A gap or conflicting author or content returns 409. Fetch the latest draft before explicitly resolving a conflict.
- `dashboards.read` permits GET on the revision URL or on the dashboard URL without `/revisions/1`. The latter selects the highest revision. Responses include the original actor, database receipt time in Unix milliseconds and saved definition. They are never cached. No activation or publication is implied.
- Asset discovery requires `metadata.read`. Property snapshots require `telemetry.read`. Dashboard actions are independent of these rights and of each other. The platform rechecks the actor, active tenant and grant for each operation. Reads under different tenants never share a revision stream.

## Rollout and recovery

Apply migration 0078 first. It locks and revalidates the action constraints on grant and audit tables and adds an empty append-only relation in metadata. Schedule according to table size. No actor receives a new grant. The application uses its existing trusted database role and invoker privileges. Protect the database separately from HTTP callers. No public SQL access is required.

Upgrade every instance and any client with a closed action vocabulary before delegating dashboard actions. Earlier clients can reject the expanded tenant catalogue. A deployment that must keep an older client should isolate the trial until that client is compatible. Roll back the Web selection independently. Revoke new actions before withdrawing support, retain immutable audit and definition history, and use a forward fix for incompatible schema or action readers. An older binary can reject a newer migration inventory or retained actions.

See the [HTTP contract](../../contracts/http/README.md) and [Web M02](https://github.com/stanimirivanov/fleetiq-web/milestone/3).

## Responsive layouts

[Web M03](https://github.com/stanimirivanov/fleetiq-web/milestone/4) adds document schema 2 to the same endpoints. Document schema and saved revision are independent. The panel array defines reading order. Every version 2 panel requires a width. A standard panel takes one column. A wide panel starts on a new row and spans all available columns. Both fit a single column on a narrow display. Leave gaps in earlier rows to preserve order. Version 1 still omits widths and displays every panel at standard width.

```json
{
  "schema_version": 2,
  "title": "Traction",
  "panels": [
    {"label": "Winding temperature", "property_id": "motor.temperature", "version": 1, "width": "wide"},
    {"label": "Supply voltage", "property_id": "electrical.voltage", "version": 1, "width": "standard"}
  ]
}
```

Apply migration 0079 in a maintenance window sized for an exclusive lock and validation scan of dashboard revisions. There is no data rewrite. Upgrade all servers and strict readers including Web before enabling Studio or other version 2 writers. Earlier servers cannot decode these revisions. Saving is explicit and preserves prior revisions. To recover, disable new writers, keep compatible readers and append a reviewed version 1 successor if needed. Retain the migration and all historical revisions. Use a forward fix for incompatible readers.

## Equipment templates

[Web M04](https://github.com/stanimirivanov/fleetiq-web/milestone/5) adds schema 3. The root and component types are exact definition references. Each role pins a distinct outgoing relationship type by ID and version. Model a position using the same type across locomotives and successive installations. A type shared by two simultaneous outgoing edges is ambiguous. Never derive positions from asset IDs, display names or graph order.

```json
{
  "schema_version": 3,
  "title": "Drive",
  "root_type": {
    "id": "locomotive",
    "version": 1
  },
  "component_type": {
    "id": "motor",
    "version": 2
  },
  "roles": [
    {
      "id": "motor.1",
      "version": 1,
      "required": true
    },
    {
      "id": "motor.2",
      "version": 1,
      "required": false
    }
  ],
  "panels": [
    {
      "label": "Winding",
      "property_id": "motor.temperature",
      "version": 1,
      "width": "wide",
      "kind": "integer",
      "unit": "degC",
      "required": true
    },
    {
      "label": "Running",
      "property_id": "running",
      "version": 1,
      "width": "standard",
      "kind": "boolean",
      "unit": "",
      "required": false
    }
  ]
}
```

Repeat the panels in order for each configured position in role order. Use one to eight roles with at least one required position, one to twenty panels and at most eighty expanded panels. Each panel pins a property version, value kind and exact canonical unit. An empty unit means unitless. An absent optional position or sensor needs an explicit absence state. Ambiguity, mismatched types, missing required data and incomplete traversal block compatibility. A denial leaves compatibility unknown.

A successful append validates structure only. It never grants access to metadata or readings. At preview or display time recheck access, then resolve directed relationships and target signal bindings at the same effective instant and recorded cutoff. Intervals include their start and exclude their end. Check observations against both intervals and exact binding revision before displaying them. Never use a current snapshot as a historical reading. Installation and assignment revalidate the target independently.

Apply migration 0080 first. Allow for an exclusive lock and a scan of dashboard revisions without a rewrite. Deploy all servers and strict readers before enabling template writers. Versions 1 and 2 remain unchanged. For recovery disable template writes, retain the migration and compatible readers, and append a reviewed earlier-format successor where appropriate. Preserve all earlier revisions.
## Assigned layouts

Use the existing protected package command endpoint. Both commands recheck
dashboard read and metadata read for the active tenant. Personal access
also requires `dashboards.personalize`. Customer writes require
`dashboards.assign`. Neither grants telemetry access. Owner identity always
comes from authentication.

```json
{"action":"layout","asset_id":"engine","layer":"customer","revision":0}
```

Zero asks for the latest layer on this equipment. A positive revision asks
for exact history. The reply returns layer, revision, base assignment
generation, digest, original manifest and edits. An untouched layer has zero
revision and generation, null digest and manifest and no edits.

Send `save_layout` with that last revision, the current assignment generation
and digest and an array of all desired edits. Each one-based panel and field
appears once. For example `{"panel":1,"field":"width","value":"wide"}`.
Widths are standard or wide. Only customer edits may change a label. No
property, threshold, role or series changes are accepted. Empty edits append
a reset. A retry of the latest identical write by its author is idempotent.
A stale base or revision returns a conflict. Reload and reconcile before saving.
An assignment change keeps the old layer pinned to its original manifest for
comparison. Restore by reading history and appending reviewed changes against
the active assignment. Published bytes and historical selections never change.

Apply migration 0083 before the server. It takes exclusive locks and scans
the two closed action lists without a data rewrite. Schedule for the size of
grants and access history. Upgrade all readers before granting personalization.
Deploy Web after the server. To recover, disable new writers and grants,
retain the additive history and use compatible readers. A forward fix is
required for old action decoders after the new grant is recorded.

## Digest-pinned export

An offline renderer can require that the publication exactly matches a
reviewed release. Send this command on the protected package route with
the actual revision and SHA-256 from the release evidence.

```json
{"action":"export_pinned","revision":2,"digest":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"}
```

The existing export operation checks current dashboard read and distribution
rights in the selected tenant. It returns the file, publisher and digest only
for a published revision with the requested digest. A malformed pin is 400.
Absent, unpublished and mismatched releases return the same 409. A missing
grant returns 403 even for a wrong pin. Refresh release evidence and review
the selection again after a conflict. Verify the exact UTF-8 bytes before
conversion. A digest identifies the reviewed bytes and confers no authority.

Deploy this server before consumers request pinned exports. Disable those
consumers before reverting to a server without this command. Preserve the
ordinary export path for existing callers. Never silently retry a pinned
request as an unpinned one. There is no migration or new grant. No assigned
layout, telemetry, delegated login or external data connection is included.
