# Saved dashboards

## TL;DR

Use the tenant dashboard API to create a draft and load its newest or an exact revision. Dashboard definitions contain ordered single-value panels. The viewer supplies the asset and reads each property through the existing current-value endpoint. No definition contains credentials, asset IDs, observations, execution instructions or implied access.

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
