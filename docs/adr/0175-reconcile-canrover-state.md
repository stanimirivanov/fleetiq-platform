# ADR 0175: Reconcile CANRover state

## Status

Proposed, 27 December 2026.

Supersedes: none. Superseded by: none.

## Context

The [pinned FMS specification](https://github.com/dannypm/CANRover/blob/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/docs/protocol/04-protocol-spec.md)
§§4.3.2, 4.3.4, 4.5 and 4.9.5 allow a delayed Will to overwrite a
retained birth. The subscriber preserves the original retain flag on live
forwarding too. An adapter may continue exchanging keepalives while a
device is unreachable. The [diagnostics contract](0117-publish-bounded-ingestion-evidence.md)
makes no claim about publisher health.

## Decision

Use the [commissioned assignment](0170-fence-canrover-route-authority.md)
and [isolated identity component](0171-validate-canrover-boot-evidence.md).
Check deterministic CBOR, exact topic, major, message type and device.
Require an effect-free successful isolated turn and repeat validation
on the original bytes. Keep damage and its alert under the same commit
fence as [event damage](0173-preserve-canrover-quarantine.md). Only the
broker hop can be settled. No state publication earns a receipt.

Serialize both topics per tenant and communication device. After any wait,
read the latest applicable report per topic. Append immutable evidence and
any queue alert transition together in [migration 0065](../../migrations/0065_canrover_state.sql).
Use the highest boot across topics. Compare status by connection then
uptime. A Will or shutdown closes its connection. At equal uptime a change
can follow a birth and shutdown takes precedence over a nonterminal report.
Break same-second update ties by publication time only when timestamps
differ by less than one second. On a clock step or tie, follow the ordered
changes in mode, heartbeat period or queue alert. Ignore
repeats without refreshing clocks.

Replace the whole metadata slot set. Within a boot, follow the ordered
single-inflight delivery stream. Device UTC can step backwards. A retry
may be the first committed copy. Preserve the original receipt on exact
repeats and never count a retransmission as fresh progress. Without a trusted
sequence the server cannot reconstruct a configuration change the broker
has overwritten. Preserve exact metadata privately and expose only a
bounded projection to the commissioned normaliser.

Use host receipt time for the proposed ten-second Will grace and two
heartbeat periods for expiry. See the [operating rules](../operations/protocol-route-commissioning.md#retained-device-state).
Keep the first observation on each topic separate from subsequent progress.
Neither proves freshness at the publisher. Keep the existing independent
adapter observation and its expiry. Telemetry age remains unknown.

## Consequences

The read cost stays bounded as immutable history grows. The owner must
budget storage for every applied change and damaged arrival. Recommission
the new guest in a fresh synthetic assignment. Do not overwrite an admitted
release. No new WIT world, HTTP resource, command, application consumer,
external notification or physical qualification follows.

## Alternatives considered

Ordering by arrival alone could allow a replaced connection to take a
newer boot offline. Treating every retained delivery as fresh would
restart expiry on reconnect. A background timer would need recovery and
its own authority to mutate state. Evaluating time at read keeps the
original evidence and produces the same result after a restart.
