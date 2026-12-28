# Current property state and projector

## TL;DR

- Apply migration 0037 and reviewed role grants before resuming history writers.
- `fleetiq-server project-current` runs one bounded, checked-schema projector.
- The exact-property current endpoint requires fresh `telemetry.read`.
- Current rows, queue completion and revision commit together. The durable queue
  supplies retries after failed turns, including when a batch may have committed.
- Rebuild one active tenant with explicit private runtime configuration; it
  atomically advances generation/revision and preserves later pending commits.
- D06 and full-profile installation remain deferred. This is not live transport,
  device health, last-good value selection or automatic metadata retraction.

## Start and stop

1. Quiesce semantic writers for the reviewed migration window. Migration 0037
   backfills existing history and adds a history enqueue trigger; large history
   requires a planned maintenance window rather than an assumed online backfill.
2. Apply the complete reviewed chain with `fleetiq-server migrate` using the
   existing migration configuration. Do not give runtime workers DDL authority.
3. Install the reviewed database privileges described below, then resume writers.
4. Supply `DATABASE_URL` through private runtime configuration and start
   `fleetiq-server project-current`. It checks the exact embedded schema and
   opens no HTTP/device port; no OIDC or protocol executor is needed.
5. Stop with the ordinary termination signal. The worker stops waiting for its
   in-flight turn. Another worker can continue from the durable queue, which
   reflects any batch that committed.

Local opt-in composition, after migrating the existing database:

```bash
docker compose -f deploy/local/compose.yaml --profile projection up --build current-state
```

The HTTP image probe is disabled for this non-HTTP process. A running process
or empty pending queue does not establish source freshness or interpretation
coverage. Failed turns emit a bounded category without database/source data.

## Privileges

No migration grants new permissions to custom runtime roles. All projection
functions execute with invoker privileges. Review role grants before rollout:

