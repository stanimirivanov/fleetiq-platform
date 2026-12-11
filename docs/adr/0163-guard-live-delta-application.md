# ADR 0163: Guard live delta application

## Status

Proposed, 11 December 2026.

Supersedes: ADR 0008 (cursor application API only). Superseded by: none.

## Context

[ADR 0008](0008-revisioned-live-projection-contract.md) requires exact base
revision matching and advancement after successful application. The
`RevisionCursor::advance` API checks the base after the caller applies the
changes. A gap or duplicate can therefore modify the local projection before
the cursor reports a mismatch. A caller can check the base separately, but
that approach makes continuity depend on the ordering of two caller steps.

## Decision

Replace `RevisionCursor::advance` with
[`RevisionCursor::try_apply_delta`](../../crates/live/src/revision.rs). The
method checks that the delta's base equals the cursor's current revision
before calling the supplied application closure once with the borrowed ordered
changes (`&[T]`). On success it records the delta's resulting revision,
including for coalesced deltas.

The method returns `Result<(), RevisionCursorError<E>>`. A base mismatch returns
`RevisionMismatch { current, delta_base }` and skips the closure. An
application failure returns `ApplicationFailed(E)` with the original error.
Both error paths preserve the cursor's revision. Callers must stage changes
until success or roll back partial changes before retrying a failed
application.

Adapters own authorization and bind the local state and cursor to one
authorized projection. They request a resnapshot when continuity cannot be
restored. On `ResnapshotRequired`, they discard the local state and cursor
and initialize both from a fresh authorized snapshot.

## Consequences

Version the unpublished `fleetiq-live` crate (`publish = false`) as
`0.2.0` for the breaking source change.
[`fleetiq-projection`](../../crates/projection/src/snapshot.rs) is the
only production consumer and uses the snapshot envelope. Cursor callers
move their application step into the closure, use their error type as
`E` (or `Infallible` for an infallible step), and handle the typed
error variants. Roll out the manifest, workspace lockfile and any caller
migration in one source build.

Roll back by restoring the previous crate source, manifest, and lockfile
together with any migrated callers, then rebuilding the workspace.
The source rollout and rollback require no data migration or transport
protocol change.

## Alternatives considered

Keep `advance` and add a separate preflight check. Both operations would
remain available, allowing callers to mutate state before checking
continuity or to omit the preflight check. Owning the projection state in
the cursor would couple the transport-independent contract to how each
consumer stages and commits its changes.
