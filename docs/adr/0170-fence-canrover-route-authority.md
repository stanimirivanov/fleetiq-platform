# ADR 0170: Fence CANRover route authority

## Status

Proposed, 27 December 2026.

Supersedes: none. Superseded by: none.

## Context

The [FMS v1.0 profile](../../contracts/mqtt/canrover/v1/README.md#transport-and-authority)
uses device topics without a generation. An ordinary event carries no trusted
sender identity. A broker can retain traffic across subscriber reconnects.
Reassigning the same device topic could deliver an old owner's receipt to a
new owner or attribute an old input to another tenant.

## Decision

For one synthetic device, give one [host guard](../../crates/ingestion/src/mqtt/canrover.rs)
exclusive ownership of a private broker assignment. Compare an independent
effective ACL with the expected device and normaliser identities, directions
and exact topics. Pin the device client ID as the issuer-scoped `canrover`
identifier under [revisioned routing](0113-activate-revisioned-device-protocol-routes.md).
Keep tenant, channel, device asset, release and revision host-selected.
Only an unchanged assignment may resume its broker session. Every connection
gets a new local identity. Retire a revoked DID across all organisations.

The [PostgreSQL adapter](../../crates/postgres/src/ingestion/protocol_routing/canrover.rs)
locks tenant, route head and identifier through the outer transaction commit.
Recheck the complete admission snapshot after acquiring locks. Each bounded
live effect requires another lookup and a current session with permission for
that action. Keep the exclusive host borrow through the operation.

## Consequences

The broker and administrators remain trusted. Fence both directions externally,
purge old broker state and preserve the retirement list across restarts as
described in [commissioning](../operations/protocol-route-commissioning.md#canrover-test-route).
Misreported grants or a second owner can defeat a process-local check. The
database cannot retract a packet already in transit. No schema change,
automatic listener, guest authority, change to TCP or gateway migration
follows. Disable the assignment and preserve history on rollback.

## Alternatives considered

A generation in the topic would change the pinned protocol. Inferring ownership
from a payload would allow an untrusted sender to select a route. Reusing an
earlier lookup would miss concurrent suspension, retirement or reassignment.
