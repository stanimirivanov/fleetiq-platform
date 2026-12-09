# ADR 0161: Publish original frozen export bytes

## Status

Proposed, 9 December 2026.

Supersedes: ADR 0150 (worker verification and settlement only). Superseded by: none.

## Context

An export request stages the complete property-history-v1 file. Parquet 60.1
and 60.2 produce distinct bytes for the same valid v1 evidence, and the current
reader accepts both. Re-encoding a pending 60.1 selection with the active
writer prevents publication. A second stop acknowledgement after a successful
publication can also hide the committed result if that call fails.

## Decision

[Capture](../../crates/postgres/src/history/exports/capture.rs) selects rows
within the requested scope and records the exact row count. The database freezes
that scope and count with the payload, byte length and fingerprint. The
[export worker](../../crates/history/src/exports.rs) uses the exact v1 reader to
verify the file profile, schema, logical digest and tenant-owned evidence. It
enforces export row and byte bounds. The
[PostgreSQL adapter](../../crates/postgres/src/history/exports/work.rs) checks
the exact frozen payload and fingerprint under the current attempt fence and
shared admission policy. The database enforces the recorded byte length.
Publication uses the original file.

An acknowledged completion returns ready immediately because the publication
transaction clears the attempt lease. Failed or fenced work awaits stop
acknowledgement under the same bounded turn. Without either acknowledgement,
the thirty-second lease supplies recovery. Cancellation and expiry retain
the running-attempt charge while that lease remains live.

## Consequences

Pending jobs can publish supported v1 files across writer upgrades. The
stored scope, bytes, format, selection generation and expiry remain fixed.
The published HTTP format and the database schema continue to apply.
Rolling back to a writer-dependent worker can again strand pending files
created by a different writer. Retain the frozen bytes so an upgraded worker
can retry those jobs within their original lifetime.

## Alternatives considered

- Re-encode with the active writer and compare bytes. Writer upgrades can
  strand valid files.
- Retain every past writer. Writer-specific dependencies would accumulate
  for read-only validation of supported v1 files.

## Verification

The public worker tests use both Parquet fixtures and check malformed files,
byte and row limits, and settlement order. A PostgreSQL integration test
publishes a pending Parquet 60.1 selection with the current worker and checks
the original bytes, expiry and exact retries.
