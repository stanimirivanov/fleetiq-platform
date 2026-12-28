# Telemetry processing and live state

## TL;DR

Decoded observations preserve protocol facts and provenance. Semantic
resolution converts compatible observations into asset property changes.
The application can append resolved changes to immutable PostgreSQL history.
The durable semantic worker is composed separately from ingestion.
Versioned calculator and current-property projection workers are implemented.
The [domain map](domain-model.md) separates their evidence and ownership boundaries.

## Decoded observations

A decoded observation has deterministic replay identity; tenant, device,
endpoint, and source-signal provenance; device and host receipt times; a typed
value; optional unit; quality; and the exact protocol package release. Values
remain protocol-neutral and do not claim an asset property before binding.
Fresh assembly derives the message identity, decoder release, tenant, device,
and receipt time from one durably accepted frame. Reconstruction takes those
facts from validated historical evidence, which may record an interpretation
under a different decoder release.

An accepted message normally owns one atomic ordered decoded result,
including a valid zero-output result. [CANRover v1](../adr/0185-attribute-canrover-observations.md)
adds one result for each verified correction of the same battery input.
The output key reserves 2,048 positions per decode revision. A semantic
binding revision identifies a separate decision.

## Semantic resolution

The resolver obtains binding candidates and exact property definitions through
semantic-policy-owned read ports implemented by PostgreSQL. It applies
recorded-time and effective-time rules, checks value-kind and unit
compatibility, and returns a bound or unresolved
outcome. It does not query PostgreSQL directly and does not hide missing
configuration as dropped telemetry.

An asset property change records the selected event-time basis and a
deterministic semantic-interpretation identity. Future conversion and
multi-source authority policies require explicit versioned contracts so replay
does not depend on mutable global configuration.

`fleetiq-history::SemanticHistoryProcessor` composes the read-only resolver
with the durable append port for one observation. The caller selects an
explicit time basis and recorded-time knowledge cutoff. The selected
timestamp is both event time and binding effective time. Direct device
UTC and host receipt stay independent. A boot-relative CANRover frame
has no device UTC. Its revision carries a separate estimated or anchored
acquisition. Missing or mismatched time evidence fails before lookup.
Unresolved configuration retains the observation.
Read failures return the observation and its selected time policy for
re-resolution, while append failures return the exact change for retry without
selecting a later binding revision.

`fleetiq-history::StoredSemanticHistoryProcessor` can first load one durable
decoded output by exact tenant, message, decoder release, and output position.
Absence is distinct from unresolved attribution and storage failure. Its
PostgreSQL view reads parent message metadata without copying the raw payload.
The borrowed request retains the identity and time choices after lookup
failure; the semantic processor retains owned retry input after lookup.

`fleetiq-history::AssetPropertyChangeView` reads one exact durable interpretation
or a bounded keyset page of interpretations for one exact decoded output.
Each entry includes its decoded source, binding target, selected event time,
and first-append resolution context. The PostgreSQL page loads at most 101
joined history/binding rows and the shared source once; it never re-resolves
a corrected binding. It does not select latest state or apply an as-of cutoff.
Concurrent appends can enter ahead of the cursor; a new interpretation behind
it requires restarting the traversal. The
[property-history HTTP surface](../operations/property-history.md) now provides
telemetry-authorized exact provenance and bounded asset/property-version pages.

## Analytics

Calculator evaluations have versioned calculator provenance, separate event
and evaluation times, and deterministic output identity. Calculators operate on
semantic properties rather than vendor parameter numbers. Bounded window means, median/MAD anomaly evaluation, durable scheduling and
persisted evaluation evidence are implemented; see
[calculator execution](../operations/calculator-once.md) and
[evidence](../operations/calculator-evidence.md). Additional models require
their own explicit contracts.

## Live projection

The `fleetiq-live` contract crate defines complete snapshots, forward-only
deltas, and revision cursors. A consumer applies a delta only to the expected
prior revision. Gaps, stale consumers, incompatible projection versions, and
retention loss require an explicit resnapshot rather than silent repair.

```mermaid
stateDiagram-v2
    [*] --> Snapshot
    Snapshot --> Current: install revision N
    Current --> Current: apply delta N+1
    Current --> Resnapshot: gap or incompatible revision
    Resnapshot --> Snapshot
```

Projection consumers import these types from `fleetiq-live`. See
[ADR 0076](../adr/0076-extract-live-projection-contracts.md).

The browser property-state adapter uses authorized SSE with bounded recovery;
see [ADR 0122](../adr/0122-deliver-authorized-property-state-over-sse.md).
The generic live contract does not imply lossless historical delivery.

## Storage path

```mermaid
flowchart LR
    Results[(Decoded results)] --> Semantic[Semantic processing worker]
    Semantic --> History[(Property history)]
    History --> Projection[Live projection]
    History --> Analytics[Analytics workers]
    History -. retention .-> Archive[(Object archive)]
```

The append-only property-change history now persists exact semantic
interpretation identities with tenant-safe decoded-observation and binding
references. The [durable worker](../operations/semantic-worker.md) owns fenced
claims, saved interpretation choices and atomic history completion. The bounded
asset/property history API reads original evidence without reinterpretation. The
current implementation uses PostgreSQL for transactional history and explicit
archive publication with bounded restores; see
[ADR 0144](../adr/0144-publish-verified-archive-manifests.md) and
[ADR 0146](../adr/0146-query-restored-history-with-explicit-coverage.md). Query
stores and caches are derived and rebuildable. The source facts and pinned
versions needed for replay remain durable.

See ADRs [0002](../adr/0002-decoded-observation-contract.md),
[0003](../adr/0003-explicit-semantic-resolution.md),
[0006](../adr/0006-asset-property-change-contract.md),
[0007](../adr/0007-calculator-output-contract.md), and
[0008](../adr/0008-revisioned-live-projection-contract.md).
The history processing and exact read choices are recorded in
[ADR 0091](../adr/0091-compose-semantic-history-processing.md),
[ADR 0092](../adr/0092-process-exact-durable-decoded-observation.md),
[ADR 0093](../adr/0093-read-exact-semantic-interpretation.md), and
[ADR 0094](../adr/0094-page-observation-interpretations.md).

[ADR 0119](../adr/0119-expose-bounded-property-history.md) defines protected
property windows and immutable provenance.
