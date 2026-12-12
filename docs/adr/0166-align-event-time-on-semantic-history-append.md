# ADR 0166: Align event time on semantic history append

## Status

Proposed, 13 December 2026.

Supersedes: none. Superseded by: none.

## Context

[ADR 0091](0091-compose-semantic-history-processing.md) uses the selected
event time as the binding effective time. The processor's public exact append
path accepted changes with independent timestamps, bypassing that policy.

## Decision

[`EventTimeBasis::select`](../../crates/semantics/src/asset_change.rs) chooses a
preserved device or receipt timestamp. The
[history processor](../../crates/history/src/processing.rs) uses the selection
as its effective-time cutoff and rejects mismatched exact changes with
`SemanticHistoryError::EventTimeMismatch`
before accessing the log. The caller can re-resolve the original observation
using its saved basis and knowledge cutoff. After an ambiguous append, an
aligned change retries with its original identity and bypasses semantic reads.

The standalone change contract and lower-level append port allow independent
event and effective times. Stored and archived interpretations retain both
timestamps and their original identities.

## Consequences

Version the unpublished `fleetiq-history` crate as `0.2.0`. Callers handling
the error exhaustively must recognize the validation failure. Roll out the
history and semantics source, manifests, workspace lockfile, and caller changes
in one workspace build. Roll back by restoring them together and rebuilding
against the same schema.

## Alternatives considered

Enforce equality in the change constructor or storage adapter. This would
impose the processor's policy on independent append callers or make historical
interpretations with separate timestamps unreadable.
