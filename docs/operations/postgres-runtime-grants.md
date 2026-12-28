# PostgreSQL runtime grant contract

## TL;DR

FleetIQ deployment owns the executable PostgreSQL grants and installation
workflow. Select and qualify the deployment SQL revision with the exact
published backend image digest. Platform owns schema migrations, verified TLS,
and command compatibility with the documented privilege boundary. Coordinate
any new privilege requirement with deployment and verify the scoped commands
before the new pair is selected.

## Historical consumers and deployment handoff

The [#457 fixture](https://github.com/stanimirivanov/fleetiq-platform/issues/457)
still supports manual qualification. The tracked platform CI, image publisher,
runtime and peer repositories have no caller of its Node generator. Private
operator scripts must switch to the pipe below. Deployment
[#118](https://github.com/stanimirivanov/fleetiq-deploy/pull/118) checked the
manifest path, SHA-256 and migration head. Deployment
[#131](https://github.com/stanimirivanov/fleetiq-deploy/pull/131) replaced
that selection with `qualifiedSqlRevision`. The historical operator baseline
links the old instructions at `c2135d3f`.

Following [platform #459](https://github.com/stanimirivanov/fleetiq-platform/issues/459)
and [deployment #121](https://github.com/stanimirivanov/fleetiq-deploy/pull/121),
platform publishes no grant SQL artifact. The deployment release owner
[under #124](https://github.com/stanimirivanov/fleetiq-deploy/issues/124)
must independently qualify the exact image and deployment SQL revision before
selection. Keep same-attempt `publication.json` (`fleetiq-image-publication.v1`)
and `migrations.json` (`fleetiq-migrations.v1`, SHA-384 per migration and SHA-256
inventory digest). Verify ordinary and opt-in releases, rejection of stale,
altered or unauthorized evidence, protected package publication and compatibility
with earlier receipts. The fixture changes no installation or source pin.

Follow the [deployment identity runbook](https://github.com/stanimirivanov/fleetiq-deploy/blob/main/docs/operations/workload-database-identities.md)
to stage identities, fence writers, migrate, apply and verify deployment grants,
withdraw temporary access, admit workloads and retire old access. On interruption,
keep writers fenced, confirm the target, completed phase and ledger prefix, then
obtain fresh approval for the same reviewed inputs. Resolve a mismatch through
a reviewed forward fix or isolated recovery.

For CloudNativePG, set `sslmode=verify-full` and point `sslrootcert` at the
mounted database CA. Use the service DNS name covered by the server certificate.
Protected publication tests the migration and checked serving commands over
that connection. It also checks that migration rejects a missing CA file, an
unrelated CA, and an alias that reaches the server under the wrong hostname.

## Scope and authority

The contract covers checked serving, checked first-operator bootstrap, TCP
acceptance, durable replay, semantic interpretation, current projection,
analytics, notification delivery, and archive publication. The `commands` keys
are exact platform commands including required checked-schema flags. Combine
`common` with the one matching command. `schemas` grants USAGE, `select`,
`insert`, `update` and `delete` grant only the named table rights, `updateColumns`
grants UPDATE only on the listed columns, and `execute` identifies routines by
exact signature. PostgreSQL generates the declared identity values implicitly;
these runtime identities require no direct sequence rights for those inserts.
The contract adds no permissions for optional administrative Jobs.

Use a clean, dedicated FleetIQ database. The separate temporary migration
credential owns its schema and ledger. Apply `migrate` only with that identity
while all writers are fenced. Withdraw migration login and secret material after
checking the exact ledger and completing grants. Keep the ownership identity to
support future migrations. Give checked bootstrap its own restricted login and
withdraw it immediately after the bootstrap receipt is checked. Bootstrap uses
the normal checked command. Commission subsequent product state through the
authenticated product interface.

Runtime logins need different identities with no shared credentials. Provision
them without SUPERUSER, CREATEDB, CREATEROLE, REPLICATION or BYPASSRLS privilege,
without inherited roles or membership in the migration owner, and without
schema/object ownership or grant options. Review existing ACLs before rolling
out. Remove PUBLIC CONNECT and TEMPORARY on the dedicated database, CREATE on
`public`, and PUBLIC execution on application-owned routines in `analytics`,
`history`, `identity`, `ingestion`, `metadata` and `projection`. Explicitly grant
only the required named routines. Do not grant default table or sequence rights
to future objects. SQL authority is per command, while product code still owns
operator and tenant authorization.

PostgreSQL requires UPDATE privilege on at least one column for a row lock.
Where an existing immutability guard cannot supply that column, migration 0059
provides `runtime_lock_guard`, a constant virtual generated column. UPDATE on
that column permits `FOR SHARE` and `FOR UPDATE`. It does not allow the role to
change tenant lifecycle, replay checkpoints, or operator rule selection. The
migration adds columns and acquires DDL locks. Reserve a controlled migration
window before running checked processes with the new ledger.

The source transactions cross two invoker-trigger boundaries. A replay insert
into `ingestion.decoded_observations` must also enqueue `history.semantic_work`.
A semantic append to `history.asset_property_changes` must enqueue a projection
row and initialize its tenant head. The semantic writer also executes the
expression-index function `analytics.semantic_evidence_id`. Keep those rights
with the writer even when the receiving worker is stopped. Trigger failure
rolls back the parent write. Never grant an umbrella role to bypass it.

Before pairing 0074 and 0075 with a deployment SQL revision, qualify the
[history writer](semantic-worker.md#database-privileges),
[projector](current-property-state.md#privileges) and
[decoded writers](protocol-route-commissioning.md#inspect-canrover-observations)
against the new ledger. These roles need the scoped marker reads, row
locks and function grants in their runbooks. The 0059 fixture remains
historical.

## Verify the historical fixture

Prepare an owned disposable PostgreSQL 18 database named
`fleetiq_grant_contract_test`. Run the checked source revision’s normal `migrate`
command against that database with a temporary migration owner. Select a private
connection through psql's normal connection configuration. Run the fixture as
a disposable database administrator with `CREATEROLE` and the ability to apply
and test ACLs. Do not point it at an existing environment.

```bash
set -o pipefail
cargo xtask verify-postgres-runtime-grants |
  psql -X -q -v ON_ERROR_STOP=1 -d fleetiq_grant_contract_test -f -
```

Require both a successful pipeline and the final pass message. The Rust
command checks the exact [v1 manifest](../../contracts/postgresql/runtime-grants.v1.json)
(`fleetiq-postgresql-runtime-grants.v1`, head 0059) and the complete generated
transaction against reviewed SHA-256 pins before writing any SQL. Even
formatting changes require review. Run from the repository root of the matching
historical checkout when the schema advances. The tests isolate migrations
through 0059, while the operator command rejects a newer head. Changes to
`crates/postgres/src/history/retention/context.sql` or `candidates.sql` also
change the transaction. Requalify those queries against 0059 with the controls
below before updating either transaction digest. If they require a newer schema,
preserve the reviewed queries as historical fixture inputs. Never publish or
apply the output as provisioning SQL.

The fixture checks the complete successful migration ledger before ACL changes.
It uses one transaction, denies DDL and ledger writes for each restricted role,
exercises synthetic tenant locks and the replay, semantic and projection
handoffs, then checks archive bookkeeping, alert evidence and notification
checkpoint operations. It checks deferred constraints before rollback. Allow
ten seconds per statement and two seconds for locks. Retain the result with the
source revision, grant manifest SHA-256, PostgreSQL version and selected image
and migration inventory digests. The fixture grants no production credentials
and has no network or Kubernetes steps.

The fixture covers bounded database operations, so qualify complete command
runs, authenticated serving, credential withdrawal and capacity on the selected
installation before declaring installed acceptance. When a probe fails, capture
the exact denied object or missing ledger entry privately and compare it with the
reviewed source. A failed schema or privilege change requires a reviewed forward
fix or isolated recovery. Preserve successful ledger rows and retained data.

## Compatibility and recovery

At `e0423add` the old Node command produced the same bytes as the Rust pipe.
On disposable PostgreSQL 18.6 both passed with the complete ledger and rejected
a wrong database, altered checksum, failed or missing migration, missing replay
INSERT on `history.semantic_work`, and excess ledger UPDATE, schema CREATE or
database TEMP. To requalify, repeat these controls separately on disposable
copies, changing the emitted stream only for privilege controls. Cancel an
active statement just before rollback and require a nonzero pipeline status.
After every run compare roles, ACLs and rows against the initial state, then
rerun the positive case. No fixture role, grant or row should survive disconnect.

Sequence advances can survive rollback, including those for
`history.archive_jobs`, `history.work_reservations` and
`projection.pending_changes`. Discard the database after qualification.
For a producer rollback use a separate checkout at `e0423add` with its original
Node pipe and matching migrations on a fresh disposable database. This
comparison does not qualify installed TLS, credential withdrawal, throughput,
workload admission or a [protected image release](image-publication.md).
