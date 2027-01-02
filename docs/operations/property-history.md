# Property history and provenance

## TL;DR

Use fresh tenant `telemetry.read` authority. Query one exact asset/property
version with a half-open event-time window of at most seven days and a page
size of at most 100. Follow returned opaque keys. Values and attribution remain
immutable; history pages are not a live snapshot or an archive-completeness
claim. [ADR 0119](../adr/0119-expose-bounded-property-history.md) owns the contract.

## Deployment and access

1. Apply the complete migration chain including `0036_property_history_queries.sql`.
   Its two indexes scan existing data and take ordinary transactional DDL locks;
   schedule a reviewed maintenance window for deployed large tables. It does
   not backfill values or change prior migrations.
2. Deploy all readers/client types supporting OpenAPI baseline.16 and the new
   closed `telemetry.read` action before issuing that action to any actor.
3. Use existing tenant access administration to grant exact `telemetry.read`.
   Neither `metadata.read`, `metadata.manage`, `access.manage` nor
   `protocol.manage` implies this permission. Tenant suspension, actor suspension,
   identity mapping and grant revocation are checked for every HTTP request.
4. Keep the database private. The runtime reader needs schema usage and SELECT
   on `history.asset_property_changes`, `metadata.signal_binding_revisions`,
   `ingestion.decoded_observations` and `ingestion.accepted_messages`, plus its
   existing current identity/access reads. Configure privileges through reviewed
   deployment policy; this migration issues no broad grants or RLS bypass.

## Query and inspect

The authenticated browser or configured workload client calls:

```http
GET /api/v1/tenants/tenant-a/assets/asset-a/properties/electrical.voltage/versions/1/history?start_at_ms=0&end_at_ms=3000&limit=50
```

`start_at_ms` is inclusive and `end_at_ms` exclusive. Both are canonical signed
64-bit Unix-millisecond decimal strings. The maximum span is 604800000 ms; the
server rejects overflow, reversed/empty windows, unknown parameters and page
sizes outside 1–100. Negative times are valid. The sample is synthetic, not a
recommended production date window.

The `changes` array contains complete interpretations. `next_after` is null at
the end; otherwise repeat exactly the same tenant, asset, property version and
window with `after=<returned token>`. The page size may change. Do not decode,
edit, persist as authority, or reuse the token in another query scope. Keys are
versioned opaque public identifiers, capped at 8192 ASCII bytes, not credentials.

Use an entry's `interpretation` token for its original provenance:

```http
GET /api/v1/tenants/tenant-a/assets/asset-a/properties/electrical.voltage/versions/1/interpretations/{interpretation}
```

The original source message/package/output, device/endpoint/signal, quality,
source unit, device/receipt times, exact binding revision, target property
version and first-resolution cutoffs are returned. Corrections never select a
replacement binding for this read. Raw wire bytes are omitted. Returned text
is untrusted device data; render it as text, never as executable markup.

Integer and decimal telemetry use tagged string values. Binding revisions and
all times are strings too. Clients must retain these exact strings or use an
appropriate arbitrary-precision type; never coerce them through JavaScript
`Number`. Boolean/text values use their native JSON kinds. Property versions
and decoded output indexes are u32 numbers.

## Ordering and completeness

