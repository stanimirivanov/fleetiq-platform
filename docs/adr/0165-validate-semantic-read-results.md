# ADR 0165: Validate semantic read results

## Status

Proposed, 13 December 2026.

Supersedes: none. Superseded by: none.

## Context

Semantic resolution produces a bound observation that downstream callers can
use to construct a property change. A binding view can return a row outside
the requested tenant, source, or times. A definition view can return a
different reference with the same kind and unit. Checking compatibility alone
can then attribute the observation to the wrong target or definition.

## Decision

The semantic resolver validates every returned binding's tenant, source,
effective interval, and recorded-time cutoff before selecting a candidate.
It verifies the exact property definition reference before checking kind and
unit. The definition view enforces tenant scope through its tenant-qualified
lookup. Semantics owns these guards because it owns the construction and
invariants of the bound observation. The binding view supplies the
latest known revision during discovery or the exact pinned revision on retry.
[Resolver implementation](../../crates/semantics/src/signal_binding/resolver.rs),
[Durable semantic processing (ADR 0118)](0118-run-durable-semantic-processing.md).

When a response fails these resolver checks, resolution returns
`ResolutionError::InvalidBindingResponse` or
`ResolutionError::InvalidDefinitionResponse`. Missing or incompatible
configuration produces an unresolved outcome.

## Consequences

Version the unpublished `fleetiq-semantics` crate as `0.2.0`. Callers
construct the resolver with types that implement the two read ports and handle
the new variants wherever they match `ResolutionError` exhaustively. Roll out
the semantic crate source, manifest, workspace lockfile, and any caller edits
in one workspace build. To roll back, restore those files together and rebuild
against the existing schema.

## Alternatives considered

Rely on each adapter to check its results. That would make the validity of
bound observations depend on every adapter implementing the same guards,
including worker-local views used for replay.
