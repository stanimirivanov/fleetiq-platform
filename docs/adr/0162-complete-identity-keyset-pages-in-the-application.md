# ADR 0162: Complete identity keyset pages in the application

## Status

Proposed, 10 December 2026.

Supersedes: ADR 0055, ADR 0057, ADR 0059, ADR 0061, ADR 0062, ADR 0063,
ADR 0064 and ADR 0065 (ownership of page completion only).
Superseded by: none.

## Context

The earlier decisions assign both the bounded read and page completion to the
repository. Accepting a completed page from the repository requires each
adapter to enforce the page boundary and derive a continuation that the
identity application otherwise has to trust. That duplicates the same rule
across catalogue and audit adapters.

## Decision

[PostgreSQL identity adapters](../../crates/postgres/src/identity) apply each
query's existing authorization scope, filters, exclusive cursor predicate and
key order. They fetch up to the requested page size plus one lookahead row
and return the ordered, validated entries to the identity application.

The [identity application](../../crates/identity/src/pagination.rs) completes
actor and tenant catalogue pages, current external identity and grant catalogue
pages, and identity audit pages. This includes the tenant-grant catalogue and
tenant access audit exposed by [ADR 0105](0105-expose-tenant-access-administration-over-http.md).
It rejects a repository result that exceeds the requested size plus one.
When the lookahead row exists, it removes that row and derives the typed
continuation from the last returned entry. A result at or below the requested
size has no continuation.

## Consequences

All affected identity repository implementations supply ordered entries with
the lookahead row when present. The application enforces the returned page
bound and keeps each capability's existing cursor key. Authorization evidence,
SQL filtering and ordering, the lookahead query, and HTTP page and cursor
semantics continue to apply. The schema requires no migration.

## Alternatives considered

Keep page completion in each repository. That preserves the completed-page
port contract and requires each implementation to enforce the same bound and
derive its own continuation.