For [CANRover v1](protocol-route-commissioning.md#inspect-canrover-observations),
`device_recorded` means direct device UTC. With boot-relative ticks the
source UTC remains null. `estimated` uses the bounded acquisition estimate
and `anchored` uses the boot's UTC correspondence. Both carry the resolved
frame acquisition in `event_at_ms` and `first_resolution_effective_at_ms`.
The original receipt is independent. Preserve a revision's exact provenance
using its token. A later interpretation can precede it in the time window.

Rows sort by event time then full interpretation identity. Two bindings or two
time policies for the same source are separate facts, even when their event
instants coincide. Ordering does not select a latest, best-quality or preferred
source, and no unit conversion is performed.

Pages are not a repeatable snapshot or an append watermark. A late interpretation
behind the cursor will not appear in continuation; restart the window to find
it. A new row ahead of the cursor can appear on a later page. Empty pages do not
prove that an asset/property exists, ingestion is healthy, or archival history
is absent. Unresolved semantic work has no resolved history entry.

```mermaid
flowchart LR
    Grant[Fresh telemetry.read] --> Window[Exact target and bounded event window]
    Window --> Join[Immutable history plus binding and decoded source]
    Join --> Page[At most 100 interpretations and continuation]
    Page --> Evidence[Exact original provenance]
```

## Inspect a restored interpretation

Use the existing interpretation URL with both `manifest_id` and
`restore_generation` as canonical positive integers. Use the interpretation
token returned by the selected history page. The exact read requires current
`telemetry.read` and returns the original provenance only if the interpretation
belongs to the selected, ready, unexpired restore and matches the requested
property target. Missing or unavailable selections return 404. A partial or
invalid pair returns 400. A selected read never falls back to hot history.
Omit both parameters for the existing hot-only lookup. Reclaimed evidence
still returns 409 in hot-only mode.

## Failure and recovery

All responses use `Cache-Control: no-store`. Authentication failures are 401;
missing authority is 403. Bad bounds/tokens/scope are 400; absent exact
interpretations or another target are 404. Empty history is a successful page.
Database failure/timeouts return a safe 500, never a fake empty success or SQL
diagnostics. Each page statement has a transaction-local five-second timeout;
page limits do not bound every index candidate scanned. Investigate repeated
failures using operator database diagnostics and query plans. Narrow the time
window; do not blindly retry or relax server limits.

After restoring infrastructure, the same read/key can be retried. No history
mutation or reinterpretation is required. Before reverting to a binary that
cannot parse telemetry.read, revoke those grants through audited access
commands and account for immutable audit rows carrying the new vocabulary;
a compatible forward binary is the supported recovery path. Keep migrations,
indexes and original history. D06, full-profile qualification, live state,
archival coverage and hardware qualification remain separate.


## Selected restored-history coverage

Use `mode=hot_and_restored&manifest_id=1&restore_generation=1` on the existing
history list, with the usual exact property version, seven-day window and page
limit. The manifest and request generation are explicit; reads create no restore
and perform no object-store scan. The response adds `coverage` with `hot=queried`,
archive state (`archived`, `restoring`, `restored`, or `unavailable`), requested
identities and `scope=selected_manifest_only`. Other manifests and the entire
interval are not certified complete. Empty results must retain those qualifications.

Continuations bind restore generation and coverage state as well as normal scope.
Expiry, cancellation or state changes require restarting (400 for an old cursor).
Unavailable selections issue no cursor; choose a valid restore or use hot mode to
page hot-only results. Original row identity/provenance and exact values remain.
No opt-in means the legacy response/token shape remains unchanged.

Opt-in reads enforce five seconds and 1 MiB even with disabled lifecycle policy.
Configured budgets need headroom for live staging bytes plus the existing 1 MiB
query allowance; 429 is explicit admission/output rejection. See
[ADR 0146](../adr/0146-query-restored-history-with-explicit-coverage.md) for merge
ordering, limits and compatibility.

Combined-history clients can send `include_restore_membership=true` with the
selected manifest and generation. The response adds `restored_row_indices`,
a sorted list of zero-based positions in that page's `changes`. A row present
in both hot history and the verified restore appears once and is marked as a
member. An empty list means no displayed row belongs to a verified selection.
The list describes the page snapshot. A subsequent provenance request still
checks current authority and restore availability.

## Coordinated dashboard reads

Use `POST /api/v1/tenants/{tenant_id}/telemetry/query` for one read-only
frame. Send JSON, the configured browser Origin and `X-FleetIQ-CSRF: 1`
in session mode. Workload mode uses the existing bearer identity. A fresh
tenant telemetry grant is required before reading and again before release.
Each exact property version must belong to the asset's installed type in
that tenant. Missing and out-of-scope targets both give `unavailable`.
Dashboard access and caller-supplied binding filters grant no permissions.
The current policy is tenant-wide and does not add individual asset ACLs.

Request 1–100 targets within 64 KiB. Identical keys coalesce in request
order. Conflicting binding filters fail the whole request. One repeatable
read returns a common evaluation clock and projection checkpoint. Poll
`live` for the projected current values. Replace the whole frame after
reconnection or a generation change. Pending work may lag committed history.

A `window` selects [start, end) in event milliseconds for up to seven days.
The read takes the newest floor(2048 / distinct targets) interpretations
per target plus a truncation sentinel. A supplied binding revision and
installation interval narrow that suffix before aggregation. Each series
returns up to eight exact matches, newest first. Numeric series split the
span into at most 64 columns, rounding width up to whole milliseconds.
Only good values matching the declared kind and unit enter extrema. Other
samples count as exclusions. Distinct interpretations can share a time.
An empty bucket carries no numeric inference. A partial series can omit
earlier evidence even in an empty bucket. Zoom to reduce truncation.
Any reclaimed evidence for the resource conservatively withholds the
window as archived. Use the existing history and restore paths for audit.

Eight requests per server can enter the read stage concurrently. When
these slots are full, up to 42 additional authorized live reads can wait
for at most 750 ms in arrival order. The waiting request holds no database
connection. Expiry or a full queue returns HTTP 429. Cancellation releases
the slot. Historical requests never wait for admission. Each queued read
checks current access again before reading. All frames recheck the caller
before delivery. Statements have a two-second timeout and grouped work
after admission has an eight-second deadline.
Window reads additionally use configured tenant history budgets. The response
cap is 1 MiB. On 429 back off and reduce columns, scope or interval. Treat
failed reads as interrupted evidence and discard data on denied access.
Deploy the additive API before enabling Web controls. Revert Web first.
No new migration, grants, worker or persisted cursor are required.

For capacity qualification, record the number of active sessions, frame
size, response distribution, 429 count, retries and terminal failures.
Replay the Web HTTPS workload against the exact release server. A single
router burst in the server tests checks response integrity and recovery,
without certifying installed throughput or sustained memory use. Limits
apply per server across tenants. If queueing degrades latency or fairness,
restore the prior compatible binary and retain client backoff.
