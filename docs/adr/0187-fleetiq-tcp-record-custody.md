# ADR 0187: Separate FleetIQ TCP record custody from frame acceptance

## Status

Accepted, 31 December 2026.

Supersedes: none. Superseded by: none.

Stanimir Ivanov approved the platform architecture in revision
[`eebff5c`](https://github.com/stanimirivanov/fleetiq-platform/commit/eebff5ceba6b6e43bc506ee27bacbbae32b0bed4)
for [Platform #846](https://github.com/stanimirivanov/fleetiq-platform/issues/846).
Any incompatible extension requires explicit approval and scoped supersession.

## Context

The [rc.3 contract](../../contracts/fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3/SPECIFICATION.md)
§§2–5 and 14 permits a device to repack outstanding records. A packet can
contain both a previously accepted record and new, malformed content. A
single frame enqueue cannot prove what the device can release. A new
connection may use a different package while a previous commit is uncertain.

## Decision

Use the following four additive boundaries. Numbers refer to the
[ADR index](README.md). Each row names existing regression evidence and
a compatibility test required of the implementing issue.

| Boundary | Preserved decisions and readers | Required compatibility evidence |
| --- | --- | --- |
| 1. Admission and commissioning | 0005, 0111–0113, 0170–0171 retain host authority, registered identity, revisioned routes and MQTT admission. | Keep [exact world admission](../../crates/protocol-wasm/src/component_abi/admission/tests.rs) and [closed route requests](../../crates/server/tests/protocol_route_contract.rs) green. P04 and P38 must exercise old releases on new readers and rejection of the new world by old readers. |
| 2. Receipt authority | 0116 retains frame settlement. 0172–0174 retain MQTT event commit, quarantine and recovery. | Preserve [live session failure tests](../../crates/ingestion/src/live_session/tests.rs). P06–P12 must prove a frame enqueue, guest output or stale owner alone cannot release a record. |
| 3. Original copy and position | 0175–0179 retain ordered state, application work, alarms, sequence arbitration and acquisition clocks. 0186 retains recovery evidence. | Preserve [exact retry and collision tests](../../crates/postgres/tests/accepted_message_log.rs). P09, P30 and P16 must race two writers and a reset with real PostgreSQL and verify original outcomes after restart. |
| 4. Interpretation history | 0180–0185 retain verified battery samples, equipment alarms, telemetry, normaliser delivery, corrections and attribution. | Preserve [immutable and empty result tests](../../crates/postgres/tests/decoded_observation_log.rs). P31 and P39 must read pending, decoded and corrected states through current and historical readers. |

### 1. Admit a package before selecting a route

Reserve a separate stateless record world (working name `record-v1`).
Keep `runtime-v1`, `identity-v1`, the existing channel enum and
`ingest-tcp` unchanged. The [0031 constraint](../../migrations/0031_protocol_artifacts_and_admission.sql)
and closed route DTOs cannot express this world. Add separate admission
evidence and a separate route surface. Never insert an unknown discriminator
into an old reader's result set.

The platform verifies artifact digest, world, permitted imports and execution
policy in isolation. Pin these with the reader and execution revisions.
An authorized manager selects an admitted tenant release by compare-and-swap
on the registered device and dedicated listener route. In one transaction
verify active registration and admission, append the selection revision and
advance the route head. Reject stale or cross-tenant selections. Admission
alone grants no device access. Authenticate the peer against the registration
and bind one owner generation to the session before accepting records.
Restrict synthetic exceptions to an isolated test route.

The Linux adapter owns socket, TLS, cancellation, monotonic deadlines and
bounded queues. Ingestion owns pure transitions and typed effects. Run
Wasmtime in a separate process with independent compilation, memory, fuel,
elapsed time, concurrency and output limits. Pass bounded bytes and spans.
The guest returns typed item proposals without clock, SQL, tenant selection,
network or reply capabilities. The host checks every count, span, identity,
type and output bound against the original. A trap, resource failure or
disagreement confers no authority to accept or quarantine.

### 2. Validate the packet before settling an item

The host checks the zero preamble, length, marker, version, type, direction,
phase, CRC, repeated counts and all item spans. Enforce 1,280 bytes per
packet, 16 items and 1,024 bytes per body plus tighter type limits.
Discard a partial packet at EOF. Require at least 12 identity bytes per
persistent item, matching queue at offset 0, nonzero boot at 4 and sequence
at 8 (zero allowed). Close on malformed framing, impossible identity or
duplicate full identity anywhere, with no new effects or replies for that
packet. A valid 12–23 byte identity is instead a bounded record error.
Snapshots never earn receipts.

~~~mermaid
sequenceDiagram
    participant S as Socket adapter
    participant H as Trusted ingestion host
    participant G as Isolated guest
    participant P as PostgreSQL adapter
    S->>H: Bounded packet and authorized generation
    H->>H: Preflight all identities or close
    alt QUEUE_RESET
        H->>P: Fence owner and serialize queue boundary
        P-->>H: Confirm durable decision or withhold
        H->>S: Recheck generation before reset response
    else TELEMETRY or EVENT
        H->>P: Resolve periods, original copies and disputed positions
        loop Each identifiable item
            opt New candidate requiring content validation
                H->>G: Original bytes and checked spans
                G-->>H: Bounded proposal
                H->>H: Verify proposal against bytes
            end
            H->>P: Fence and recheck under item locks
            alt Proven original
                P-->>H: First disposition and digest
            else Permanent error or disputed new copy
                P->>P: Commit exact quarantine, reason and alert
            else Valid record
                P->>P: Commit raw evidence, results or pending decode and work
            end
            P-->>H: Terminal evidence or uncertainty
        end
        H->>S: Only confirmed items after fresh owner check
    end
~~~

Revalidate the session and route before each effect and at delivery.
Bind replies to the originating socket generation. Never redirect a reply
to a successor. Emit only nonempty subsets of confirmed outcomes, promptly
after commit. Hash the binary marker, major and original type followed by
the complete original body, including malformed bytes. Return the first
16 SHA-256 bytes with queue, boot, sequence and outcome per §5.1.
Keep existing frame settlement, Teltonika count ACKs and MQTT replies on
their own paths. Replay workers have no delivery capability.

### 3. Arbitrate custody independently of arrival

Scope all keys and references to tenant and registered communication device.

- **Copy** adds original type, major, queue, creating boot, sequence and
  complete original body. Index by digest but compare every byte. Keep
  distinct bodies even on a digest collision. Neither packet grouping nor
  release, session, receipt time or arrival attempts participate.
- **Position** adds queue, numbering period and sequence. Select the greatest
  confirmed reset boot at or before the creating boot, or zero for verified
  original continuity. A missing history is uncertainty. Group all packet
  claims before committing any item. Revalidate the grouping after waiting.
  Distinct boots can dispute one position. Preserve a committed winner and
  quarantine every new rival. If both first appear together, quarantine
  both, even if one write fails. Persist the dispute and all rival identities
  with the first successful quarantine so a later isolated retry cannot win.
  Suspend sequence-only conclusions pending reconciliation.

Lookup precedes guest execution and generic append. Reuse an authorized
exact terminal outcome with its original receipt time, message identity,
package and bytes even after replacement. Keep later diagnoses separately.
For a new copy prepare proposals outside SQL and repeat arbitration in
one READ COMMITTED transaction per item.

1. Lock tenant, route head and identifier in the [MQTT fence order](0170-fence-canrover-route-authority.md).
   Recheck registration, admission, selection and owner generation.
2. Preserve the [MQTT original-key claim](../../crates/postgres/src/ingestion/canrover_boot.rs)
   before its device lock. TCP may reserve its own identity key here.
   Neither writer may acquire the other's private claim under the common
   device lock. Status and reset skip absent private claims.
3. Take the same tenant/device serialization lock as MQTT, then queue
   period, position, exact copy and application rows in that order. Sort
   multiple keys within a class. Use constraints for absent rows. Read
   winners in fresh statements after waits. Recheck authority, history,
   grouping and proposal revisions. Roll back stale work and recompute.
   Enable shared coverage only once both writers and reset paths follow
   this order. A transport switch alone proves no copy equivalence.
4. Insert immutable disposition and required effects together. For acceptance
   allocate the stable message identity once, check any generic append
   against its full original content, and include the work in decision 4.
   For permanent content failure store bytes, reason and one durable alert
   per disputed or rejected copy. Keep arrival attempts separately. Apply
   no live effects. Preserve MQTT's existing per-arrival policy.
5. Commit through the selected durability boundary. A failed or ambiguous
   commit, missing history or service outage withholds that item. Resolve
   uncertainty by fresh exact lookup. Never compensate a lost socket write
   by deleting custody.

Serialize reset decisions with the same authority and queue locks. Check
the latest identical declaration before overlap tests. Reconfirm it once
per request without reopening the period. Bind a compatible earlier MQTT
boundary once. Return SUPERSEDED for an older boundary and CONFLICT for
changed fields or reclassification. Commit a valid fresh boundary above
the queue's attributed boots, retaining earlier history. Withhold on
uncertainty. Reset responses never settle records.

### 4. Append interpretations without rewriting custody

Keep generic single results and verified MQTT revisions intact. Store a
separate TCP history keyed by copy and interpretation revision. In the
accepting transaction store each raw sample's ordinal and verified range,
bus, identifier, format, CAN kind and capture provenance. Commit the initial
revision, alarm state and idempotent publication work together. An unknown
CAN ID or absent signal decoder permits explicit pending work or a verified
empty result. Failure of the required record validator does not.

A correction previews the pinned acquisition, catalogue, binding and time
evidence. Under the copy lock verify the expected predecessor, append the
approved revision with recorded time and atomically advance the projection
and publication work. Reevaluate the current winner. Support original,
latest approved and as-of reads. Never repeat live alarms, commands or
receipts. Older readers see only their supported histories.

## Consequences

~~~text
existing readers and routes
  -> additive tables and compatible readers, writers off
  -> isolated world admission -> versioned route -> fenced item writer
  -> revision readers and workers -> approved correction publication
  -> shared coverage only after joint writer and restore tests
~~~

Reverse selection first. Fence and drain sessions before removing the
listener. Disable correction publication and park pending work. Preserve
admissions, original copies, alerts, boundaries, revisions and outbox progress
through the supported replay lifetime and unresolved disputes. Restore them
consistently before resuming. If an older binary cannot read the active
profile, keep that route disabled and recover with a compatible reader.
Never fall back to frame ACKs, drop tables or reinterpret a copy to roll back.

Review these traces against [delivery vectors](../../contracts/fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3/vectors/delivery.json)
and §§5.2–5.10 before implementation.

| Trace | Required observation |
| --- | --- |
| Mixed write (§§5.2–5.5) | In `mixed_three`, commit A, quarantine short B and lose C's commit result. Return A and B only. If B's write also fails, return A alone. An 11-byte `short_identity` instead prevents every write. |
| Reconnect (§§5.3–5.9) | After package replacement, match C on a new authorized session before decoding. Return the first outcome if proven. If definitively absent process once, otherwise withhold. Keep original bytes through repacking, delayed delivery and isolated retries. Arrival order and retry counts prove no loss or custody. |
| Collision (§§5.2, 5.8) | Two boots claim sequence 7 in one period. Quarantine both new copies. Replaying either returns its own outcome without another alert. The other queue remains independent. |
| Lost reset ACK (§5.10) | Commit boundary 42, lose the reply, then receive the same declaration after reconnect at boot 43. Confirm 42 again even after later allocations. Preserve the other queue and pre-reset history. |
| Incompatible rollback | Start an old reader against the expanded store after disabling selection. It can still read legacy frames. It cannot claim pending TCP work or acknowledge an unresolved copy. Resume with the pinned compatible reader. |

## Alternatives considered

Extending the closed frame contract would expose existing readers to unknown
values and force one outcome across unrelated items. A digest-only ledger
would save storage but lose exact replay evidence. Reusing the MQTT correction
writer would couple independent provenance and publication policies. Revisit
shared storage only with equivalent reader, failure and rollback traces.
