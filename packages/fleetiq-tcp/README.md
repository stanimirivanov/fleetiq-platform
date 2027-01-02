# FleetIQ TCP rc.3 framing

## TL;DR

The platform host validates one incoming prefix. This import-free
[record-v1 reader](../../crates/protocol-wasm/wit/record/record.wit) independently
derives the same body spans and persistent identities from that packet.
Neither parser owns storage, device authorization or replies.

## Stream handoff

Call `fleetiq_protocol_host::record::preflight` with the current phase and
unread bytes. Limit assembly to 1,280 bytes. Retain incomplete prefixes until
more input arrives, discarding on timeout or EOF. On `Close`, end the session
without resynchronizing. On `Ready`, submit only `CheckedPacket::bytes()` to
the isolated record worker and leave any next prefix buffered.

Require a successful child exit and `CheckedPacket::agree` before using spans.
A missing or mismatched proposal gives no permission to accept, quarantine or
acknowledge. A readable 12–23 byte persistent body retains its identity for
later content validation. Follow [ADR 0187](../../docs/adr/0187-fleetiq-tcp-record-custody.md)
for exact-copy lookup, quarantine and post-commit receipts.

## Deterministic receiver

Use one [Session](../../crates/ingestion/src/tcp_session.rs) per socket
with a unique nonzero ID. The default profile is disabled. Control allows
the handshake and heartbeat. Records additionally requests settlement of
individual EVENT and TELEMETRY items. No listener is activated here.

Pass monotonic elapsed milliseconds to `step`. Respect `capacity` on reads,
reconcile `deadline` after every step and deliver a wake at expiry. A partial
packet expires 30 seconds after its first byte by default. Expiration wins
ties. Supply EOF explicitly. On replacement or cancellation, retire pending
operations in effect order and discard volatile state. Preserve committed work.

Execute effects in the runtime. Use the ticket to fetch the original packet
and correlate completions. Authenticate HELLO and obtain an owner before
acceptance. Recheck the owner before storage and each write. Use whole-packet
preflight and exact custody as described below. An uncertain commit withholds
the affected receipt. Report a write complete only after the entire reply.
On an interrupted write cancel the session. A later socket starts fresh.

Run `cargo test --locked -p fleetiq-ingestion --test tcp_session -- --nocapture`
to print the [saved replay](../../crates/ingestion/tests/tcp_session/session.trace).
This receiver-only fixture uses rc.3 base and delivery bytes, the Records
profile, elapsed origin zero and an empty single-copy store. Every decision is
explicit. Rows sort by elapsed milliseconds, numeric order and unique ASCII
event ID. The fourth field gives the input and optional originating request ID.
After the separator come owner, available bytes, deadline, durable t800 count
and ordered effects. Zero denotes absent owner or timer. The scheduler checks
both insertion orders. This local trace supplements the independent
[portable custody model](../../contracts/fleetiq-tcp/v2/behavior/README.md).

## Telemetry evidence

Pass the isolated proposal to `CheckedPacket::telemetry`. The host checks
every span before exposing original item slices. Resolve exact copies and
conflicts before calling `Item::decode` on new identities. A content error
leaves that body available for quarantine and does not affect neighbors.

Keep sample ordinals within the original record. Match a selected layout
with `Sample::matches_layout` before interpretation. Retain mismatches,
opaque extensions and unusable measurements as evidence. This step does
not select a catalogue, apply a configuration or issue a receipt.

## Commission a record reader

Apply migration 0086 before using the internal
`fleetiq_server::record_commissioning` service. Keep one instance per host.
The server must have the matching `fleetiq-protocol-admission` worker installed
beside its executable. The existing HTTP package upload can store the release.
The record management API is a Rust interface. Legacy HTTP requests, route
heads and world enums remain unchanged.

1. With fresh tenant `protocol.manage` authorization, use `load` to check the
   catalogue and stored bytes. Inspect the returned release and pins.
2. Use `admit` for the reviewed release. The worker checks the exact import-free
   record world. A different execution fingerprint needs fresh admission.
3. For the registered device and dedicated listener, read `current` and pass
   that revision to `change` with the selected release. Zero means no head.
   On conflict read again and review the selection before retrying.
4. Use `grant` with the returned revision and exact HELLO device ID. This
   reserves the ID to that registration. A replacement needs its own grant.
5. The host supplies the independently authenticated tenant and device to
   `authorize` with the dedicated listener and unmodified HELLO bytes. The
   returned pin describes a snapshot. Session ownership and fencing must
   still be checked before receiving data or replying.

To disable selection, pass `None` to `change` at the current revision. Do
this before rolling back the host. Preserve route history, admission evidence,
device ID reservations, original artifacts and pending work. Disabling a route
does not transfer its ID or reactivate any older revision.

## PostgreSQL custody

After authorization and host preflight, call `RecordCustody::outcome` before
reader execution or generic append. Use the complete original item body
without its length. A miss permits further checks only. Pass the complete
preflighted packet to `settle` for each item. Supply verified numbering
periods and use `Claim::invalid` only for permanent content errors. Withhold
on transient failures. The acceptance-only API cannot issue quarantine.
The tenant, registered device and copy ID together identify its pending work.

Follow ADR 0187 for lock order. Authority fences precede the common MQTT
device lock. This offline adapter starts at that device lock, reads the
winner in a fresh statement, then uses constraints for the period-scoped
position and original copy. A quarantine commits the bytes and one immutable
operator alert together. Notification delivery is independent. A quarantine
never creates interpretation work. The first successful conflict transaction
records all rival bodies in `ingestion.tcp_disputed_claims`. Suspend sequence
inferences for those positions pending reconciliation, even when a sibling
has no disposition yet. Keep the listener disabled pending live fencing
and history revalidation.

On commit uncertainty or disconnect, retry by exact lookup. Only fresh
session authority can authorize a reply. Apply migrations through 0085
with writers stopped. The new generated keys rewrite the offline copy
table under an exclusive lock. For rollback keep TCP writers disabled.
Retain copies, work, alerts, disputed claims and the pinned runtime
through all pending work, replay and dispute resolution. No automated expiry
is enabled.

## Qualification and rollback

On Linux run `cargo test --locked -p fleetiq-protocol-wasm --test stream`.
The test builds and componentizes the wasm32 guest, exercises the isolated
executor, and checks published base, delivery and compatibility examples.
No production route is enabled. Commissioning requires separate approval.

The added workspace package changes the lock-derived execution fingerprint.
Use [execution preflight](../../docs/operations/execution-preflight.md)
before changing readers or rolling back. Drain pending work or retain the
matching runtime with the same schema. Never rewrite historical pins.
