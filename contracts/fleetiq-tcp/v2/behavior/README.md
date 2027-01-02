# Portable custody traces 1.0.0

This synthetic profile starts after receiver authorization and packet preflight.
It exercises exact-copy custody, receipt delivery and recovery under
[ADR 0187](../../../../docs/adr/0187-fleetiq-tcp-record-custody.md).
The [rc.3 Markdown](../vendor/FleetIQ-TCP-v2.0.0-rc.3/SPECIFICATION.md)
governs wire behavior. This model covers a bounded subset of the
[requirements](../requirements.json). It provides no production or device
qualification.

## Inputs

Pin the platform commit containing this directory. The trace pins identify the
P34 baseline and synthetic actor versions. Use the same frozen
[delivery suite](../vendor/FleetIQ-TCP-v2.0.0-rc.3/vectors/delivery.json)
for both peers. One authorized tenant and device have one telemetry queue.
The fixed input journal contains the exact item bodies from packet `batch`
or just `t800`. Record keys `t800` and `t801` select the corresponding
original body and its matching receipt. Identity, digest and payload are
immutable. No actor can replace bytes, change authorization or create new
records in this profile.

Validate [model.json](model.json) against [its schema](model.schema.json)
and each named value in [traces.json](traces.json) against the
[trace schema](trace.schema.json) using JSON Schema Draft 2020-12.
Reject duplicate object keys when loading input. Use the enclosing case name
as the scenario ID. Record the reader build and verdict separately.

## Replay

1. Start virtual elapsed time at zero, with the original packet outstanding,
   no prior custody or release and a 30,000 ms deadline. Compare the entire
   declared initial state. The interval is a fixture choice. All numbers are
   nonnegative integers at most 2⁵³ − 1. Reject overflow including timer sums.
2. Consume steps in file order. Require strictly increasing tuples of
   elapsed milliseconds, numeric order and ASCII event ID in that order.
   Event IDs are globally unique within a trace. Equal times and equal
   order numbers use the ID as the final tie break. Reject an unsorted input.
   The seed records provenance. Every decision is explicit, so replay draws
   no random numbers and never reads a wall clock.
3. Resolve the transition in the model. Require the exact actor, choice
   and ordered assertion IDs. Evaluate every guard on the pre-state. A
   receiver acts on one outstanding copy before the deadline. Unseen
   excludes uncertain work. Recovery requires an accepted copy with no
   outstanding uncertainty, eligibility or receipt already on the wire.
4. Apply durable and volatile lists in order within one atomic model step.
   Set operations use the selected record and serialize in ascending key
   order. Keep all other facts unchanged. Check the named preserved facts,
   response eligibility, safety properties and complete expected post-state.
   Stop on the first failure.

## State ownership and faults

The receiver owns durable `accepted`. A confirmed commit makes that record
eligible for a receipt. A lost write leaves no disposition. Losing confirmation
persists the disposition with no proof available to this running receiver.
Both interruptions mark the item uncertain and withhold a response. An
exact retry after restart can recover an existing outcome without a new effect.

The receiver can send one proven receipt into an empty network slot.
The peer consumes only that matching, valid receipt on the active socket.
Persist `released` and move `next_unreleased` over the contiguous prefix
starting at 800. The peer retains every other journal entry. Partial release
preserves the original deadline. Clear it when the packet is fully settled.

A network restart fault interrupts both processes and loses the connection,
including any undelivered receipt. Clear all volatile sets, the wire slot and
deadline. Retain the journal, release checkpoint and committed copies.
The retry step includes fresh authorization and an isolated send of one
pending item. Arm the new deadline from that step. A null record is reserved
for restart. A null deadline means no outstanding packet. These scenarios
end at settlement and do not model subsequent new work.

## Independent checks

From the repository root run both readers.

```sh
cargo test --manifest-path harness/Cargo.toml --locked --test fleetiq_tcp_contract
node contracts/fleetiq-tcp/v2/behavior/replay.test.mjs
```

The Rust oracle computes custody and release from operations. The JavaScript
reader interprets the model's guards and effects. Each
[negative fixture](rejections.json) replaces one existing JSON Pointer in
a fresh copy of the named case. Compare structural validation to
`schema_valid` and replay failure to `reject`. Only plain path components
and array indices occur. Structural validity alone cannot establish
ordering, ownership or durable effects.
