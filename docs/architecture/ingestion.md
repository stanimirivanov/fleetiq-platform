# Extensible device ingestion

## TL;DR

FleetIQ supports vendor and custom protocols through versioned WebAssembly
components. Packages propose framing, decoded values, state changes, and
replies; a trusted host validates and bounds every proposal. Raw acceptance and
decoded results are separate durable, idempotent stages so response loss can be
retried without duplicating facts.

## Responsibilities

The transport host owns connection lifecycle, authenticated device identity,
tenant context, package selection, input buffering, output writes, time,
resource budgets, and persistence. A protocol package owns only its protocol's
framing and decoding rules plus opaque bounded session state.

Packages receive borrowed or copied bounded inputs and return proposals. They
cannot directly access sockets, databases, credentials, filesystems, clocks, or
networks. Any future host capability needs a narrow contract, denial behavior,
resource policy, tests, and an ADR.

## Package lifecycle

```mermaid
stateDiagram-v2
    [*] --> Registered: immutable release metadata
    Registered --> Stored: tenant/digest bytes durable
    Stored --> Admitted: isolated WIT/import policy verified
    Admitted --> Active: configuration selects release
    Active --> Retired: new sessions stop selecting release
    Retired --> [*]
```

The protected registration API stores bounded bytes transactionally in PostgreSQL
after catalogue registration; exact retries repair an interrupted upload. Separate
`protocol.manage` authority governs registration and policy-versioned admission.
A supervised Linux compiler child checks the exact stored bytes; successful
evidence grants no activation authority. See [operator procedure](../operations/protocol-package-admission.md).

Registration records a tenant-scoped package ID, version, host-computed artifact
digest, and byte length. Admission verifies the exact supported WIT world and
host-import policy before a component may process traffic. Activation is an explicit revisioned device/channel configuration, separate
from admission. Registered identity lookup is host-scoped and does not
authenticate a peer. Revalidate pinned handoffs before each future bounded turn;
see [route commissioning](../operations/protocol-route-commissioning.md).
Catalogue presence never grants execution authority.

The first vendor implementation is the bounded [Teltonika TCP package](../../packages/teltonika/README.md).
Its wire parser is independent of WIT, host identity and business semantics;
source time, scaled GPS fields and exact unknown IO survive without asset attribution.

## Session turn

```mermaid
sequenceDiagram
    participant T as Transport
    participant H as Trusted host
    participant P as Protocol component
    participant R as Raw message log
    participant D as Decoded result log

    T->>H: append bounded connection bytes
    H->>P: poll frame with framing budget
    P-->>H: incomplete or frame boundary
    H->>P: process complete frame with processing budget
    P-->>H: decoded outputs, state action, replies
    H->>H: validate the complete proposal atomically
    H->>R: append accepted message
    R-->>H: first append or exact retry
    H->>D: append complete ordered decoded result
    D-->>H: first append or exact retry
    H-->>T: release replies when their durability gate is met
```

Framing extracts at most one validated prefix from a bounded host input buffer.
Processing uses the extracted frame and the same host-owned session state. Each
operation receives a separate fuel and wall-clock budget and runs in a fresh
bounded store and component instance. Explicit session-state bytes provide
continuity.

The host validates output counts, reply counts, individual and aggregate reply
bytes, state size, identifiers, timestamps, values, and pointer-length ranges
before applying any proposed effect. Failure leaves prior session state intact.
`FrameProcessingGate::apply` stages replies in package order. A per-reply
failure reports the reply's zero-based position and its staging error. An
isolated worker transfers the validated proposal and its release condition so
the receiving host can restage it.

## Durability and retries

The proposed [FleetIQ TCP record path](../adr/0187-fleetiq-tcp-record-custody.md)
uses a separate reader and per-copy settlement. The current frame path below
remains unchanged.

An accepted message is an immutable fact containing a stable message identity,
tenant and device identity, pinned package release, receipt time, and exact wire
bytes. The caller assigns its identity before append. First append and an exact
retry are successful outcomes; reuse of the identity with different immutable
content is an error.

