# ADR 0172: Commit CANRover boot events

## Status

Proposed, 27 December 2026.

Supersedes: none. Superseded by: none.

## Context

The [FMS profile](../../contracts/mqtt/canrover/v1/README.md#original-identity-and-bytes)
allows journal retries to change publication time and backlog status. A
boot has no measurements. Its application handoff must survive a lost
response without creating a second event or repeating processing.

## Decision

Use the [commissioned assignment](0170-fence-canrover-route-authority.md)
and [isolated boot evidence](0171-validate-canrover-boot-evidence.md).
Assign the message ID before append. Prefix the lowercase SHA-256 hex
with `canrover.v1.`. Hash the following concatenated bytes in order.

1. ASCII `fleetiq/canrover/record/v1` and one zero byte.
2. Tenant, communication asset, organisation and DID, each encoded in
   UTF-8 preceded by its unsigned four-byte big-endian byte count.
3. ASCII `e`, then original boot and sequence as big-endian u32 values.

In [one transaction](../../migrations/0062_canrover_boot.sql), reserve the
raw identity across [all unique arbiters](0045-handle-all-accepted-message-unique-arbiters.md).
Only the first writer inserts event evidence and pending application work.
Read the complete result in a fresh statement, including the accepted
outcome. Compare stable bytes against both the stored comparison map and
the first publication. Keep the first arrival, publication, history flag,
route revision, admitted artifact and execution fingerprint. Require the
same assignment and recheck current authority under lock through commit.

Only after commit may the live subscriber return a single-entry receipt
to its transport. Check each permit separately. A device journal retry
must repeat admission and confirmation. Historical processing has no
connection or settlement authority.

## Consequences

The [boot subscriber](../../crates/server/src/mqtt_ingestion/canrover.rs)
is opt-in. Pending items accumulate until a separate consumer exists.
Divergence stops the connection and requires offline reconciliation.
It does not establish a change of ownership or retire the DID. Withhold
both effects on uncertain commit and retry under fresh authority.
Drain existing sessions
before migration and follow the [rollout order](../operations/protocol-route-commissioning.md#boot-acceptance).
No installation, quarantine, general event processing or hardware support
follows from this decision.

## Alternatives considered

Comparing raw frames would reject a legitimate backlog retry. A receipt
digest alone cannot establish equal content. Using the generic decoder
queue would repeat the isolated turn without providing durable application
delivery. Splitting the writes could leave acknowledged work missing.
