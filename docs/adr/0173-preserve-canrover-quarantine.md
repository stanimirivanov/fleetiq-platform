# ADR 0173: Preserve CANRover quarantine

## Status

Proposed, 27 December 2026.

Supersedes: ADR 0172 (divergent delivery handling only). Superseded by: none.

## Context

An interrupted [FMS publication](../../contracts/mqtt/canrover/v1/README.md#original-identity-and-bytes)
can precede a valid journal retry. A complete, permanently invalid boot
can also arrive before a different record reuses its key. The
[boot transaction](0172-commit-canrover-boot-events.md) by itself could
store only an accepted winner. Giving damage an accepted message ID would
either lose evidence or block later intact input.

## Decision

Keep the original [commissioning fence](0170-fence-canrover-route-authority.md)
through every commit and recheck each live effect. Bind the evidence to
the selected device and immutable CANRover release in PostgreSQL.

Run an isolated turn for every nonempty frame. The subscriber opts into
a private response that distinguishes the admitted component's explicit
processing rejection from a failed execution. Verify the execution, package,
whole frame and rejection code. An ordinary worker failure stops both
effects. Preserve the existing TCP envelope and failure behavior.

Require a successful turn and full host checks for acceptance. Independently
check the bounded original for permanent content errors. An empty delivery,
publication-only damage, an unsupported version or an uncertain identity
cannot reserve a record or earn a receipt. A different event kind may
prove divergent reuse of a known key but cannot claim a new one.

Use [a common arbiter](../../migrations/0063_canrover_quarantine.sql) for
both terminal outcomes, keyed by tenant and the original v1 message ID.
Backfill existing accepted keys. After a competing insert, read the complete
winner in a fresh statement, checking its assignment, original payload,
stable bytes and handoff. Require the exact outcome at outer commit through
reciprocal foreign keys. Keep the accepted event and application work
unchanged on conflict.

Preserve each rejected arrival and pending operator alert together.
An authorized permanent boot rejection, its repeat or a conflicting copy
earns only a single `quarantined` receipt for its own digest after commit.
Without verified identity and content, allow only subscriber settlement
after storage. Withhold both effects on missing evidence or uncertainty.

## Consequences

The [opt-in service](../operations/protocol-route-commissioning.md#boot-acceptance)
can settle damaged boot deliveries without claiming successful ingestion.
Evidence and pending alerts accumulate even on repeated damage. No external
notification delivery, recovery wrapper, telemetry processing, automatic
listener or hardware support follows. Drain writers for the ledger change,
retain all evidence on rollback and keep the affected route fenced.

## Alternatives considered

Keying an alert by digest would collapse distinct arrivals. Reserving keys
independently in each table would let concurrent writers commit incompatible
outcomes. Waiting for an alert receiver would couple subscriber recovery
to an unrelated outage.
