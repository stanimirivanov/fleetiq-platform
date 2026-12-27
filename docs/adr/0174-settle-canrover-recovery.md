# ADR 0174: Settle CANRover recovery against the original outcome

## Status

Proposed, 27 December 2026.

Supersedes: none. Superseded by: none.

## Context

The [pinned recovery profile](../../contracts/mqtt/canrover/v1/README.md#recovery-envelopes)
can deliver the same boot first on either topic. A stored record instead
carries queue bytes that could never be published normally. A receipt can
release the device's last copy. Mistaking a wrapper, an unsupported record
or an unrelated stored header for a boot could therefore lose data.

## Decision

Keep the [commissioned route](0170-fence-canrover-route-authority.md) and
the existing identity-v1 component. The host checks deterministic wrapping,
bounds, original identity and the digest of the complete binary raw field.
For verified normal recovery, send precisely that field through the isolated
ordinary worker. Bind successful boot validation to both the wrapper and
the actual child input. Preserve the wrapper as the first publication,
without inventing a history flag. Other supported formats must get their
ordinary handler before they can win acceptance.

For stored recovery, keep the body inside its byte string during isolated
execution. Check the [v1 queue layout](https://github.com/dannypm/CANRover/blob/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/docs/modules/fmsq.md)
and one bounded CBOR body without interpreting observations. Reject NOR
record framing. Unknown queue versions stay opaque but require at least
a version and a nonempty body within the record limit. The outer major,
identity and digest still apply. A worker failure withholds both effects
even for damaged content.

Extend [the outcome ledger](0173-preserve-canrover-quarantine.md) with
[migration 0064](../../migrations/0064_canrover_recovery.sql). Use the
[existing key](0172-commit-canrover-boot-events.md) with the original
ring byte, E or T. Recheck the winning topic, envelope, full comparison
bytes, disposition and pending work or alert. A stored copy can only
earn quarantine, even if its opaque bytes coincide with a stable map.
Keep every rejected arrival and pending alert in one transaction. Give
unverifiable damage no terminal key and only broker settlement after commit.

## Consequences

Drain writers and follow [the recovery procedure](../operations/protocol-route-commissioning.md#recovery-delivery).
Retries can increase evidence and pending alert volume. The pilot has no
telemetry acceptance, field support or installation authority. No WIT,
package version, TCP or provisional gateway change follows.

## Alternatives considered

Keying by recovery topic would allow duplicate work. Hashing the wrapper
would confirm different bytes than the device retained. Decoding an
unknown stored format as a normal map could authorize a false acceptance.
