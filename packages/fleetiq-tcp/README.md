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

## Telemetry evidence

Pass the isolated proposal to `CheckedPacket::telemetry`. The host checks
every span before exposing original item slices. Resolve exact copies and
conflicts before calling `Item::decode` on new identities. A content error
leaves that body available for quarantine and does not affect neighbors.

Keep sample ordinals within the original record. Match a selected layout
with `Sample::matches_layout` before interpretation. Retain mismatches,
opaque extensions and unusable measurements as evidence. This step does
not select a catalogue, apply a configuration or issue a receipt.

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
