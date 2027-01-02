# ADR 0188: Bind each synthetic specialist issuance to its original actor

## Status

Proposed, 1 January 2027.

[Deploy #240](https://github.com/stanimirivanov/fleetiq-deploy/issues/240)
approves the isolated synthetic design. This record covers its storage and recovery choices.

Supersedes: none. Superseded by: none.

## Context

A specialist can have two independent interactive logins. A later identity
reassignment, suspension or removal and restoration between requests must
never transfer the earlier login to a different actor or revive it.

## Decision

[Access](../../crates/access/src/delegation.rs) checks the fixed pilot client,
single audience, scope, authenticated subject and login, current positive
status younger than 30 seconds, and a lifetime of at most 300 seconds.
The trusted adapter checks signatures, token type, issuer configuration,
human login and status authenticity before supplying facts. Use a digest of
the installation, issuer, authority, client, policy and recovery generation
for trust. Use separate, unambiguous digest inputs for the login and
issuer/client/issuance tuple. Never accept these inputs directly from a browser.

Register through the [PostgreSQL adapter](../../crates/postgres/src/access/delegation.rs)
before releasing a token. Lock both the mapped identity and active actor
through commit. The first accepted issuance fixes the original actor.
Repeat registration only confirms identical open facts. Closure can arrive
first and creates a permanent rejection record. Mapping changes and actor
suspension close affected records within the changing transaction.

Use fresh evidence on each page and before releasing any result. Discard
evidence after each decision. Compare the resolved original actor with
current authenticated actor evidence under ADR 0047. Require enrollment and
current telemetry.read separately. Registry failure denies access.
No bearer, cookie, cached grant or tenant history belongs in the registry.

## Consequences

[Migration 0087](../../migrations/0087_delegated_logins.sql) adds an empty table,
indexes and identity triggers. Schedule the brief schema locks and account
for trigger writes in the identity administration role before enabling any
adapter. Retain closure records through expiry and the entire retry window.
The synthetic profile has no cleanup job. Define retention before production.

Keep issuance disabled on recovery. Compare the authority instance and
revision with an independent durable record. After database rollback or
loss of credential custody, invalidate the old trust generation outside
the restored database. Refuse all old logins and pending callbacks. Resume
only after reconciliation and fresh interactive sign-in. Roll back by
disabling the adapter and preserving the registry.

This change exposes no listener. [#813](https://github.com/stanimirivanov/fleetiq-platform/issues/813)
owns private authentication transport and history. Production remains
subject to [Deploy #268](https://github.com/stanimirivanov/fleetiq-deploy/issues/268).

## Alternatives considered

First-read registration allows an earlier issuance to pick up a newer
mapping. Checking membership alone misses removal followed by restoration.
A volatile registry loses closures on restart. A single actor-wide session
would also revoke an unrelated login when one specialist signs out.
