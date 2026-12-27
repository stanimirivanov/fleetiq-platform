# ADR 0180: Verify CANRover battery samples

## Status

Proposed, 27 December 2026.

Supersedes: none. Superseded by: none.

## Context

The [pinned synthetic battery](../../contracts/mqtt/canrover/v1/battery/example-battery-v1.catalogue.json)
has eleven signals and explicit nulls. The [existing guest contract](../../crates/protocol-wasm/wit/protocol-package.wit)
cannot express every FMS quality, binary frame or boot-relative time.
[ADR 0171](0171-validate-canrover-boot-evidence.md) identified this gap.
Decoding needs an auditable relationship between each source sample and
the narrower [generic observation](0002-decoded-observation-contract.md).

## Decision

Commission a separate import-free `battery-catalogue` build for synthetic
slot `a1`, bus 0, catalogue `example-battery` version 1, hash16
`778f39368af46d84`. Keep the actual [decoder](../../crates/canrover/src/battery.rs)
inside the isolated turn. Order by frame offset, original ordinal and
catalogue index. Use exact decimal arithmetic and preserve UCUM units.
Each observation uses its frame's UTC, if supplied. Boot-relative samples
stay untimestamped. Leave clock resolution to the
[host](0179-resolve-canrover-acquisition-times.md).

The [native gate](../../crates/canrover/src/host/battery.rs) requires the
complete worker response, original request, commissioned assignment and
independent artifact digest. Rerun the bounded decoder on those same bytes
and validate every proposal, including its type, metadata and order.
Reject a partial or extra proposal and all claims, replies and state changes.

Keep original and stable bytes, frame positions, flags, counts, unknown
identifiers, signed raw values, sample offsets and precise qualities
alongside the verified observations. A short frame supplies only the fields
it holds. Quality 0 projects to good. Quality 4 keeps the number and projects
to uncertain. Qualities 2 and 3 remain distinct explicit nulls in the
evidence. Neither produces a WIT value. Preserve absence as a missing cell.
Reject unsupported forms or exhausted bounds as a whole for review.

## Consequences

The [verification procedure](../../contracts/mqtt/canrover/v1/VERIFY.md#synthetic-battery-catalogue)
compares both pinned pairs and uses independent generated proposals because
the two builds share parsing and extraction code. Preserve the authoritative
bytes, assignment, artifact and catalogue with any later durable revision.
This change grants no custody and introduces no route, database write,
equipment alarm, semantic binding, dependency or WIT change. Roll back by
withdrawing this test build. Keep previous artifacts available for replay.

## Alternatives considered

Encoding a null as zero changes alarm semantics. Sending evidence through
state, identifiers or replies repurposes a privileged channel. Adding a
world would require separate compatibility and security review. A native
decoder alone would bypass isolated package execution.
