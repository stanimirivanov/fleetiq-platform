# FleetIQ TCP 2.0.0-rc.3 release notes

**Joint review candidate · Wire major 2 · Selector `F1 02`**

Review the [normative draft](SPECIFICATION.md), [recovery registry](registries/recovery.json), [reset vectors](vectors/reset.json) and [joint test plan](JOINT-TESTS.md) together. The release identifies a candidate for device and server review. It does not report a deployed endpoint, firmware support or successful hardware qualification.

## Review checklist for 2.0.0-rc.3

The changes from 2.0.0-rc.2 consolidate five agreed clarifications. Both teams can continue basic implementation from rc.2 during review. Once CANRover confirms this scope, rc.3 becomes the shared implementation baseline.

| Section | Clarification | New case in [continuity.json](vectors/continuity.json) |
|---|---|---|
| §5.9 | Preserve the next turn. If elapsed time is uncertain, wait an hour from recovery. For lost marks, replay and rebuild proof. The later of the shared and newly marked deadlines controls. | `lost_marks` |
| §5.11 | CANRover uses 900 continuous seconds since loss of the last accepted connection. An accepted connection ends the outage. An operator can fix the boundary earlier. | `route_outage_threshold` |
| §5.10 | Record the highest boot before a planned erase. Without safe limits for both histories, hold for a new ID, require a new production certificate and permanently retire the old ID. | `lost_boot_history` |
| §5.10 | A single queue per affected stream suffices. Offer USB export, save and verify the evidence, then erase. Resume the same decision across restart and wait for durable confirmation. | `single_queue_retirement` |
| §5.10 | FleetIQ must expose the highest verified boot across MQTT, TCP, both queues and reset boundaries, with a clear incomplete-history indicator. This belongs to the platform. | `operator_boot_lookup` |

**Compatibility check.** All seven registries retain their rc.2 contents apart from release identifiers. All 944 packet and stream fields, including receipts and negative fixtures, retain their original bytes, file names and JSON pointers. All 44 previous continuity scenarios retain their original inputs and outcomes. Only the descriptions of `fair_rotation` and `route_fails_while_pending` were clarified. The five added cases use existing bytes and simulated state. The [verification guide](README.md), [test plan](JOINT-TESTS.md), catalogue, verifier and checksums reflect these changes.

**Reference archive.** The source rc.2 ZIP has SHA-256 `c94ce2c50e75bc914f976a908ce1485a5c8ad42f675a8b72748c05190377d7e7`. The SHA-256 of its extracted `SHA256SUMS` file is `5a67625b9083fbe05e362bfede1812e1c999aa69f97800c0b6d483585cb2f34c`. For this release, use the hashes supplied with the rc.3 handoff.

## Earlier changes from 2.0.0-rc.1 to 2.0.0-rc.2

**Wire compatibility.** The 13 packet assignments, all layouts, command signature context, receipt digests and major byte remain unchanged. The source rc.1 ZIP has SHA-256 `7545c121d8484b2ede7d3cfb2292760324cad3213ee76cb91cf99cb3d4c04d92`. The 933 original packet and stream fields are byte-identical. The new [continuity suite](vectors/continuity.json) adds 44 scenarios and 11 packet fields, including matching positive and negative service confirmations. There is no release-candidate negotiation on the wire. Coordinate the agreed semantics before implementation.

CANRover reported independent agreement on 50 primary packets, 27 paired receipt entries and all reset confirmations in the three rc.1 recovery suites. This feedback supports retaining their layouts. It does not qualify the revised state transitions.

| Decision | Reason and guardrail | Sections and examples |
|---|---|---|
| Separate a switch request from fixing its boundaries | While TCP or MQTT still works, urgent traffic can continue on the old route until both queues drain. Fix immediately on an operator request during an outage, or upon route failure during deferral. No automatic discard. Only one unresolved forced switch per queue. | §§5.11–5.12 · `alarm_while_draining`, `unavailable_at_request`, `second_refused` |
| Share one failed stuck retry per rolling hour across the device | Prevent many blocked records from consuming the link. Rotate eligible identities across both queues. Advance after a failure, allow prompt consecutive successes and preserve the wait through restarts. | §5.9 · `hundred_stuck`, `fair_rotation`, `unknown_elapsed` |
| Reset reconnect backoff on a new matching terminal receipt | Each actual match proves progress, even in a partial batch. Keep outstanding deadlines and the shared wait unchanged. | §§3.3, 5.3 · `one_match`, `quarantined_match`, `changed_digest` |
| Preserve existing numbering after upgrade | A drained queue can retain a valid next number. Declare an outstanding MQTT boundary with its original boot. Distinguish genuinely blank used storage from a read failure. | §§5.10–5.11 · `intact_upgrade`, `empty_but_numbered`, `prior_mqtt_reset` |
| Persist a receiver's observation baseline | An explicitly late receiver can avoid false gaps before its first valid bound. Keep known starts at zero. Suspend comparisons on unexpected history loss. | §§6.7, 8.4 · `join_mid_period`, `known_start`, `lost_history` |
| Provide a local service path after refused resets | An ACK contains no remote high-water mark. Reconcile first. Require an actual boot above both verified histories. Preserve the refusal and loss evidence and await durable confirmation. | §§3.4, 5.10, 8.3 · `superseded_recovery`, `local_increment_too_low`, `conflict_recovery` |

**Operational details for review.** An interrupted write of a stuck retry consumes a turn once it starts. When recovery cannot establish elapsed time for an uncertain attempt, wait a full hour. If the route fails during a deferred switch, fix the pending boundaries at failure. The commissioning decision and boot high-water checks are service inputs. No new command, STATUS field or ACK field carries them. Capture them in the joint test record.

