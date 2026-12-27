# ADR 0181: Derive CANRover equipment alarms

## Status

Proposed, 27 December 2026.

Supersedes: none. Superseded by: none.

## Context

The [pinned normaliser contract](https://github.com/dannypm/CANRover/blob/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/docs/decision/protocol-design/0022-decoded-stream-for-the-fms.md)
requires one equipment alarm number across an activation, a possible
earlier start and its clear. Delayed telemetry can contain entire episodes.
A device status can establish a bus fault but cannot identify an equipment
episode. The [verified battery evidence](0180-verify-canrover-battery-samples.md)
retains details the generic observation cannot express.

## Decision

Keep a native, bounded [equipment timeline](../../crates/canrover/src/battery/equipment.rs)
per tenant, registered device and commissioned org and DID. Use only
validated first revisions of example-battery v1 at a1 on bus zero. Check
the selected artifact, retain full stable T bytes and reject conflicting
identity reuse. Preserve the first delivery class. An identical delivery
or a later time resolution produces no further effects.

Follow the [decoding guide](https://github.com/dannypm/CANRover/blob/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/docs/server/06-decoding.md)
§§6.7–10. Match good samples by catalogue index. Keep a null, an absent
measurement and an out-of-range value distinct in the decoded evidence.
None provides positive evidence to raise or clear a condition. Order by
[frame acquisition](0179-resolve-canrover-acquisition-times.md), boot,
original monotonic milliseconds where available, T sequence, frame ordinal
and catalogue rule. Retain the clock basis with each transition.

Use the newest frame of the slot to distinguish late observations from
live evidence. Group successive activations up to the first decisive
clear. A completed episode without a live witness yields a history-only
pair. Keep an incomplete historical run pending until a clear or live
activation establishes its meaning. A run extending an open alarm back
to an earlier frame emits a replacement activation with its original
number. Preserve already published intervals against delayed interior
samples. A repeat of the same acquisition evidence cannot allocate a
second number. Keep this identity independent of [device alarms](0177-reconcile-canrover-device-alarms.md).

Read visibility against the [applicable report](0175-reconcile-canrover-state.md).
An unavailable report, offline device, bus fault, missing current-boot
measurement, stale measurement or invalid reading can make a condition
unknown. Keep its activation. Require matching metadata and an independent
template lookup with effective entry periods before inferring silence.
A short frame can prove CAN activity while leaving a measurement stale.
Count on-change keep-alives even when the change flag is absent. Emit one
sparse quality 5 per index on the first absent source identifier beyond
three periods or keep-alives. Require a new frame to rearm. No inference
from catalogue periods, estimated clocks or a position alone.

Report new identifiers once per slot, bus and catalogue revision across
boots. Keep standard and extended namespaces separate. Group eight at
most in acquisition order, matching the size of the pinned
[unknown-ID example](https://github.com/dannypm/CANRover/blob/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/docs/protocol/examples/norm-evt-unknown-id.json).
The group size is a local bound.

## Consequences

The [verification procedure](../../contracts/mqtt/canrover/v1/VERIFY.md#equipment-alarm-timelines)
describes the synthetic limits and replay inputs. The host must stage
the state privately and retain the original evidence and ordered effects
together. Atomic telemetry acceptance belongs to
[platform #766](https://github.com/stanimirivanov/fleetiq-platform/issues/766).
No durable writes, device receipts, broker publications, new WIT effects,
asset attribution or hardware support follow from this decision.

## Alternatives considered

Arrival order can reopen a closed alarm. Treating every historical
activation as a separate incident duplicates a continuing fault. Using
the expected catalogue period would report quiet on-change identifiers
as lost. A guest-owned state machine cannot check the authoritative
device state or serialize the host's eventual transaction.
