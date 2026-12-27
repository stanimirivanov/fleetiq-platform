# CANRover FMS v1.0 software conformance profile

## TL;DR

Keep the original queued record until a matching application receipt proves
durable custody. A broker PUBACK settles one MQTT hop. Only the live,
authorized normaliser may issue a receipt, immediately after commit.
[Verify the pinned synthetic examples](VERIFY.md) before implementing either end.

This opt-in profile starts [#722](https://github.com/stanimirivanov/fleetiq-platform/issues/722)
with [#751](https://github.com/stanimirivanov/fleetiq-platform/issues/751).
It defines software requirements and proposes FleetIQ implementation decisions.
It ships no runtime, installation, credentials or hardware verdict. Keep
[the provisional gateway](../../v1/README.md), its 50-byte receipt, bounded TCP,
UDP and released guest interfaces independent and unchanged.

## Source and precedence

Use the approved CANRover [specification][base-spec], [ADR-0024][base-adr]
and [vectors][base-vectors] at `cd8a61068cdb5c573c13933947fbb4cfdf6633b9`
as the normative baseline, with the FleetIQ choices below. Use upstream
decisions before prose and prose before schemas. The two synthetic FleetIQ
files preserve their original `proposed` label and example-source revision
`c3b0703f2e04d45bc7dae24c303abff9d8d25db8` verbatim. Neither field selects
the protocol revision. [Verification](VERIFY.md) pins both file hashes.

[CANRover #127](https://github.com/dannypm/CANRover/issues/127) closed through
[PR #129](https://github.com/dannypm/CANRover/pull/129). The
[comparison][diff] to `22472fe39fb467040ba3cb5a000357f56711dca2` shows
unchanged [vector bytes][merged-vectors] and [schema][schema]. [AsyncAPI][api]
removes the proposed label. Accepted upstream [ADR-0024][merged-adr] confirms
the recovery rights, stored marker, opaque header handling, delayed eligibility
and application handoff used here. It adds an option to [ADR-0022][stream]
point 2 and preserves point 5's telemetry transaction. The [server guide §3][guide]
retains commit → receipt → subscriber PUBACK. Schema validation alone cannot
establish deterministic encoding, unique identities, authorization or commit.

The draft [§4.3.1][base-envelope] requires `tp` when the clock is valid.
The merged [§4.3.1][merged-envelope] explicitly excludes `ack` and `recover`.
This clarifies the existing profile rule to omit outer `tp` on both envelopes,
even when the clock is valid. For ordinary queued publications, `tp` is still
required when the clock is valid. The separate
[stable-byte rule](#original-identity-and-bytes) removes only the top-level
`tp` and `h` pairs from the publication's digest input.

The [merged specification][merged-spec] changes recovery behavior. See
[the review table](#changes-requiring-review). Those differences are **not
adopted by this pin**. Upstream explicitly warns that released firmware still
releases at PUBACK. Keep deployment and physical qualification deferred.
A sender with that behavior needs a separate durable gateway decision or a
no-go verdict before admission.

## Transport and authority

Exercise MQTT 3.1.1 and 5.0 publishers against an MQTT 5.0 normaliser.
Device MQTT 5 is a FleetIQ software test requirement beyond upstream §4.11.
Keep identical payloads and custody rules. Use a private test broker, verified
mutual TLS and distinct ephemeral synthetic principals bound to fixed client
IDs. The broker and administrators are trusted to authenticate writers,
prevent takeover and enforce exclusive grants. A forwarded PUBLISH supplies
no verified publisher principal. A digest provides no authentication.

Use exact topics of at most 96 bytes. Substitute commissioned `org`
(`[a-z0-9-]{2,16}`) and globally unique `did` (`[A-Z0-9][A-Z0-9-]{2,31}`,
also the device client ID). Each suffix below is a separate grant scoped to
that device. Deny everything else, including cross-device access.

| Topic prefix | Suffix | Writer | Reader | QoS and retention |
|---|---|---|---|---|
| `fms/v1/{org}/dev/{did}/` | `status`, `meta` | device | normaliser, authorized state consumer | 1, retained |
| same device prefix | `tlm/live`, `tlm/hist`, `evt`, `alm`, `diag` | device | normaliser | 1, never retained. Only an extra `tlm/live` copy may use 0 |
| same device prefix | `recover` | device | normaliser only | 1, never retained |
| same device prefix | `ack` | normaliser only | that device only | 1, never retained |
| `fms/v1/{org}/norm/{did}/` | `tlm`, `alm`, `evt` | normaliser only | authorized fleet application | 1, never retained |

The normaliser branch carries decoded revisions, equipment alarms and
`data.*` events. Devices have no access. Upstream also defines device
publication of `res` to server readers and subscription to command-service
`cmd`. Grant neither in this pilot. Do not subscribe the application directly
to raw telemetry or duplicate the database delivery of events, device alarms
and diagnostics.

- Use clean device sessions (3.1.1 Clean Session, 5.0 Clean Start with zero
  expiry). Set the retained QoS 1 `status` Will for this boot and connection.
  On connect subscribe to the exact `ack` at QoS 1. Publish retained `meta`
  then birth `status` separately. Require a fresh QoS 1 SUBACK before **any**
  queued send, recovery or live copy. On refusal, downgrade or 30 s timeout
  reconnect with backoff. Verify subscriber grants and actual delivery QoS.
- Keep a durable normaliser session with expiry at least 24 h and on-disk
  broker queuing. Preserve evidence of original retain flags on queued
  traffic and receipts, including live forwarding. Reject and report illegal
  retention. Keep retained snapshots separate from live status evidence.
- Bound payloads by `lim.maxp` (device default 1,400 bytes, range 512–16,384).
  Support 16,384-byte server payloads plus bounded MQTT overhead. Keep
  independent byte, rate, queue, database and receipt latency budgets.
  Never relax the synthetic adapter's 1,024-byte packet limit.

## Original identity and bytes

The key is the authorized original `(org, did, ring, b, sq)` under its
tenant and registered device binding. The topic supplies identity. Reject
conflicting payload claims. Require matching channel, `mt` and ring, and
`pv: [1, 0]` for these examples. Accept compatible additive minor extensions,
ignore unknown keys semantically, store unknown events generically and count
and ignore unknown channels without granting new rights. Changed types,
meanings, required keys or topics need a new major and separate review.

| Ring on wire | Independent queue | Shared sequence |
|---|---|---|
| `t` | T, 13 MB | `tlm/live`, `tlm/hist` and `diag` |
| `e` | E, 1 MB | `evt` and device `alm` |

Persist before sending. Both `b` (creating boot) and `sq` (ring sequence)
are unsigned 32-bit integers. Advance and persist the boot before queuing
`device.boot` and connecting. Continue each sequence across boots. Restart a
lost ring at zero under a higher boot with `queue.reset`. Preserve the original
numbers, version and stable bytes across reconnect, reboot and firmware
change. Packet ID, DUP, topic suffix, route revision, digest and arrival
time never select a new logical record.

Require a single deterministic CBOR map (RFC 8949 §4.2). Reject duplicate
keys at any depth, trailing bytes, indefinite or non-preferred encodings and
ambiguous types. Remove **only** the top-level `tp` and `h` pairs. Rewrite
the definite map header for the remaining count and copy the other encoded
pairs byte for byte. Preserve nested `tp` and `h`, unknown extensions, array
order, byte strings and distinctions between integers and floats. Compare
**all stable bytes**. The receipt digest is bytes 0–15 in output order of
SHA-256 over these bytes, distinct from the eight-byte `hash16`.

JSON is a typed bench representation. Convert to deterministic CBOR using
the field types before hashing. Never hash JSON text or guess lost numeric
precision. In protocol JSON, byte strings including `raw` use uppercase hex
and `digest` uses lowercase. Fixture display fields may use lowercase for
both. Receipts and recovery tests use binary CBOR.

## Proposed FleetIQ processing boundary

Follow [ingestion isolation](../../../../docs/architecture/ingestion.md).
[ADR 0167](../../../../docs/adr/0167-authorize-mqtt-delivery-and-receipts.md)
and [ADR 0168](../../../../docs/adr/0168-preserve-mqtt-first-receipt.md)
remain Proposed. The following decisions apply only to this profile.

1. Keep peer authentication, tenant registration, package admission and
   revisioned route activation independent. The trusted host commissions
   routes, validates transport and identity, enforces input, memory, fuel,
   time and output limits, and owns writes and replies. Reauthorize at commit
   and before each live effect. On grant changes fence stale sessions,
   queued replies and in-flight work, including broker-held deliveries.
2. Run protocol parsing and catalogue decoding in isolated admitted Wasm.
   Validate all proposals before effects. Guests have no credentials, I/O
   or authority to release records. Separate source observations from asset
   binding at acquisition time. The existing WIT value interface has three
   quality states and no null. Prove bounded preservation of source bytes,
   absent versus null values, original quality codes and timing separately
   from generic projections before expansion. Stop for review if lossless
   representation is impossible. No invented values or new WIT worlds.
3. Enforce tenant-scoped uniqueness. Resolve concurrent winners against a
   fresh committed view. Preserve immutable first wire bytes, stable bytes,
   first arrival, topic, QoS, history flag and pinned route, package,
   catalogue and time context. Use the first copy's history flag for the
   first decoded revision even if the other copy arrives in reverse order.
4. Commit the applicable unit below. Immediately attempt each eligible
   receipt, then settle the incoming subscriber PUBACK. For admitted QoS 1
   without a receipt, settle only after durable disposition. Retry temporary
   failures and resolve uncertain commits before settlement. Redelivery
   after interruption repeats the comparison and authorization.

| Evidence | Atomic database work | Eligible QoS 1 outcome |
|---|---|---|
| Valid telemetry | Raw batch and frames, decoded revision, equipment alarm state and transactional outbox for all resulting messages | `accepted` |
| Valid `evt`, device `alm` or `diag` | Original record and pending application work | `accepted` |
| Authorized repeat with identical stable bytes | Confirm the complete committed result without repeating effects | Original outcome |
| Same identity with different stable bytes | Store the conflicting copy separately with a durable alert. Preserve the first winner and outcome | `quarantined` with the copy's digest |
| Verifiable, permanent content failure | Preserve exact bytes, identity, digest, reason and durable operator alert together | `quarantined` |
| Admitted damage with unverifiable identity or digest, or broken wrapper | Preserve exact bytes, topic, arrival time, reason and durable alert without claiming the key. An intact retry remains eligible | None |

Keep the same quarantine evidence for conflicts. Quarantine transfers custody
without successful ingestion. Count it separately. Never turn a temporary
outage, resource interruption or uncertain commit into permanent rejection.

**Withhold terminal receipts** on unknown or denied routes, stale authority,
unsupported or mismatched major (count and alert), identity, channel or digest
mismatch, invalid encoding without a digest, invalid recovery wrapping,
illegal retention or QoS, failed or uncertain commit, and missing evidence.
Preserve admitted damaged publications even when no receipt is possible.
No receipts for QoS 0 live copies, `status`, `meta`, command results, unknown
channels, receipts themselves, normaliser output or server-side historical
replay. A live copy can win the telemetry transaction. A later matching
QoS 1 copy still receives its outcome.

Raw enqueue alone cannot confirm telemetry. Retry outbox delivery until
broker acknowledgment. Deliver events, device alarms and diagnostics from
durable database work. Save each consumer's results and progress atomically
so it catches up once after an outage without delaying device confirmation.
No additional topics, second live subscription or shared tables between
independent programs are required.

## Application receipt

Send deterministic CBOR `{pv: [1, 0], mt: "ack", acks: [...]}` on the exact
device `ack` topic. No outer `b`, `sq`, `tp` or `h`. Each list contains 1–8
distinct identities for one device, mixing rings and boots in any order.
Each entry is exactly `[ring, b, sq, outcome, digest]` with lowercase text
ring, two u32 numbers, text `accepted` or `quarantined` and a 16-byte binary
digest. Limit payloads to 512 bytes. Split larger commits immediately by
device and size. Never wait to batch.

Validate topic, delivery flags, size, encoding, version and the **whole**
list before applying any entry. One malformed or duplicate identity
invalidates the entire receipt. Within a valid list ignore unmatched, stale,
already confirmed or wrong-digest entries. Release only matching pending
records sent at QoS 1 since startup, with the stored-recovery exception below.
A receipt may arrive before publisher PUBACK. Finish that MQTT exchange
independently. Neither positive nor negative PUBACK releases flash.

## Recovery envelopes

Send one deterministic CBOR map on `recover` with `pv`, `mt: "recover"`,
original `ring`, `b`, `sq`, binary `raw` and binary `digest` computed over
`raw`. Omit `tp` and `h`. Enforce `lim.maxp` and the normal/stored bounds
of 1,133/1,103 bytes. Verify route, protocol major, outer identity, digest
and any readable inner identity. A mismatch or malformed wrapper has no
receipt. Preserve admitted damage and alert.

- **Normal** — omit `stored`. Wrap the exact stable bytes. Apply ordinary
  acceptance and duplicate rules to valid inner records. A permanently
  unreadable inner record with verified wrapping, identity and digest can
  be quarantined. Never replace an earlier winner.
- **Permanent local encoding failure** — go directly to `stored: true`
  subject to the recovery budget. Never send `false`. Wrap the exact stored
  header and body, excluding NOR framing, checksum and padding. For v1
  compare type-derived ring, `b` and `sq` to the envelope. A server facing
  an unknown header version skips only header interpretation, verifies
  outer identity and digest and keeps the bytes opaque. This exception
  never permits an unsupported protocol major. Commit evidence with alert.
  Only `quarantined` with the matching raw digest releases stored recovery.
  Never process these bytes as accepted data.

The 24-byte little-endian v1 header contains four u8 fields (version 1,
type 1 event / 2 alarm / 3 telemetry / 4 diagnostics, clock 0 none / 1 GNSS /
2 NTP, flags 0), u32 boot, u32 sequence, u64 time in UTC milliseconds or
milliseconds since boot, then u32 clock age in seconds (`0xffffffff` without
a clock). A device unable to establish its own identity from the header
cannot fabricate a recovery.

## Sender timeline at the approved pin

- After the subscription gate serve E then T, oldest first. Within each
  sequence epoch require `sq - oldest < 128` for every queued QoS 1 send,
  independently on T and E. Track out-of-order confirmations in RAM.
  The cursor and status `oldest` stay at the oldest unconfirmed hole.
  Journal contiguous progress every 60 s on T and 5 s on E. Restart from
  the journal, replaying even confirmed but unjournaled records. Reset
  volatile counters on reboot.
- Keep MQTT in-flight limits separate (default four, reconnect on 30 s
  PUBACK timeout). Track backlog independently for each ring (§4.8.5).
  A ring enters backlog when more than `lim.inflight` of its records remain
  unsent on this connection (proposed) and leaves when all have been sent.
  Pending receipts alone do not count.
- While T has a backlog, send queued telemetry to `tlm/hist` at QoS 1 with
  `h=true`. After the fresh QoS 1 `ack` SUBACK, also send each new batch
  immediately on `tlm/live` at QoS 0 without `h`, **even at offsets of 128
  or more**. Keep the same original identity and stable bytes. When only
  E or neither ring has a backlog, use QoS 1 `tlm/live` without `h`.
  Events and alarms (E) and diagnostics (T) use their own topics with
  `h=true` only during their ring's backlog and no live copy.
- Keep the durable original queued for QoS 1 delivery and replay. It still
  counts as unsent for backlog purposes. A live copy alone never makes
  the identity eligible for a receipt or adds it to the pending set.
  It starts no receipt timer, triggers no receipt and does not count as
  recovery progress. It never transfers custody, advances the cursor or
  releases storage.
- Time the oldest unconfirmed QoS 1 send of each ring from transmission for
  120 s. Later progress never extends it. No ordinary retries or probes
  on the same connection. On timeout reconnect, renew the grant and
  resend pending work oldest first with fresh timers. Back off from 5 s,
  doubling to 15 min with ±20% jitter, resetting after 5 min connected.
- Count a connection once per affected record only if another QoS 1 record
  sent during that wait on either ring got a matching terminal receipt in
  the interval. Either outcome counts. PUBACKs, live copies and unrelated
  receipts do not. Without progress retain everything and use outage
  backoff. After five qualifying connections replace that record's next
  normal send with recovery on the next connection.
- At a missed 120 s recovery deadline keep the record, report `queue.stuck`
  in status and alert. Stop reconnecting solely for it. Keep the window
  anchored, other traffic moving and retry recovery hourly until a matching
  eligible receipt cancels it. Clear the reason when none remain.
- Limit recovery to ten distinct records per device across both rings in
  any rolling 24 h. Repeats count once. Hold the eleventh as stuck and
  automatically try it when capacity returns. Model RAM counter reset on
  reboot separately from independent server admission limits.
- A stuck record becomes a drop only on actual local skip or full-ring
  overwrite. Count it once in `recs` and its `stuck` subset. Include actual
  failed-write gaps in drop accounting. Ignore late receipts for drops.
  Include each ring's open drop range in every `status` (§4.8.3).
  When that ring's backlog drains, queue one `queue.dropped` event with the
  final range. Only `accepted` closes the range. If `quarantined`, release
  only the event and queue a new report with a new sequence after 900 s
  (proposed) or on the next connection.
- Quarantine counts as received for loss detection. Start at the first
  eligible status's oldest position, restarting at zero after ring reset.
  Bound gap processing. Require a number strictly below `oldest`, outside
  known drop ranges and still missing at the next eligible status in
  processing order before reporting `data.lost`. Exclude retained snapshots.

### Worked trace at the T window boundary

**FleetIQ interpretation.** In both the [draft][base-spec] and the
[merge][merged-spec], §4.8.5 requires immediate live copies while §4.8.7
limits sends. In both [draft][base-adr] and [accepted ADR-0024][merged-adr],
point 7 bounds each ring and point 15 keeps live copies flowing even
when stuck. Neither revision explicitly exempts offset 128. FleetIQ
narrows the send limit to queued QoS 1 so the live view stays current
while the device tracks at most 128 confirmation positions per ring.
Keep the pinned §4.8.6 reconnect and §4.8.7 recovery rules.

Use device prefix `fms/v1/demo/dev/CR1-000017/` after the subscription
grant. T127 means `(demo, CR1-000017, t, 412, 127)`, and E7 uses `e` and
the same boot. T127 joins an existing backlog before it drains. At its
live send, T0 awaits a receipt and T1–126 are already confirmed out of
order. E has no backlog. Assume MQTT slots are available.

Each row shows state after the action. **Unsent** lists durable originals
still awaiting a queued send. **Pending** lists sent originals awaiting
receipts, also retained. Numbers in the T columns omit the ring letter.
The cursor is the in-memory `oldest`.

| Action (topic suffix and QoS) | T unsent | T pending | T cursor | E pending / cursor |
|---|---|---|---|---|
| New T127 → `tlm/live` QoS 0, no `h` | 127 | 0 | 0 | — / — |
| New T128 → `tlm/live` QoS 0, no `h`. The normaliser commits it first. | 127, 128 | 0 | 0 | — / — |
| T127 → `tlm/hist` QoS 1, `h=true`. T128 is blocked at offset 128. | 128 | 0, 127 | 0 | — / — |
| New E7 → `evt` QoS 1, no `h` | 128 | 0, 127 | 0 | E7 / 7 |
| Matching T0 receipt on `ack` QoS 1. The cursor skips T1–126, making T128 eligible. | 128 | 127 | 127 | E7 / 7 |
| T128 → `tlm/hist` QoS 1, `h=true` at offset 1. No second live copy. | — | 127, 128 | 127 | E7 / 7 |
| `ack` QoS 1 with `["t", 412, 128, "accepted", digest128]` | — | 127 | 127 | E7 / 7 |

Here `digest128` is the matching 16-byte digest of T128's stable bytes.
For the queued T128 send the normaliser returns the outcome committed
for the live copy without repeating effects. T127 still holds the cursor.
If the connection drops now, replay E7 then T127 after a fresh grant.
With no new backlog T127 uses `tlm/live` **at QoS 1** without `h`.
Queued replay can earn a receipt even on this topic. Never replay the
QoS 0 copy.

## Changes requiring review

The §4.3.1 envelope clarification above is already reflected in this profile.
Compare merged §§4.3.9–10, 4.8.6–7 and 4.9 with the baseline above before
changing [simulator #113](https://github.com/stanimirivanov/fleetiq-simulator/issues/113)
or [#114](https://github.com/stanimirivanov/fleetiq-simulator/issues/114).
Identical vector bytes cannot resolve these behavioral differences.

| Owner | Merged behavior to review and test separately |
|---|---|
| #113 | Window and cursor still start at the oldest unconfirmed record. Watch the oldest **non-stuck** pending record per ring. Skip stuck records on reconnect. A timeout closes without DISCONNECT to trigger the Will. A qualifying connection also resets backoff. |
| #113 and #114 | If neither ring had another record to send during the first 60 s of the wait, repeat one confirmed record as a normal publication once per connection. Its matching receipt counts only as progress. It releases nothing and repeats no effects. |
| #114 | An outage neither advances nor resets the count. Mark a missed recovery stuck only after 120 s with other confirmed progress. Without progress or on early disconnect retry recovery on reconnect. An unrelated reconnect never advances an hourly retry. Count previously reported stuck records in the drop subset. Reissue a dropped report too. |
| Platform | Treat normal recovery as history (`h=true`) in processing only. Never insert it into `raw` or the stable digest input. Preserve first-copy provenance. Distinguish an unreadable device header (missing number counted as dropped) from an unknown server-side header version. |

## Handoff, replay and rollback

Platform owns this contract. Supply [simulator #113](https://github.com/stanimirivanov/fleetiq-simulator/issues/113)
with the reviewed platform commit SHA and [window trace](#worked-trace-at-the-t-window-boundary)
before finalizing its boundary expectations.

For [simulator #112](https://github.com/stanimirivanov/fleetiq-simulator/issues/112),
pin the reviewed **platform commit SHA** supplied with the PR and both hashes
in [VERIFY.md](VERIFY.md), run its check and compare the expected results
before publisher work. Use `E1-boot` (`demo`, `CR1-000017`, `e`, 412, 1129)
on both MQTT versions with an independent controlled responder. Withhold
the receipt across restart, reject wrong, stale, oversized and duplicate
lists, then release only the matching record. Return the pinned simulator
revision and command to platform for the lost-receipt interoperability drill.

On every upstream upgrade compare immutable revisions, examples, schema,
AsyncAPI, ACLs, limits, timers, transaction order and negative cases. Resolve
differences explicitly, rerun affected checks and publish a reviewed new
pin before switching consumers. Never track a floating branch.

Replay from immutable inputs and pinned context with independently fenced
completion. Append corrections as new revisions without rewriting accepted
history, reissuing live alarms or sending device receipts. To roll back,
disable the profile, fence sessions and live writers, preserve spool,
journals, first outcomes, quarantine, revisions, pending work, consumer
progress and outbox. Resume only with compatible readers after reconciling
uncertain commits and reauthorizing routes. Never drain into another profile
or fall back to deletion on PUBACK.

[base-spec]: https://github.com/dannypm/CANRover/blob/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/docs/protocol/04-protocol-spec.md
[base-envelope]: https://github.com/dannypm/CANRover/blob/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/docs/protocol/04-protocol-spec.md#L150
[base-adr]: https://github.com/dannypm/CANRover/blob/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/docs/decision/protocol-design/0024-server-receipts.md
[base-vectors]: https://github.com/dannypm/CANRover/tree/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/tests/vectors/protocol
[diff]: https://github.com/dannypm/CANRover/compare/cd8a61068cdb5c573c13933947fbb4cfdf6633b9...22472fe39fb467040ba3cb5a000357f56711dca2
[merged-vectors]: https://github.com/dannypm/CANRover/tree/22472fe39fb467040ba3cb5a000357f56711dca2/tests/vectors/protocol
[merged-spec]: https://github.com/dannypm/CANRover/blob/22472fe39fb467040ba3cb5a000357f56711dca2/docs/protocol/04-protocol-spec.md
[merged-envelope]: https://github.com/dannypm/CANRover/blob/22472fe39fb467040ba3cb5a000357f56711dca2/docs/protocol/04-protocol-spec.md#L150
[merged-adr]: https://github.com/dannypm/CANRover/blob/22472fe39fb467040ba3cb5a000357f56711dca2/docs/decision/protocol-design/0024-server-receipts.md
[stream]: https://github.com/dannypm/CANRover/blob/22472fe39fb467040ba3cb5a000357f56711dca2/docs/decision/protocol-design/0022-decoded-stream-for-the-fms.md
[schema]: https://github.com/dannypm/CANRover/blob/22472fe39fb467040ba3cb5a000357f56711dca2/docs/protocol/schemas/fms-v1.schema.json
[api]: https://github.com/dannypm/CANRover/blob/22472fe39fb467040ba3cb5a000357f56711dca2/docs/protocol/asyncapi.yaml
[guide]: https://github.com/dannypm/CANRover/blob/22472fe39fb467040ba3cb5a000357f56711dca2/docs/server/03-ingestion.md