## Major 2 decision record

FleetIQ and CANRover agreed to use a new major for changed error handling and queue recovery. The packet envelope, binary records, CAN sample grammar, diagnostic IDs and operations retain their existing layouts. The standard connection continues to use mutual TLS. Signed COMMAND remains deterministic CBOR in COSE_Sign1. General CBOR conversion, a new MQTT count-quality field, monthly traffic limits and production scheduling are outside this release.

| Area | Major 2 decision | Verification |
|---|---|---|
| Version | Byte 9 is `02` on every packet. The RC suffix has no on-wire field. Unsupported HELLO gets no WELCOME. No automatic downgrade. | `compatibility.withdrawn_hello`, `future_major`, `mid_session` |
| Integrity | Recompute CRC-16/ARC, record receipts with `F1 02 10` and `F1 02 11`, and signed COMMAND with external AAD `F1 02 30`. The supplied public key is for these fixtures only. | `base.two_buses`, `command.get_17`, `operation`, `portable-can` |
| Custody | After packet and identity validation, quarantine permanent record errors independently. Retain prior outcomes for exact replays. | 82 existing cases changed, including five mixed packets. `delivery.mixed_three` adds a sixth mixed packet. |
| Progress | Isolate unresolved records and permit a different pending record as proof before the threshold. Five qualifying connections are recommended. Apply the shared failed-retry limit in §5.9. | `delivery.five_qualifying_failures`, `all_receipts_off`, `restart_behind_stuck` |
| Numbering | Reset per queue across storage replacement or loss of safe allocation. Store offline, hold transmission and confirm the exact boundary durably. | `reset.first_contact`, `repeat_after_power_cut`, `newer_supersedes`, `late_confirmation`, `both_queues` |
| Switching | Keep original representations. Share terminal position evidence across MQTT and TCP. Only an explicit operator action permits abandoning outstanding old work for a switch. | `switching.switch_without_gap`, `one_real_gap`, `interrupted_discard` |
| Counts | Reason 4 uses the exact local discard count. For reason 1 use zero when exact quantity is unknown. A terminal receipt for a stored observation remains valid even when that local copy was discarded. | `switching.forced_t`, `forced_e`, `overwrite_unknown`, `quarantine_preserves_evidence` |
| Timers | Start with 30 s for receipt wait, 30 s for assembly, 120 s for idle PING and 900 s maximum reconnect delay. | §3.3 and `delivery` timer scenarios |

### Packet assignments retained from rc.1

CANRover confirmed the reset request and confirmation layouts. The following assignments continue to govern the fixtures.

- Use one request per queue, `0x05 QUEUE_RESET` with ten body bytes. Reply with `0x06 QUEUE_RESET_ACK`, echoing all ten followed by CONFIRMED, SUPERSEDED or CONFLICT. Two queues may be held independently. The [registry](registries/recovery.json) allocates the six reasons and three statuses.
- Use the original reset boot and first sequence zero. Reuse the receipt-duration setting for a separate reset response wait. Queue state is stored before allocation or send. Keep the durable raw request for retry.
- A readable identity requires the first 12 bytes, a matching queue and a nonzero boot. Duplicate full identities reject the packet. Scope collision checks to a numbering period. Require one independent proof per counted isolated failure.
- Preserve the original boot on alarm references. Compare numbering periods before comparing sequence numbers. Where a loss range cannot be assigned truthfully after a second reset, retain evidence for reconciliation and signal incomplete reporting.
- Retain the MQTT report’s original count and its provenance. Current range-based reports are upper bounds. The TCP registry makes no change to MQTT syntax.

## Withdrawal notice for 1.0.0

**Withdrawn as an implementation target.** Preserve the original files and digests for comparison only. Major 1 is reserved. The v2 package never instructs either peer to negotiate major 1 or to migrate queued bytes by merely editing a version field.

CANRover confirmed it never implemented or deployed major 1 and has no pending records encoded in it. The joint design assumes that 1.0.0 never entered production. Under the agreed one-time exception to §14.7 there is no 12-month support requirement for this unused baseline. The local FleetIQ source and deployment review found no identified dependency on FleetIQ TCP 1.0.0. The generic TCP listener and the identity-v1 component contract do not identify a FleetIQ TCP wire major. The live route, client and backlog inventory remains unverified. The FleetIQ release owner should confirm absence of deployed endpoints, dependent clients and pending records before relying on this exception. If any are found, preserve their evidence and resolve the migration explicitly. The normal support policy remains in effect for deployed majors.

## Review and handoff

1. Compare packet assignments and recovery traces on both sides. Resolve discrepancies against the normative draft before freezing the implementation target. Record the ZIP hash and exact test names with review comments.
2. FleetIQ owns the dedicated decoder, durable outcome and reset transactions, registered device mapping and cross-transport gap checks. CANRover owns persistent reset declarations, original record bytes, queue scheduling and power-safe discard evidence. The test harness must reproduce both independent and shared histories.
3. Qualify the receiver and its durable state before allowing devices to select the new route. Keep the MQTT and Teltonika paths available independently. Initial device scope covers session packets, baseline records and receipts, and reset controls. METADATA and STATUS can follow, then signed commands. Advertise only supported capabilities. A default eight-byte sampler does not establish full FD support.
4. Rollback must preserve the major and transport of every unresolved item. Disable new selection, preserve pending work and retain a compatible reader until resolved. Never revert to withdrawn major 1. The manual forced-switch procedure is a separately recorded last resort.
