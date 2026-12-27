# ADR 0178: Reconcile CANRover sequences

## Status

Proposed, 27 December 2026.

Supersedes: none. Superseded by: none.

## Context

The [pinned FMS specification](https://github.com/dannypm/CANRover/blob/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/docs/protocol/04-protocol-spec.md)
§§4.8.3 and 4.9.5 distinguish an unexpected hole after database restore
from a device drop. A delayed record can still arrive on another topic.
A whole ring can advance by billions of positions in one status. The
[application](0176-consume-canrover-application-work.md) can remain offline.

## Decision

Use the [commissioned application assignment](0177-reconcile-canrover-device-alarms.md)
and [ordered status](0175-reconcile-canrover-state.md). Retain As Published
preserves the writer's flag on live status too. Exclude the first status
per connection, DUP, stale or repeated reports, Wills and metadata. Within
an uptime second retain the existing E ordering and allow advancing
queue positions or a growing drop range when neither window regresses.
A comparable publication clock still takes precedence.

[Migration 0069](../../migrations/0069_canrover_sequence_checks.sql)
serializes first terminal writes and checks on the same tenant and device
lock. Claim the record key before taking this lock. Read after waiting at
READ COMMITTED. Append each eligible status and both decisions atomically
under the existing route fence. Scope progress by tenant, registered
device, org, DID and ring. Begin at the first eligible oldest. Exclude
receipts and drops from before the latest applicable reset even when
that reset preceded the first eligible report. A delayed reset at or
before the initial tracking boot invalidates older coverage. Recheck
from the first eligible oldest in that case. A higher
creating boot with an accepted queue.reset starts its named ring at zero.
Use the latest such boot as a lower bound on evidence even when its
birth preceded the reset event. When statuses precede a delayed reset,
keep losses first observed since that boot as coverage during the new
scan. Earlier losses can recur at reused positions. Ordinary reboots
continue both sequences.

Settle only positions below both the previous eligible oldest and the
current one. Journal rewinds never reopen settled intervals. Subtract
the [first terminal outcomes](0173-preserve-canrover-quarantine.md) from
all channels of that ring and the union of open and final drops, including
the current status. Unverifiable damage leaves a hole. Only an accepted
queue.dropped can confirm a range. An E range must end before the E
report itself. T positions are independent. Keep actual counts and stuck subsets
separate from its width. The pin identifies neither individual failed NOR
writes nor which positions were stuck.

Store disjoint intervals with the checkpoint. Bound the aggregate to
4,096 coverage entries and the result to 64 missing intervals. Order
by both endpoints to break ties between growing ranges. After a delayed
reset take at most 64 earlier loss decisions before expanding intervals.
Stop at the last selected start on a full page. Resume any remainder
at the next eligible observation and recheck intervening arrivals. A
nonempty result is one immutable data.lost event with inclusive endpoints
and a stable tenant, status and ring key. It carries no device receipt,
broker delivery or application authority.

## Consequences

The [operating procedure](../operations/protocol-route-commissioning.md#sequence-reconciliation)
requires a fresh synthetic assignment. Dense or fragmented histories may
need further live observations to catch up. The number of index entries
visited while filtering expired ranges or prior epochs can grow with
history, as can the cost of read-only aggregate inspection. Retain
all evidence through rollback.
Telemetry acceptance, external delivery and physical qualification remain
separate.

## Alternatives considered

Expanding every missing number would let a single report exhaust the
normaliser. Using the highest received sequence or consumer completion
would confuse pending work with release. Summing overlapping drop
reports would count reissues twice.