- All [history writers](semantic-worker.md#database-privileges) need
  USAGE on `projection`, INSERT (`tenant_id`) on `projection.tenant_heads`
  and INSERT on `projection.pending_changes`. Grant SELECT and INSERT on
  `history.asset_property_changes`. For the queue trigger's `FOR SHARE`
  lock, add `UPDATE (runtime_lock_guard)` on that table only.
  For lineage grant SELECT on the five primary key columns and
  `canrover_message_id` of `ingestion.decoded_message_results`.
  Identity generation needs no sequence grant.
- The projector needs USAGE on projection, metadata, history and ingestion.
  Give it SELECT on `projection.eligible_changes`, the five primary key
  columns of `ingestion.decoded_message_results`, immutable history and
  bindings, tenant heads, pending changes and tenants.
  Grant DELETE on pending changes, UPDATE on the head's revision, processed
  count and scheduling instant, and SELECT, INSERT, UPDATE and DELETE on
  `projection.current_properties`. Even ordinary ticks need DELETE after
  0075. Give UPDATE on the `runtime_lock_guard` columns of metadata.tenants
  and history.asset_property_changes for row locks. Rebuild additionally
  needs INSERT (tenant_id) and UPDATE (generation) on tenant heads.
  Grant EXECUTE on `projection.project_next()` for ordinary ticks and
  `projection.rebuild_current(text)` only for rebuild.
- The HTTP runtime needs SELECT on projection, immutable history/source and
  installed-property metadata, plus its existing identity/access privileges.
- Checked process startup needs access to the migration ledger.

Use the installation's reviewed role provisioning. Do not grant blanket DDL,
SECURITY DEFINER elevation or permissions to unrelated consumers.

## Snapshot procedure

1. Authenticate through the existing same-origin browser session or configured
   server-side workload identity, or through the dedicated Kubernetes observer
   below. Every request requires current tenant `telemetry.read`.
2. GET `/api/v1/tenants/{tenant_id}/assets/{asset_id}/properties/{property_id}/versions/{version}/current`.
3. Retain the exact asset/property/version request scope and tenant projection
   generation/revision. Counters are decimal strings; do not coerce them through
   floating-point numbers. A generation change means a rebuilt baseline.
4. Inspect pending, items, quality, freshness and original provenance separately.
   No item means no materialized value for this known property. An uninstalled
   property returns 404; storage failure returns safe 500 rather than empty data.
5. Compare repeated reads only within the same tenant. These REST reads do not
   issue live cursors or establish global ordering. Use the separate
   [SSE live operation](property-live-updates.md) for scoped replacement/resume.

```mermaid
flowchart LR
    H[(Immutable interpretation)] -->|same commit| Q[(Pending reference)]
    Q --> P[Active tenant / locked bounded batch]
    P --> C[(Winner pointer + head + queue completion)]
    C --> S[Repeatable exact-property snapshot]
    H -->|immutable joins| S
    S --> UI[Quality + age + provenance]
```

## Dedicated Kubernetes observer

Enable TokenReview on the fenced observer backend by supplying all six process
settings. This mode is mutually exclusive with browser OIDC and configured
fixed-bearer authentication. Its only protected route is the exact current
property GET.

| Setting | Reviewed value |
| --- | --- |
| `FLEETIQ_KUBERNETES_TOKEN_REVIEW_API_ORIGIN` | HTTPS origin of the verified registered cluster API server. Supply the certificate's hostname or IP address and any required port. |
| `FLEETIQ_KUBERNETES_TOKEN_REVIEW_CA_BUNDLE` | Absolute mounted path to the cluster API CA PEM bundle. Platform uses only these roots and verifies the API server's identity. Restart the observer after updating the bundle so it loads the new roots. |
| `FLEETIQ_KUBERNETES_TOKEN_REVIEW_REVIEWER_TOKEN_FILE` | Absolute path to the observer Pod's projected reviewer credential. Mount the rotating file through its projected volume so each request can reopen it. |
| `FLEETIQ_KUBERNETES_TOKEN_REVIEW_IDENTITY_AUTHORITY` | Stable FleetIQ authority ID scoped to this verified registered cluster. |
| `FLEETIQ_KUBERNETES_TOKEN_REVIEW_SERVICE_ACCOUNT_UID` | Exact UID of the approved ServiceAccount that presents the protected GET credential. |
| `FLEETIQ_KUBERNETES_TOKEN_REVIEW_AUDIENCE` | Dedicated audience requested in the protected GET credential and in TokenReview. |

Provision the reviewer identity for `create` on
`authentication.k8s.io/tokenreviews`. The client of the protected GET presents
a separate ServiceAccount bearer scoped to the dedicated audience. Map the
configured authority and ServiceAccount UID to an active FleetIQ actor, then
grant that actor `telemetry.read` for the intended tenant.

Each admitted GET allows up to three seconds for a fresh, directly
authenticated API review. Each observer process admits up to eight reviews at once.
Excess requests receive the safe 500 response immediately. A completed
credential rejection or valid unregistered identity returns 401. An actor
without the tenant grant receives 403. An unavailable admitted review returns
the safe 500 response and records a bounded failure category in server
diagnostics. Keep TokenReview request and response bodies out of the cluster's
audit logs because they may contain the observer credential.

After enabling the mode, changing the CA bundle, or rotating credentials, run
the exact current property GET with the intended projected client credential
and confirm a 200 response. Readiness covers platform and database health.
The authenticated GET also checks Kubernetes trust, reviewer permission and
the current FleetIQ actor mapping and tenant grant.

To disable this scoped mode, remove all six settings from the dedicated
observer and restart it. The protected GET is then unavailable on that
listener. Remove the observer from the status client's routing and revoke its
`tokenreviews` permission when the deployment no longer uses it.

## Interpretation and age

For [CANRover](protocol-route-commissioning.md#inspect-canrover-observations)
first exclude all superseded decodes of each batch. A correction queues
old winners for reconsideration even if the new reading moves to another
asset or remains unresolved. Reconsideration advances the projection
revision without adding another processed history record.

Greatest eligible event time wins. Equal times compare message, package ID/version,
output index, binding ID/revision and time basis. Text uses byte order; revisions
and indices are numeric. Quality does not filter candidates: the newest invalid
value remains visible instead of silently showing older good data. Source and
canonical units are not converted by this projection.

Fresh means event age at most 30 seconds, stale means greater age and future
means the event lies after the server evaluation instant. Age never implies
asset condition, clock reliability or connection status. Pending refers to this
tenant's committed interpretation queue, including other properties; it does not
measure decoded backlog, retained unresolved semantics or upstream silence.
Metadata corrections append new interpretations but do not retract old targets
or rewrite history. Rebuild repeats these same rules, not today's bindings.

## Rebuild and recovery

1. Select the active tenant through the existing private runtime environment:
   set `FLEETIQ_PROJECTION_REBUILD_TENANT` to its exact tenant ID; retain the
   installation's private `DATABASE_URL`. Do not put credentials in arguments.
2. Coordinate with other operators so only one rebuild runs for the tenant.
   Record the tenant's generation and revision with the database procedure
   below. Run `fleetiq-server rebuild-current` as the reviewed database operator
   role.
3. If the command prints `current-state rebuild committed`, verify the advanced
   generation and revision with the same procedure. The processed count in a
   fresh property snapshot reflects the history visible to the rebuild, plus
   any work already applied by ordinary ticks.
4. `current-state rebuild aborted` means this attempt left the previous
   generation intact. Inspect the trusted cause before retrying.
5. `current-state rebuild commit outcome unknown` means PostgreSQL may have
   committed before the client lost the acknowledgement. Use the database
   procedure below to wait for settlement and reread the same tenant. If both
   counters advanced as described below, use the rebuilt state. If the rebuild
   did not advance the generation, inspect the cause before retrying. If the
   lock times out, the counters are unavailable, or the comparison remains
   unclear, keep the rebuild paused while investigating.
6. Resume or drain ordinary projection work. Facts committed outside the rebuild
   snapshot remain pending and can advance a later revision.

Configure `psql` to connect to the primary as the existing reviewed database
operator role using private libpq settings, such as a configured `PGSERVICE`
and passfile. Run this as one script to release the lock promptly.

```bash
psql -X --set=ON_ERROR_STOP=1 --set=tenant_id="$FLEETIQ_PROJECTION_REBUILD_TENANT" <<'SQL'
BEGIN ISOLATION LEVEL READ COMMITTED;
SET LOCAL lock_timeout = '2s';

SELECT tenant_id AS locked_tenant_id
FROM metadata.tenants
WHERE tenant_id = :'tenant_id'
FOR NO KEY UPDATE
\gset

SELECT generation, revision
FROM projection.tenant_heads
WHERE tenant_id = :'locked_tenant_id';

COMMIT;
SQL
```

The rebuild holds a shared lock on the tenant row through commit, including
when inserting its first head. The recovery lock waits for that transaction to
finish and briefly prevents rebuilds and ticks from starting on the selected
tenant while the counters are read. The existing grant on
`metadata.tenants.runtime_lock_guard` allows this row lock. If the tenant row
is missing, `\gset` stops the script before the head read. Use the result only
after the script succeeds. Zero head rows for the locked tenant means generation
and revision are both zero. A plain snapshot taken while the rebuild is still
finishing can show the old counters.

For an existing head, one successful rebuild advances the generation by one
and increases the revision. For a previously absent head, the first rebuild
commits generation 2 with a positive revision. History ingestion alone can
create generation 1. Ordinary ticks can increase the revision within either
generation.

Workers use at most 100 facts per turn and least-recently-served tenant
scheduling. Completed batches also count older interpretations that do not change
any winner. Revisions advance per committed batch, not per changed value.
The maintenance statement timeout is five seconds; a whole turn/rebuild has an
eight-second deadline. Large tenants may need a later staged rebuild design;
raising limits or disabling timeouts is not a recovery instruction.

## Verification and rollout

CI runs PostgreSQL and HTTP fixtures against the complete migrated schema,
online SQLx freshness and the full Rust/image gates. Local focused checks do
not qualify production capacity or installation. Revert the binary to stop using
the additive projection; preserve history and queue tables. Downgrading binaries
with strict older migration inventories requires the existing deployment
compatibility procedure, not manual ledger editing. See
[ADR 0121](../adr/0121-materialize-durable-current-property-state.md).