Each decoded result is stored as a marker plus its complete,
ordered observation collection in one transaction. The marker records
successful decoding even when the package emits no observations. Child rows are
batched with set-based SQL. A retry compares the complete immutable batch.
Ordinary decoders own one result per accepted message and pinned release.
[CANRover v1](../adr/0185-attribute-canrover-observations.md) stores one
such result per verified normaliser revision. A correction carries the
original accepted identity and a separate block of output positions.
Generic append cannot create a clock resolution or a correction.

The `fleetiq-ingestion` application capability returns the exact pending value
after an ambiguous storage failure so the caller can retry without
reconstruction. Ingestion binds withheld replies to the trusted tenant and
message identity before storage. On append, the owning operation checks the
returned immutable content against the candidate and issues a receipt after
confirming durability.

The trusted caller scopes each live frame to an admitted tenant and device,
assigns its message ID and supplies a one-shot delivery bound to the originating
connection generation. The adapter must reject stale generations and never
redirect a delivery to a replacement connection. The ingestion-owned
[`accept_live_frame`](../../crates/ingestion/src/live_acceptance.rs) operation
stages output, successor state and reply validation with
`PendingReplayWork` before sending eligible leading replies. Its enqueue port
returns `ReplayWork` after the exact frame and session context are durable,
including on an exact retry. The operation checks both against the pending work,
binds accepted provenance to the staged outputs, and issues its private receipt.
Even an empty reply suffix requires matching tenant and message identity.
Only then does ingestion invoke the bound callback outside the transaction.
A failed callback leaves committed work for replay. An uncertain enqueue,
mismatch or cancellation before confirmation invokes no callback.

Settlement consumes the bound replies and checks the receipt's tenant and
message identity before returning replies in emission order. Released
durability-gated replies retain the accepted-message ID. Fenced completion
persists the decoded result and successor checkpoint before the live session
advances. Recovery reconstructs accepted work from persisted evidence.

## Resource and failure boundaries

Resource limits cover raw artifact size, compilation admission, fuel,
wall-clock interruption, approximate guest stack, linear memory, table
elements, host input, opaque transfer, output collections, replies, and session
state. Each limit describes what it does and does not bound. Compilation and
activation capacity remain distinct from message-processing capacity.

Package rejection, admission failure, runtime interruption, invalid lifted
values, host-policy rejection, transport failure, and persistence failure are
separate outcomes. Package-controlled bytes stay out of routine errors.

## Related decisions

The detailed contracts and consequences are recorded in
[ADRs 0004–0040](../adr/README.md). [ADR 0164](../adr/0164-bind-deferred-replies-to-durable-frame-acceptance.md)
records the proposed reply staging and frame-bound settlement decision. The
[current state](../development/current-state.md) identifies which lifecycle and
runtime capabilities are implemented today.

## Live TCP ownership

The explicit listener composes connection-local ingestion policy with PostgreSQL
and isolated protocol execution. The application owns validation, route pinning,
reply stages and durable sequencing; server adapters own sockets, private child
IPC, quotas and shutdown. Historical replay has no transport reply port.

Each live turn validates its observation batch, successor state and ordered
replies before any write. The connection sends the leading processing-ready
replies, confirms durable enqueue of the exact bound frame, then settles and
sends the held replies in package order. It uses an exact fenced claim to
complete the batch and durable checkpoint. The live owner advances its in-memory
checkpoint and sequence and consumes the frame only after observing successful
completion of that exact work.

Dropping a polled turn makes the session reject subsequent input and steps. A
reply write already in progress has uncertain delivery. Cancellation while
completion is pending can leave a committed result in storage and the prior
checkpoint in memory. Recovery sees the durable outcome. After durable enqueue,
the replay worker can recover unfinished work under the existing lease policy
and sends no replies.

See [ADR 0116](../adr/0116-accept-bounded-durable-tcp-sessions.md) and the
[TCP runbook](../operations/tcp-ingestion.md).

## Operational evidence

Authorized [diagnostics](../operations/ingestion-diagnostics.md) expose bounded durable worker-state and observed-source evidence, with unknown process/connection liveness. See [ADR 0117](../adr/0117-publish-bounded-ingestion-evidence.md).
