# FleetIQ TCP Protocol Specification v2.0.0-rc.3

**Release candidate 3 · Wire major 2 · Joint implementation review**

## TL;DR

FleetIQ TCP transports original Classical CAN and CAN FD observations from CAN0 and CAN1, with optional position, I/O, diagnostics, alarms and remote configuration. A device establishes an authorized connection, uploads immutable records and sends point-in-time snapshots when supported. FleetIQ confirms each record only after durable acceptance or quarantine. If a reply is lost, the device may repeat a record. FleetIQ returns the original outcome without repeating its effects.

| Implementation constant | Value |
|---|---|
| Transport | Dedicated bidirectional TCP endpoint, mutual TLS in production |
| Packet selector | `F1 02` at offsets 8–9 |
| Maximum sizes | 1,280 bytes per packet, 1,024 bytes per item body, 16 items subject to type and size |
| Flow control | One persistent data packet, one command and independently one reset attempt per affected queue |
| Persistent identity | Authorized tenant and device, queue, original boot, sequence |
| Integrity | CRC-16/ARC on each packet and a 16-byte digest in each record receipt |
| Start here | The annotated two-bus exchange in §2 and the [base vectors](vectors/base.json) |

**Review status.** This Markdown text is the normative draft for wire major 2. See [release notes](RELEASE-NOTES.md) for the withdrawal of the unused major 1 design and [joint qualification](JOINT-TESTS.md) for bench conditions. This candidate makes no claim of production deployment. The [registries](registries/index.json) and [test vectors](vectors/index.json) are versioned companions. The rules control over illustrative examples.

**Changes in this candidate.** §§5.9–5.11 consolidate five clarifications agreed during implementation review. They cover restart timing, loss of a route, complete loss of boot history, retirement of a refused period and the FleetIQ operator lookup. The [continuity scenarios](vectors/continuity.json) exercise these rules. Wire major 2, the [registry assignments](registries/index.json) and every existing example byte remain unchanged. No packet advertises the release candidate.

## Contents

- [1. Scope and conventions](#1-scope-and-conventions)
- [2. Framing and first exchange](#2-framing-and-first-exchange)
- [3. Connection and timers](#3-connection-and-timers)
- [4. Persistent records and raw observations](#4-persistent-records-and-raw-observations)
- [5. Durable delivery and recovery](#5-durable-delivery-and-recovery)
- [6. METADATA and STATUS](#6-metadata-and-status)
- [7. Events, alarms and clock recovery](#7-events-alarms-and-clock-recovery)
- [8. Backpressure and loss reconciliation](#8-backpressure-and-loss-reconciliation)
- [9. Diagnostic I/O dictionary](#9-diagnostic-io-dictionary)
- [10. Capture-time CAN configuration references](#10-capture-time-can-configuration-references)
- [11. COMMAND and RESULT](#11-command-and-result)
- [12. CAN acquisition formats and sampling](#12-can-acquisition-formats-and-sampling)
- [13. Device capability inventory and resource limits](#13-device-capability-inventory-and-resource-limits)
- [14. Versioning, compatibility and migration](#14-versioning-compatibility-and-migration)
- [15. Interoperability and conformance](#15-interoperability-and-conformance)

## 1. Scope and conventions

FleetIQ TCP is a manufacturer-independent application protocol. It borrows the envelope pattern of the Teltonika codec family. It has its own marker, identity exchange, records, commands and receipts. Use a dedicated decoder. Existing MQTT and Teltonika integrations continue independently. The marker has local meaning on a FleetIQ endpoint.

The sender may supply sampled raw data or individual matching frames under its acquisition policy. A sample contains the entire payload of one observed data frame. The protocol carries neither bus waveforms nor an assurance that every frame reached storage. An unknown identifier is legitimate input. Preserve raw evidence independently of catalogue availability. FleetIQ can discover identifiers, associate per-bus decoding catalogues and reinterpret historical observations later. Catalogue editing, DBC import, assignment to asset properties, retention settings and application presentation have no wire encoding here.

The words **must**, **must not** and direct requirements specify conformance. **Should** identifies a recommendation and **may** a permitted choice. A feature advertised or used must obey its entire contract. Sections marked as examples illustrate valid choices without prescribing their operational settings.

All offsets are zero-based. `u8`, `u16`, `u32` and `u64` are unsigned integers of the indicated bit width. Signed integers use two's complement. Pack fields with no alignment bytes. Unless explicitly stated, use network byte order. CAN payload bytes retain received order. The CANRover native configuration has its own endian rule. Hex dumps show octets, with whitespace for readability. Size figures exclude all transport and TLS headers. Durations use elapsed time. UTC timestamps count milliseconds since the Unix epoch.

A **record** is the durable item body sent in TELEMETRY or EVENT. A **packet** groups same-type items and has a CRC. A **snapshot** replaces current knowledge on a connection. A **receipt** transfers custody of specific records. A **result** ends a command attempt. These messages have independent state.

Version 2 has no general compression, compact CAN variant, fixed transmission interval or traffic budget. The handshake, packet framing, durable receipt behavior and raw CAN transport are the baseline. Optional support for a feature does not entitle a sender to change the baseline grammar.

## 2. Framing and first exchange

### 2.1 Stream decoder

| Packet offset | Bytes | Field | Interpretation |
|---:|---:|---|---|
| 0 | 4 | Preamble | Zero |
| 4 | 4 | L | Length from the marker through the second count, inclusive |
| 8 | 1 | Marker | `0xF1` on a FleetIQ-specific listener only |
| 9 | 1 | Wire major | `0x02` |
| 10 | 1 | Type | One type for the entire packet |
| 11 | 1 | N | Number of items, 1–16, further limited by type |
| 12 | Variable | Items | Repeat `size:u16, body:size bytes` exactly N times |
| 7 + L | 1 | N again | Must equal the first count |
| 8 + L | 4 | CRC | High 16 bits zero, low 16 bits CRC-16/ARC |

Each item size excludes its own two bytes. It is 1–1,024. The body length is `L = 5 + sum(2 + size)`. The total is `12 + L`, at most 1,280 bytes. Accept `8 ≤ L ≤ 1,268` before reading the rest. The byte limit always wins over the item limit. A maximum-size item alone consumes 1,043 packet bytes.

Compute CRC over exactly the L bytes beginning at offset 8. Use CRC-16/ARC, polynomial `0x8005` (reflected implementation `0xA001`), reflected input and output, initial value and final XOR zero. ASCII `123456789` gives `0xBB3D`. The CRC detects damaged packets. TLS supplies channel protection.

A TCP read can contain part of a packet or several packets. Consume one complete prefix at a time. Buffer an incomplete prefix within the bound. Discard an incomplete packet on disconnect. Never scan forward for a zero preamble inside an invalid packet.

### 2.2 Packet types

| Type | Message | Direction | Items | Item body |
|---|---|---|---:|---|
| `0x01` | HELLO | Device → FleetIQ | 1 | Device ID, 3–32 ASCII bytes |
| `0x02` | WELCOME | FleetIQ → device | 1 | One byte, `00` accept or `01` refuse and close |
| `0x03` | PING | Either | 1 | Four opaque token bytes |
| `0x04` | PONG | Either | 1 | Echo those four bytes |
| `0x05` | QUEUE_RESET | Device → FleetIQ | 1 | 10-byte declaration for one queue, §3.4 |
| `0x06` | QUEUE_RESET_ACK | FleetIQ → device | 1 | Exact 10-byte echo and one status byte, §3.4 |
| `0x10` | TELEMETRY | Device → FleetIQ | 1–16 | One record per item, queue 1 |
| `0x11` | EVENT | Device → FleetIQ | 1–16 | One record per item, queue 0 |
| `0x12` | METADATA | Device → FleetIQ | 1 | Fixed 17-byte prefix and descriptors |
| `0x13` | STATUS | Device → FleetIQ | 1 | Fixed 26-byte prefix and optional descriptors |
| `0x20` | RECEIPT | FleetIQ → device | 1–16 | One 26-byte outcome per item |
| `0x30` | COMMAND | FleetIQ → device | 1 | Signed command object |
| `0x31` | RESULT | Device → FleetIQ | 1 | 11-byte header and operation-specific data |

A packet never mixes types. Do not start a second outgoing packet until the previous packet's bytes are fully serialized. Full duplex operation allows work in the other direction while waiting for a response.

### 2.3 Example · Two buses and one receipt

The device sends a HELLO for `CR1-000017` and receives WELCOME. It sends one telemetry record with two CAN groups. All numbers in the byte dumps are hexadecimal. Whitespace has no wire meaning.

```text
HELLO   29 bytes
00 00 00 00 00 00 00 11 F1 02 01 01 00 0A 43 52
31 2D 30 30 30 30 31 37 01 00 00 CD D3

WELCOME   20 bytes
00 00 00 00 00 00 00 08 F1 02 02 01 00 01 00 01
00 00 6A 41

TELEMETRY   99 bytes
00 00 00 00 00 00 00 57 F1 02 10 01 00 50 01 00
01 02 00 00 00 07 00 00 00 2A 00 00 01 8B CF E5
68 00 00 00 00 02 03 00 17 00 01 01 00 00 03 01
00 00 00 00 01 F4 00 08 13 F8 FE 57 A2 43 00 FF
03 00 1B 01 02 01 00 00 03 01 00 00 00 05 00 01
53 0C 00 01 02 03 04 05 06 07 08 09 0A 0B 01 00
00 CA DC

RECEIPT   45 bytes
00 00 00 00 00 00 00 21 F1 02 20 01 00 1A 01 00
00 00 07 00 00 00 2A 00 FA C9 1A C5 75 DE 74 32
9B 83 BE 14 B9 A0 31 05 01 00 00 6F 53
```

| Packet offsets | Interpretation of the telemetry example |
|---|---|
| 0–13 | L = 87, type `0x10`, one 80-byte record |
| 14–37 | Queue 1, normal, GNSS, two elements. Boot 7, sequence 42. Base 1,700,000,000,000 ms UTC, last sync two seconds earlier |
| 38–63 | CAN0, slot 1. Standard ID `0x301`, offset 0, count 500, eight data bytes |
| 64–93 | CAN1, slot 2. Extended ID `0x301`, offset 5 ms, count 1. Flags `0x53` indicate FD, extended ID, known BRS and ESI, BRS set and ESI clear. Twelve data bytes |
| 94–98 | Repeated count 1 and zero-extended CRC `0xCADC` |

The two samples use numeric identifier `0x301`. Their bus, identifier width and frame format remain distinct. The single receipt covers the record containing both. The device may release it after matching the receipt to that record.

## 3. Connection and timers

### 3.1 Authentication and selection

Use a dedicated endpoint. For production, require mutual TLS with a provisioned per-device certificate. Verify the device ID against its authenticated registration before accepting the session. FleetIQ resolves the tenant from that registration. The packet carries no tenant claim or modem IMEI.

Use the entire HELLO item as the device ID. It must match `[A-Z0-9][A-Z0-9-]{2,31}` exactly. No terminator, embedded length or other claim is present. Use the certificate-bound registration in production. A string alone cannot prove device identity. A refused attempt cannot release any data.

FleetIQ chooses the active connection for the authorized tenant and device. An unverified attempt cannot take over an accepted session. Only the active socket may submit data, supply current state or complete exchanges. When a connection is superseded, retire its pending command attempt, discard its temporary stage and prevent its subsequent traffic from advancing the replacement session.

The device sends HELLO once per connection, then waits for WELCOME. After acceptance either end may send PING and must answer it with PONG. A new connection always starts with HELLO. Only an authenticated, authorized session accepts data or receipts. Reject an unknown packet type, unsupported version, direction error or illegal session transition by closing without a success response. Do not fall back to another codec.

The authorized production session rules also apply to reset requests and acknowledgements. A temporary plaintext bench is a separate, synthetic functional exercise under [the joint test plan](JOINT-TESTS.md). It cannot establish trusted custody or affect production records.

The device selects its configured supported major in HELLO. A listener supporting several majors can dispatch the initial HELLO using the stable preamble, length, marker and version positions. Enforce the listener's framing bound before buffering. After selection, apply exactly that major's grammar to both directions for the entire socket.

- A valid supported HELLO receives WELCOME in that same major. Use refusal body `01` only for a valid supported exchange that is refused.
- For an unsupported major, unknown packet type, bad direction or mid-session major change, close without accepting the packet, sending a receipt or executing a command. An unsupported HELLO gets no WELCOME. No version probes, automatic downgrade or fallback to another protocol.
- A later intentional switch requires a new authorized connection. Existing TLS, session authorization and counter rules continue to apply.

### 3.2 Independent deadlines

Devices may keep the connection open or connect intermittently. Either peer may initiate PING while idle. Answer a valid PING with PONG carrying its exact token, including when both peers initiate a probe. Successful two-way traffic suppresses idle probes. A heartbeat proves responsiveness only.

| Deadline | Starts | Expiry |
|---|---|---|
| Inbound packet assembly at FleetIQ | First byte of each new packet | Close and discard the incomplete packet |
| Device waiting for record receipts | Complete EVENT or TELEMETRY packet handed to the connection | Close and retry the recoverable outstanding subset on a new authorized session under §§5.5 and 5.9 |
| FleetIQ waiting for a command result | Complete COMMAND handed to the connection | Retire the attempt with outcome unknown. The connection may remain open |

Use a monotonic clock. Additional fragments, partial receipts, heartbeat exchanges, snapshots and unrelated traffic never extend deadlines. Complete assembly ends that packet's assembly timer. Only resolving all outstanding members ends the corresponding receipt wait on a continuing connection. The signed validity interval is a separate device-side constraint. Timer values, idle policy and reconnection backoff are configurable. Retry count alone never grants custody or permission to discard a record.

Use ordinary connection termination. There is no GOODBYE message. Reconnect with a fresh HELLO, including after a partial write. Drop incomplete TCP prefixes. Persist unresolved data and regenerate current snapshots when supported.

### 3.3 Recommended initial timers

| Setting | Initial value | Clock starts |
|---|---:|---|
| Device receipt wait | 30 s | Complete data packet handed to the connection |
| FleetIQ packet assembly | 30 s | First byte of a new packet. Do not start it on an idle socket |
| Idle PING | 120 s | Last sent or received traffic |
| Reconnect delay cap | 15 min | Maximum delay between connection attempts, including jitter |

These values are configurable starting points. Test both peers with the same profile. A socket read timeout shorter than the idle interval can defeat PING. Apply backoff to repeated failures and continue offline acquisition. The cap is not a fixed wait. Reset confirmations use the receipt wait duration on their own timers. Command response and signed validity timers remain independent.

**Evidence of progress.** On each valid RECEIPT that matches at least one still-outstanding record on the active authorized socket under §5.3, reset the reconnect failure counter to its initial state. The next connection failure uses the initial retry policy. ACCEPTED and QUARANTINED both qualify, even for one member of a batch. A stale, duplicate-only, unmatched or malformed reply, WELCOME, PONG or reset confirmation cannot do this. No partial receipt extends the deadline of remaining members. Keep the §5.9 proof count, per-record eligibility and shared retry wait independent of reconnect backoff. Apply the proof rule separately.

### 3.4 QUEUE_RESET and QUEUE_RESET_ACK

These two control packets establish the numbering period defined in §5.10. Support them on the baseline connection after an accepting WELCOME. No METADATA, wall clock, command signing key or prior queue record is required. Handle exactly one queue per control. For loss of both queues send two independent requests. Keep at most one current reset request per queue and socket. A later reset can supersede an earlier one. This control exchange occupies neither the data nor the command slot.

| Body offset | Width | QUEUE_RESET `0x05` | QUEUE_RESET_ACK `0x06` |
|---:|---:|---|---|
| 0 | u8 | Queue, 0 EVENT or 1 TELEMETRY | Exact echo |
| 1 | u8 | Reset reason below | Exact echo |
| 2 | u32 | Boot of the numbering restart, 1–4,294,967,295 | Exact echo |
| 6 | u32 | First sequence, zero in this major | Exact echo |
| 10 | u8 | Absent | Confirmation status below |

Queue reset reasons are separate from QUEUE_DROPPED reasons.

| Code | Reset reason |
|---|---|
| `00` | OTHER, a known numbering restart for another reason |
| `01` | INITIALIZE, first use |
| `02` | ERASED |
| `03` | REFORMATTED |
| `04` | REPLACED, queue storage replaced |
| `05` | ALLOCATION_STATE_LOST, next sequence cannot be safely recovered |

| Status | Name | Action on an exact match to the pending request |
|---|---|---|
| `00` | CONFIRMED | The boundary is durable. Record confirmation and allow this queue to send. |
| `01` | SUPERSEDED | A newer boundary already exists. Keep the affected queue held. Reconcile with the latest local evidence or service the device. |
| `02` | CONFLICT | Inconsistent declaration or existing history. Keep the hold and require reconciliation. |

Require an accepted, active socket and the proper direction. A bad envelope, illegal phase, wrong direction, wrong item count, wrong constant length, reserved reason or status, invalid queue, zero boot or nonzero first sequence closes without applying that control. A well-formed response that fails to match the current socket and all ten request bytes does nothing. Only CONFIRMED opens the affected queue. Neither negative status restarts numbering, discards evidence or authorizes inventing a later boot. Do not spin on an unchanged negative response. Service the unaffected queue.

Start a separate monotonic wait when the complete request is handed to the socket. Unrelated traffic cannot extend it. On expiry retire that attempt, keep the hold and retry the identical request with backoff while current. A functioning socket can continue other work. After disconnect reauthorize before sending the pending request. A transient storage failure at FleetIQ yields no confirmation. No control receives a data RECEIPT. A reset confirmation never releases a record.

**Service after a refusal.** On a matching SUPERSEDED or CONFLICT latch the hold for that declaration across reconnects and restarts. Determine whether a newer valid local declaration exists or the exact durable boundary can be reconciled with FleetIQ. Where safe, recover that declaration through the ordinary confirmation procedure. Never act on a refusal of an obsolete attempt. If reconciliation fails, only the explicit local service procedure in §5.10 can retire the held period. A timeout is not a refusal.

**Worked reset.** A device replaces telemetry storage in boot 42. The first sequence is zero. In [the reset suite](vectors/reset.json), `replace` has L = 17 and a ten-byte body. Its `replace_ack` has L = 18 and an eleven-byte body. The echoed boot stays 42 if the board reconnects in boot 43.

```text
QUEUE_RESET   29 bytes
00 00 00 00 00 00 00 11 F1 02 05 01 00 0A 01 04
00 00 00 2A 00 00 00 00 01 00 00 3B CA

QUEUE_RESET_ACK   30 bytes
00 00 00 00 00 00 00 12 F1 02 06 01 00 0B 01 04
00 00 00 2A 00 00 00 00 00 01 00 00 77 39
```

## 4. Persistent records and raw observations

### 4.1 Header

The item body starts with this 24-byte header. Every offset here is relative to the **item body**, after the two-byte size.

| Offset | Bytes | Field | Meaning |
|---:|---:|---|---|
| 0 | 1 | Queue | `0x00` event queue for EVENT, `0x01` telemetry queue for TELEMETRY |
| 1 | 1 | Priority | 0 normal, 1 high, 2 urgent |
| 2 | 1 | Clock | 0 boot-relative, 1 GNSS UTC, 2 NTP UTC |
| 3 | 1 | Element count | 1–255, constrained by remaining bytes |
| 4 | 4 | Boot | Original boot number, starting at 1 |
| 8 | 4 | Sequence | Persistent sequence in the queue, starting at 0 |
| 12 | 8 | Base time | Milliseconds since the originating boot for clock 0, otherwise Unix milliseconds |
| 20 | 4 | Clock age | Seconds since synchronization, `0xFFFFFFFF` when unknown. Clock 0 requires this sentinel |
| 24 | Variable | Elements | Type, length, value repeated exactly as counted. No trailing bytes |

Use the oldest CAN sample in the record as the base time. At least one CAN sample across all groups then has offset zero. With no CAN samples use the observation or event time. Retain the acquisition clock and time on retries, even after synchronization or a reboot. Add offsets with checked arithmetic. The wire supports 64-bit uptime. A sender using a wrapping hardware clock must account for wrap before encoding.

A record is immutable once queued. Its identity is the authorized tenant and device, queue, original boot and sequence. A reconnect never changes it. Persist the next sequence per queue across restarts within its numbering period. Only §5.10 permits a fresh period under a higher boot. Never reuse an identity or silently wrap a counter. If continuity cannot be established, stop issuing new identities pending recovery.

Use one capture boot, clock source and continuous time interval per CAN record. Split at a transition between uptime and UTC, a switch of GNSS and NTP, a clock step or an unrepresentable offset. Clock age refers to the record base. Measure sampling deadlines on elapsed time. Retain the original CAN reception timestamps. A clock anchor can establish UTC later without rewriting the captured body.

### 4.2 Record elements

Each element begins with `tag:u8, length:u16` followed by exactly `length` bytes. The length excludes the three-byte element header. Values must be nonempty. The item must contain exactly the announced number of elements. Preserve their original order.

| Tag | Meaning | Multiplicity |
|---|---|---|
| `0x01` | GPS fix | Zero or one per telemetry record |
| `0x02` | Raw I/O | Zero or one per telemetry record |
| `0x03` | One CAN bus group | Zero or one per bus in a telemetry record |
| `0x04` | Event | Exactly one in EVENT, forbidden in TELEMETRY |
| `0x05`–`0x7F` | Unknown critical element | Preserve and quarantine the identifiable record |
| `0x80`–`0xFF` | Optional extension | Keep the exact bytes in storage and digest. Skip interpretation if unknown |

Tag zero is invalid. A telemetry record needs at least one GPS, I/O or CAN element, unless an unknown critical element prevents interpretation. EVENT permits only the event element and extensions. An unknown CAN identifier is valid data, distinct from an unknown critical element.

For a recognized persistent extension also enforce its legal parent. Tag `0x81` belongs only in TELEMETRY, `0x82` only in an alarm transition, and `0x86` only in the specified loss events. A recognized, misplaced element is a record-level failure under §5.2. Tags in snapshot bodies have independent scopes.

#### Raw CAN group

| Value offset | Bytes | Field |
|---:|---:|---|
| 0 | 1 | Bus number. CANRover uses 0 for CAN0 and 1 for CAN1. Other assignments are reserved in this edition |
| 1 | 1 | Source slot, 1–255. CANRover maps `a1` to 1 and `a2` to 2 |
| 2 | 1 | Number of samples, 1–255 subject to the item bound |
| 3 | Variable | Consecutive CAN samples. No padding or per-sample length prefix |

A record can have CAN0 alone, CAN1 alone, or both, in either order. The same numeric ID may appear on both buses. Within one bus, the same numeric ID can have separate acquisition rules for Classical CAN and CAN FD, or one rule covering both. Each incoming frame has one effective action. The actual frame format is carried by sample flag `0x02`. Identifier width is recorded independently by flag `0x01`. The wire permits repeated observations. Never deduplicate on ID or timestamp or infer frame format from payload length.

#### Raw CAN sample

| Sample offset | Bytes | Field | Rule |
|---:|---:|---|---|
| 0 | 4 | CAN ID | Numeric ID only. At most `0x7FF` for standard and `0x1FFFFFFF` for extended |
| 4 | 4 | Time offset | Unsigned milliseconds after the record base |
| 8 | 2 | Observed count | Frames observed since the previous sample, including this one. 1–65,535. The maximum means at least 65,535 |
| 10 | 1 | Flags | See below |
| 11 | 1 | D | Actual payload byte count, not the CAN DLC code |
| 12 | D | Data | All payload bytes, unchanged, including leading and trailing zeros |

| Mask | Set when |
|---|---|
| `0x01` | Extended 29-bit ID |
| `0x02` | CAN FD |
| `0x04` | A change triggered this sample |
| `0x10` | Bit rate switch (BRS) was set |
| `0x20` | Error state indicator (ESI) was set |
| `0x40` | BRS and ESI are known for this FD sample |

Masks `0x08` and `0x80` are reserved and must be zero. Classical CAN requires `(flags & 0x70) == 0`. FD with unknown status requires bits `0x10` and `0x20` clear. A receiver must distinguish unknown status from a known zero. Send only data frames. Remote requests, error frames and reassembled higher-level messages are outside this edition.

Classical CAN allows 0–8 bytes. FD also allows 12, 16, 20, 24, 32, 48 and 64 bytes. A sample occupies `12 + D` bytes. A standalone one-bus, one-sample telemetry packet occupies `61 + D` bytes. End the record before exceeding its size or time range. Start a new record with a new identity and time base. Never split a CAN sample, pad it or silently truncate it.

A well-formed frame with an unexpected configured width or format remains valid raw evidence. Record the mismatch and withhold that sample's interpretation. A source must never represent a truncated FD capture as a complete shorter frame.

#### GPS, I/O and event values

**GPS** has a fixed 28-byte value. Omit the element when no valid fix exists. Fix time is independent of the CAN base.

| Offset | Bytes | Value |
|---:|---:|---|
| 0 | 8 | Fix time in Unix milliseconds |
| 8 | 4 | Signed longitude in 10⁻⁷ degrees within ±180° |
| 12 | 4 | Signed latitude in 10⁻⁷ degrees within ±90° |
| 16 | 4 | Signed altitude in millimetres. `0x80000000` unknown |
| 20 | 2 | Speed in centimetres per second. `0xFFFF` unknown |
| 22 | 2 | Course in hundredths of degrees, 0–35,999. `0xFFFF` unknown |
| 24 | 1 | Fix dimension, 2 or 3 |
| 25 | 1 | Satellites. `0xFF` unknown |
| 26 | 2 | HDOP in hundredths. `0xFFFF` unknown |

**I/O** contains one or more entries of `id:u16, size:u16, bytes[size]` to the end of the element. Require unique I/O IDs and nonempty values. Preserve bytes as received. Unit and value interpretation live outside the transport.

Every u16 I/O identifier, including zero, is available subject to its registry. Empty values are invalid. The observation time of I/O is the record base. If the observations differ in time from the earliest CAN sample, use another record. For example, `02 00 05 00 00 00 01 00` carries the single value `00` at profile I/O ID zero.

The EVENT value begins with a nonzero `code:u16` and follows §7. GPS, I/O and CAN elements cannot accompany it.

## 5. Durable delivery and recovery

### 5.1 Receipt encoding

A RECEIPT contains one or more items. Each size is `0x001A`. One item confirms a whole persistent record, including every bus it contains.

| Item offset | Bytes | Field |
|---:|---:|---|
| 0 | 1 | Original queue |
| 1 | 4 | Original boot |
| 5 | 4 | Original sequence |
| 9 | 1 | Outcome. `0x00` accepted or `0x01` quarantined |
| 10 | 16 | First 16 bytes, in output order, of the SHA-256 digest defined below |

For telemetry compute `SHA-256(F1 02 10 || original item body)`. For events replace `10` with `11`. The three prefix bytes are binary marker, version and original packet type. Append the exact item body starting at the queue byte, including every element as sent. Exclude the two-byte item size, packet length, counts, CRC, other records and all session metadata. No text conversion or reserialization. This lets a sender repack a retry without changing its digest.

### 5.2 Receiver validation and commitment

For TELEMETRY and EVENT make the following distinction before returning any outcome. A valid CRC establishes packet integrity only. FleetIQ binds the tenant and device to the authorized session.

| Scope | Examples | Receiver action |
|---|---|---|
| Whole packet or identity | Wrong session, type, direction, length, CRC, repeated count, missing identity bytes, impossible queue or boot, duplicate full identities | Close without new effects or any receipt for this packet |
| One bounded, identifiable record | Invalid FD length, bad TLV boundaries, invalid clock, duplicate I/O ID, illegal event field, wrong configuration slot | Durably quarantine this exact record. Continue with the other records |
| Individual measurement | Known bounded diagnostic with an unusable scalar value | Preserve the raw entry under §9.8 and process the other observations |
| Storage or service unavailable | Missing durable write, unknown commit result, inability to establish prior custody | Withhold the affected receipt. Keep completed outcomes |
| Snapshot | Valid envelope, invalid METADATA or STATUS body | Discard the candidate under §6.11. No receipt |

1. Validate the entire envelope and every item boundary under §2. Verify each identity before any new effects. For a persistent item require at least the first 12 bytes, queue at offset 0 matching its type, boot at offset 4 greater than zero and sequence at offset 8, including zero. The sequence ends at offset 11. Check all identities for duplicates even when the bytes are identical. These checks are packet-wide. Two different boots claiming one position have distinct identities and follow the collision rule below.
2. Use the original type, major, tenant, device, queue, boot, sequence and complete body to look up each prior outcome. For a proven repeat, return that outcome even if a newer decoder would now diagnose an error. Retain the finding separately. Never let a change of decoder reapply an observation.
3. Validate each remaining item within its declared boundary. The minimum valid record header is still 24 bytes. An item of 12–23 bytes with a valid identity therefore earns quarantine. A record's internal element count or length cannot consume a neighbor. Unknown critical elements, recognized elements in the wrong parent, violated record constraints and changed copies of a known identity follow the quarantine rule. Never trust a damaged internal length to locate another item. Valid unknown values keep their defined opaque handling.
4. Commit dispositions independently after packet-level checks. A mixed packet may yield both ACCEPTED and QUARANTINED. Never apply a quarantined body to live state. Any subset of durable outcomes can be sent in any order. When reporting an invalid body, hash every original byte, including the invalid portion. No new failure message or per-item reason is carried by RECEIPT.

For example, `mixed_three` in [the delivery suite](vectors/delivery.json) contains two valid records around a 12-byte identity. Its outcomes are `00 01 00`. In `short_identity` the second item has only 11 bytes. The socket closes before the first item commits.

**Commit outcomes**

- Commit each valid, authorized record independently. **Accepted** means the server durably stored the raw bytes, identity, outcome and required processing results or pending work in the agreed transaction. For telemetry include the decode revision, resulting alarm state and pending publications. If no decoder applies, store an explicit pending or empty interpretation and preserve the original for later decoding. Never turn an unknown CAN ID into a failed transport.
- **Quarantined** means the server durably stored the exact identifiable bytes, reason and an operator alert for a permanent content failure. This transfers custody without claiming successful ingestion. A changed record under an existing identity leaves the original intact. Quarantine the conflicting bytes separately and return their digest. Compare the full stable content on retries.
- Send receipts promptly after confirmed commit. An unchanged retry receives the same outcome, without repeated effects. Withhold receipts on failed or uncertain commit, transient unavailability, unverified identity or unauthorized input. Do not infer success from a TCP write, a socket close or a record count.

For an otherwise valid identifiable record containing an unknown critical element, use durable quarantine. An exact previously committed quarantined body receives its original disposition. Preserve the evidence needed to compare complete content and restore outcomes throughout the supported replay lifetime. If prior custody cannot be verified, withhold success. Independent retention policies cannot justify a digest-only match.

**Sequence collision.** Sequence numbers persist across ordinary boots. Two different boots claiming the same tenant, device, queue, numbering period and sequence occupy one disputed position despite having distinct receipt identities. Preserve an existing committed outcome. Quarantine each new conflicting claim. If both first appear in one valid packet, quarantine both. Return separately matched outcomes only after durable custody. Do not apply conflicts to live state. Suspend sequence-only conclusions at that position pending reconciliation. The same number in different queues is independent.

### 5.3 Device release and outstanding packet

Validate the entire receipt packet first. Require distinct full identities within it, queue 0 or 1, nonzero boot, outcome 0 or 1, exact item sizes and correct framing. An invalid packet releases nothing and closes the connection. For each well-formed item match only the still-outstanding records sent on this authorized socket. Require both the full identity and digest. An unmatched entry, stale outcome or wrong digest has no effect on other valid matches. Never release an unsent record, including one queued locally with the same identity.

Either terminal outcome releases the matching record. Track quarantines separately. A receipt can acknowledge any subset in any order. Never infer a successful prefix. If commitment was interrupted after some independent commits, replay only unconfirmed records. Returning a prior outcome must not repeat a side effect.

1. Keep at most one persistent data packet in flight per device, either EVENT or TELEMETRY. While it is pending, continue acquisition into available buffers. Keep servicing heartbeats, COMMAND and RESULT and best-effort snapshots when writable. Serialize complete packets on each stream.
2. FleetIQ sends receipts promptly after durable commit. When busy it can slow reads and withhold receipts for uncommitted records. Use neither quarantine nor fabricated success to free device space. If progress is impossible, close the connection. Preserve the existing timeout, reconnect and HELLO rules.
3. Release only individually matched identities and digests. After a partial receipt, unresolved items remain pending. Retry unchanged bodies on an authorized socket. The ordinary retry set excludes new items. Only the isolation procedure in §5.9 permits interleaving another exchange before resolution. Never overlap two data packets in flight.
4. At the next eligible send, prefer high-priority events, including loss reports. Give waiting telemetry progress under a sustained stream of events. No overload command, PAUSE, additional acknowledgment, fixed scheduling ratio or new timer is introduced.

For example, the receipt for [302, 300] in the test batch [300, 301, 302] leaves only 301 outstanding. After disconnect and a new authorized session, retry 301 unchanged. A lost receipt may cause a duplicate delivery, which contributes to loss totals only once.

### 5.4 Storage and offline acquisition

Continue the configured acquisition during outages as resources permit. Keep independently protected capacity for event and telemetry reporting. A device need not use a particular storage technology, size, overwrite policy or checkpoint interval. Automatic replay covers unresolved work. There is no v2 operation to request retransmission of an arbitrary already-confirmed range.

Require a recoverable, durable copy before first send even when online. An implementation may store the item body or a versioned representation that reproduces every byte exactly, including after a firmware change. Keep read support for pending formats or safely drain them before an incompatible change. Do not regenerate old records from the current configuration.

**Boundary.** A frame waiting in RAM or an open sample batch may still be lost on abrupt power failure. Close and persist an open batch when feasible. Report only losses for which evidence exists. No guarantee of recovery for uncommitted observations is implied.

### 5.5 Recovery of an outstanding exchange

| Available evidence after interruption | Next persistent send |
|---|---|
| Connection lost, outstanding set known | After authorization isolate unresolved members under §5.9. No fresh items in a retry packet. |
| Reboot, exact outstanding set and individual outcomes retained | Apply the same rule. A boot change alone does not permit adding new work to that retry. |
| Reboot, outstanding packet membership lost but durable pending records and safe identities recoverable | Reconstruct the pending set conservatively from each queue's checkpoint and any trustworthy individual outcomes. New packets may group those recovered records by type. |
| A terminal receipt reached RAM only | The record can reappear in the scan. FleetIQ returns the original outcome for identical bytes without duplicating effects. |
| Original identity or queue allocation uncertain | Apply §5.6. Do not reconstruct IDs from guesses. |

The `repacked_retry` examples in the base and acquisition suites exercise reconstruction after loss of packet membership. When the outstanding set survives, isolate its unresolved members and apply §5.9. Never add fresh items to a retry packet.

A durable release position may advance only across a contiguous prefix fully accounted for by terminal receipts or permanent local disposition with loss evidence retained per §8.2–§8.3. Remember later individual confirmations across gaps where available. If those confirmations are lost during a crash, prefer an exact duplicate to skipping a potentially unresolved record. Never use the largest returned sequence as a cumulative receipt.

If any exact local copy survives, an outstanding item remains retriable. If one becomes irretrievably unavailable, preserve evidence of the proven loss. End a connection whose exchange can no longer complete. Retry surviving unresolved members after reconnect and then send the loss report at the next eligible opportunity. With no survivors, skip the empty retry. A timeout cannot establish local loss. A local drop cannot undo prior server custody.

For example, the device sends events 300 and 301, then permanently loses 300 before either receipt arrives. Reconnect and retry 301 unchanged. Use a later event number to report the local loss of 300. If FleetIQ already holds 300, retain both facts.

**Acquisition reference example.** Treat the boot 42 reconnect as a queue rebuild without the old in-flight list. The scan finds 900 and 901, both captured in boot 41. Their 91-byte bodies fit together in a 203-byte packet. A 73-byte receipt covers both. Record 900 retains reference 17 and 901 retains 18. If only 900 was in flight and this fact survived, retry 900 first and send 901 after the exchange resolves.

### 5.6 Recovery when sequence or boot state is uncertain

Never reuse a consumed sequence in its numbering period. If continuity is lost, follow §5.10 before new allocation. Require a trustworthy next number for each queue before allocating in that queue. A scan of surviving records alone can miss a failed write.

For example, the newest readable telemetry record is 108. A persisted allocation record proves 109 was consumed, even though its write failed. The next telemetry number is 110. Report 109 as a failed write only once its permanent absence is established. If the upper bound cannot be trusted, suspend new allocations in that queue. Never guess 109, silently start at zero or use a reboot to hide a gap.

Permit the other queue to continue if its own sequence state, shared boot, device identity and session remain trustworthy. Existing verifiable pending items retain their original identities and ordinary receipt rules. Omit queue boundaries that cannot be established. If the shared boot or device identity is unsafe, suspend new identities for both queues. An unaffected queue can progress as described in §§5.9–5.10. Never send on an unauthorized session.

### 5.7 Backlog scheduling and freshness

1. Complete eligible known retries first, with the progress exception in §5.9. For newly scheduled work retain §5.3 event preference and telemetry progress. Start telemetry with the oldest eligible pending item.
2. While there is a backlog, allow a recently captured, still pending CAN telemetry record in the same packet if there is room and the device can track its receipt independently. Prefer the newest available such record. Fill other available space with older pending items. Include each identity once.
3. If the two records cannot fit, or acknowledging a distant record would exceed the available receipt tracking, keep oldest-first progress. A device with only sequential queue access can always use FIFO. This option never requires a second packet in flight, a second copy, or an extra queue.
4. An early receipt for the newer item clears only that item. Skip it later if its terminal outcome is known. The oldest unresolved sequence still determines the queue boundary. A reboot with lost confirmation state follows §5.5.

For example, with pending 100–104 and capacity for two items, a permitted packet is [100, 104]. If only 104 is acknowledged, 100 stays outstanding and the queue's oldest remains 100. If two records are each 1,024 bytes, the pair would occupy 2,069 bytes. Send the oldest by itself. This policy gives history progress but cannot promise fresh CAN data within a fixed delay during a long outage or while an earlier receipt is missing.

### 5.8 Observation order and arrival order

Use the existing TELEMETRY and EVENT types for historical records. No replay flag, new per-sample byte, historical packet type, extra digest or additional receipt. In the same numbering period a sequence below the snapshot's `next` indicates previous allocation. It cannot tell FleetIQ whether the device was offline at capture.

- Retain all valid observations, including identical CAN IDs and timestamps. Apply transport deduplication by the authorized record identity and original bytes. Different records can carry genuine identical observations.
- Determine observation order from comparable capture evidence within the relevant stream. Apply the sample offset and a valid same-boot CLOCK_ANCHOR for uptime when needed. Preserve original bytes. A late observation cannot replace a demonstrably newer value just because it arrived later.
- If order is uncertain, store the observation without asserting freshness or using reception time as capture time. A later anchor may resolve the ordering. Queue sequence orders allocation within one queue and cannot impose a common clock across both queues.
- Preserve current METADATA independently of historical configuration references. Follow §7.13 for alarm occurrences and snapshot boundaries, and §9.7 for comparable counters. A late activation cannot reopen a matching cleared occurrence.

### 5.9 Isolating a record that receives no receipt

Keep one data packet in flight on the active socket. Separate a pending record on flash from an in-flight packet on a socket. Closing a socket ends its transmission attempt, never its original custody obligation. The following narrow scheduling exception takes precedence over ordinary retry ordering in §§5.3–5.7.

1. After an interrupted batch, remove only proven terminal outcomes. Retry the unresolved items individually on authorized connections, with their original bytes. A failed batch is not evidence against a particular member. A prior singleton transmission can serve as the isolated attempt. Do not classify a partial write as a completed attempt.
2. After a complete isolated send fails to obtain a matching receipt by timeout or disconnect, keep that record pending. On a subsequent authorized connection allow a different pending record from either queue to go first, including newly queued work. Prefer an urgent event. This exception is available **before** the failure threshold. Send a separate packet. Never mix new work into the failed retry or send two concurrent data packets.
3. Count the failed connection once for the suspect identity only after a different submitted record obtains a correctly matched ACCEPTED or QUARANTINED receipt on a subsequent authorized connection. Use at most one unproven failure per suspect. Repeated failures without proof replace that unproven attempt and cannot accumulate credit for a later single success. Proof consumes the attempt. Multiple receipts for the alternate traffic add no extra credit. An unmatched receipt, PONG, WELCOME, snapshot, control reply, broker acknowledgement or passage of time supplies no proof.
4. With no other work or no terminal progress, retain the record and use outage backoff. Do not manufacture test observations. The outage alone neither increments nor resets proven failures. Resume pending work fairly as connectivity returns. A later matching terminal receipt for the suspect on its current retry ends isolation immediately.
5. The recommended threshold is **five qualifying connections** per record. At the threshold mark the item stuck, retain its identity and exact bytes, and keep it pending at the release boundary. Continue other traffic. Report the present count across both queues through `0xD603 STUCK_RECORDS` when available. Do not delay other transmissions for this diagnostic. Repeated attempts for a stuck item do not increase the gauge.
6. A newly stuck identity first becomes eligible **one hour** after being marked. Use elapsed time. Select eligible identities in round-robin order across both queues on the device. Retry one at a time in a singleton packet, with the original bytes and the ordinary receipt deadline. Skip held or ineligible work. New arrivals cannot continually displace older eligible records. Continue serving normal work and urgent events between attempts. Follow §5.11 for the selected transport.
7. **At most one failed stuck retry per device per rolling hour.** If the attempt times out or the connection is lost before a matching terminal receipt, retain the record, advance the rotation past it and block all further stuck retries until 3,600 seconds after failure. This includes an interrupted write once transmission of that stuck record has begun. An idle disconnect before starting a retry consumes no turn. A failed initial send, batch or isolation probe does not consume this allowance. The shared wait never blocks other eligible traffic. A matching quarantine releases the pending copy under §5.3. Apply the evidence rule in §8.3 separately. A new socket, a different queue or a receipt for ordinary traffic cannot shorten the shared wait.
8. A matching ACCEPTED or QUARANTINED on the current retry removes the mark, updates the gauge and advances only the settled prefix. The next eligible stuck record may be tried immediately. A success imposes no new wait. Never overlap attempts or accumulate unused turns. When the shared wait expires, start with the next eligible record in rotation. If only the failed record remains eligible it may be tried again. An explicit operator skip requires durable discard evidence under §§5.12 and 8.

**Recovery and rotation state.** Keep pending bodies, safe release positions and required evidence durable. One release cursor per queue is sufficient. For the shared rotation it is enough to persist the next turn if it uniquely identifies the intended record across both queues and preserves fair progress through power loss. A rotation pointer alone proves neither receipt nor stuck status. Preserve progress on reconnect. Never use a wall clock change to bypass a wait.

- If elapsed time for a potentially active wait or interrupted stuck retry cannot be established after restart, wait a full 3,600 seconds from recovery before any stuck retry. If timing survives, retain the original deadline.
- If stuck marks or proof counts were lost, resume ordinary replay from the saved release positions with unchanged record identities and bytes. Re-establish proof under steps 1–5 before declaring a record stuck again. Ordinary replay, isolation probes and urgent traffic may progress during the shared wait. Return earlier terminal outcomes for exact replays without repeating effects. Never fold a known stuck record into an ordinary batch.
- A newly marked record, including one marked again after restart, waits 3,600 seconds from marking. Use the **later** of its own deadline and the shared deadline. Apply the existing eligibility and rotation rules at that point. A surviving mark keeps its original eligibility time when known.

In `fair_rotation`, both timing and marks survive the restart at second 100, so the failure at 30 blocks stuck retries until 3,630. In `unknown_elapsed`, the marks survive but the clock is uncertain. Recovery at 90 moves the shared deadline to 3,690. In `lost_marks`, recovery at 100 establishes a shared deadline of 3,700. A fresh mark at 400 makes that record eligible no earlier than 4,000. See the [continuity cases](vectors/continuity.json).

**Rotation example.** T800, E301 and T801 are eligible in that order. T800 fails at elapsed second 30. At 3,629 even E301 must wait for its stuck retry. Ordinary traffic can continue. At 3,630 start E301. If its reply succeeds, T801 can follow immediately. After success it is T800’s turn again. A new failure at 3,660 would block stuck retries until 7,260.

**Example.** Send telemetry 800 alone. Its connection fails. After WELCOME on the next socket send urgent event 301. Its matching receipt qualifies one failure for 800. Four further isolated failures, each followed by independent proof, qualify the fifth. The gauge becomes one. If every receipt is withheld for ten minutes, no new failure qualifies. See [the delivery tests](vectors/delivery.json).

### 5.10 Queue numbering periods and reset recovery

A **numbering period** starts at a confirmed reset boot for the affected queue and runs up to the next reset boot, exclusive. A queue with no prior reset uses the original period, represented internally by zero. No extra generation bytes appear in a data record or receipt. For a given original boot, select the greatest applicable reset boot less than or equal to it. Scope that lookup to the authorized tenant, registered device and queue. Reset chronology uses the original boot, never arrival order. Within a period allocate each sequence once across ordinary restarts. Stop before wrap. Reboot, reconnect, configuration changes and transport selection alone never start a period.

**Upgrade and first use.** Examine each queue separately. An intact queue with trustworthy allocation continuity and no reset declaration to confirm continues its original sequence after a firmware update or first TCP connection. Send no QUEUE_RESET in that case, even if every stored item is already acknowledged. Complete old deliveries over their original route. Replay a known MQTT boundary that still needs TCP confirmation under §5.11 with its original boot. If the device knows there was a reset but cannot establish its identity, reconcile the boundary before claiming continuity.

Use INITIALIZE only for a genuinely new queue starting at zero. Use ERASED for previously used storage found blank when the device cannot distinguish erasure from replacement. A readable, drained queue is distinct from blank storage. Use REPLACED for a known replacement, REFORMATTED for a known reformat and ALLOCATION_STATE_LOST where the next number cannot safely be recovered from surviving state. An I/O error alone cannot establish blank storage. Require trustworthy boot continuity for every fresh declaration.

**Device procedure**

- On first initialization or genuine loss of continuity, establish a trustworthy persistent boot strictly above previous boots used for the affected numbering. If boot state or identity is lost, stay offline until service restores trusted continuity. A reset cannot recover an unknown device identity or command counter.
- Persist the reset declaration independently of the affected storage before allocating any new position or transmitting the declaration. If power fails before the declaration is durable and nothing was allocated or sent, restart the initialization on the next higher boot. After persistence, reuse the exact original declaration across reboot. A later ordinary boot is not a replacement declaration.
- Start at zero. Continue acquiring, numbering and durably queuing while offline or awaiting confirmation. Hold only transmission of new-period records, their queue descriptors and dependent evidence, such as a loss report referring to that period. Omit an affected alarm inventory whose boundary is unsafe. The other queue and unrelated current state may continue. Do not send new records for the queue before the matching confirmation, even when a previous transport already saw the reset.
- After WELCOME send the §3.4 request for each held queue awaiting a decision. A matching refusal suspends automatic sends of that declaration until reconciliation or the service procedure below. Retain the latest reset per queue after confirmation. Persist confirmation before relying on it across reconnects. If a positive confirmation may have been lost and no refusal is latched, repeat the declaration. A fresh genuine reset before confirmation supersedes the older request only for its own queue. Preserve evidence of local losses. Do not relabel old records or losses into the new period. Late replies to replaced attempts cannot clear the new hold.
- If records from a superseded, unconfirmed period survive, keep them distinct and do not send them under a different period. Reconcile ambiguous history through service. Preserve original evidence and report actual losses only where the original period is unambiguous. If it cannot be represented, use LOSS_REPORT_INCOMPLETE under §8.3.

**FleetIQ operator lookup.** For the registered device within its tenant, FleetIQ must make the highest verified boot available to the operator across MQTT and FleetIQ TCP together. Include both EVENT and TELEMETRY queues, verified reset boundaries and other verified device boot history. Clearly indicate when history is incomplete. If there is no verified value, report it as unknown. A partial maximum alone cannot establish a safe upper bound. This lookup is a platform service. It adds no command, control field or packet to this protocol. The negative ACK does not supply the value.

**Planned erase and complete loss of local boot history.** Before a planned erase, record the highest known device boot from persistent device state and both queues against the device ID, outside the storage being erased. Preserve the evidence through service. If the local history is lost, keep the device on hold under the existing ID unless service establishes trustworthy upper bounds for both the local and FleetIQ histories. Blank storage proves neither bound. An arbitrary increment above the highest boot FleetIQ saw cannot account for unseen boots or delayed traffic. Where both bounds are established, the ordinary identity, command-counter and strictly higher boot requirements still apply.

If service cannot establish safe bounds, keep the device on hold until provisioned under a new device ID. Production requires a new certificate for that ID. Permanently retire the old ID and never reuse it. Keep prior history and any delayed old traffic separate from the replacement identity. Never transfer an old record, receipt or numbering period to the new ID. A refusal alone does not trigger reprovisioning.

**Operator recovery of a refused period**

1. Keep the affected queue held. Try §3.4 reconciliation first. If the held period cannot be recovered, an operator at the device may explicitly authorize its retirement. Show the affected queue and held records at risk. No automatic retirement, new declaration, forced transport switch or loop through candidate boot numbers is permitted.
2. Verify the device binding and obtain trustworthy local and FleetIQ history through service. Compare the persistent local boot high-water mark with FleetIQ's highest relevant boot, including known reset boundaries and attributed history on either transport. Respect device-wide boot ordering and the other queue. Use the operator lookup above. Use a genuine new persistent boot strictly above both verified limits. If either limit is unknown, the proposed boot is too low, identity is uncertain or no higher u32 is available, retain the hold and reconcile through service. Never wrap or guess. A normal next boot is sufficient only when verified safe.
3. One storage queue for the affected stream is sufficient. Offer the operator a USB export of the old records before erasure. Then durably save and verify the evidence outside the queue to be erased. Associate the operator decision, queue, original declaration and refusal, relevant boot numbers, available first and last sequences, exact count or unknown, surviving identity or loss evidence, and replacement declaration. An export is optional and cannot replace this evidence. If persistence or verification fails, keep the hold and do not erase.
4. Only after verification may the operator-authorized procedure erase the retired queue and reuse its storage. Preserve the evidence separately. Never send retired held records under either period, renumber them or treat them as accepted. Preserve previously committed outcomes. Set `LOSS_REPORT_INCOMPLETE` under §8.3 through the reporting boot if held work cannot be delivered or truthfully reported. A service action alone supplies no drop count.
5. For this queue only, start the verified new boot with OTHER (`0x00`) and first sequence zero using the saved replacement declaration. Offline acquisition may resume. After WELCOME send that declaration. Hold new-period transmissions until the matching CONFIRMED is durable locally. After a restart resume the same recorded decision and declaration without recounting retired work or erasing new-period records. A further refusal requires fresh reconciliation. Do not disturb the unaffected queue’s numbering.

**Example.** A request from boot 42 gets SUPERSEDED. Local boot 43 cannot establish a fresh period if FleetIQ already knows boot 60. With both limits verified and explicit service authorization, boot 61 can establish the replacement using OTHER. A delayed ACK for boot 42 cannot open it. See [the service cases](vectors/continuity.json).

**FleetIQ procedure**

| Valid authorized request | Durable action and response |
|---|---|
| New queue with no earlier history | Establish the requested period at sequence zero and confirm. No prior snapshot required |
| Same latest boot and byte-identical declaration | Return CONFIRMED, including after an earlier reply was lost. Never restart the period a second time |
| Same boundary already accepted through MQTT | Reuse that boundary and durably bind the first compatible TCP declaration. Confirm without clearing history. Validate any already stored TCP fields on repeats |
| Older than the latest boundary | Return SUPERSEDED. Never roll back |
| Same boot with changed TCP fields, or a proposed new boundary that would reclassify already attributed history | Return CONFLICT. Preserve all earlier outcomes |
| New higher boundary consistent with existing history | Close the preceding period for new allocation, establish the requested period and confirm |
| Temporary inability to validate history or commit the boundary | Withhold confirmation. No guessed reset |

Serialize the decision and boundary update for the affected device and queue, including concurrent observations through other transports. Check a matching existing boundary before testing for overlap with later records in that period. For a fresh boundary require a boot higher than the latest attributed creating boot in that queue. A higher current connection boot or observations of another queue cannot by themselves invalidate a delayed declaration. Distinguish a genuinely new queue from a registered receiver explicitly joining an existing period under §8.4. For a trusted late start, establish the verified period identity without fabricating its earlier history. Missing history caused by a service failure must be recovered. New numbering begins at zero. Choose the observable gap baseline under §8.4 and restart provisional observations only for the affected new period. Preserve pre-reset history and outstanding evidence. A hold or reset never constitutes a record receipt.

**Ordering after reset.** Qualify all sequence-only comparisons in §§4–10 by numbering period. Compare periods first, then sequence. The same number in different periods is legal. Sequence-only inferences require a known boundary. Resolve a record, event target or activation by its original boot. A CLEARED event in a later period can reference an earlier ACTIVE even if its sequence is numerically smaller. Retain the full activation pair. STATUS inventory and event queue `next` use the same observation boundary. Earlier periods precede it. Do not pair different occurrences by number alone. A reset never fabricates a CLEARED event or a drop count.

### 5.11 Switching transports and sharing gap evidence

A device can select either MQTT or FleetIQ TCP. Use one data transport at a time. Store each original encoding or the information to reproduce it exactly. Distinguish the requested switch from the durable per-queue boundary that fixes the first position for the new selection.

- **Working old route.** The device may defer fixing the boundary until both queues have drained, including stuck and in-flight work. While deferring, assign new records to the old transport and continue servicing urgent alarms there under normal scheduling. Keep the request visible. A requested switch can remain pending indefinitely if traffic prevents draining. Once clear, capture both next positions consistently with concurrent admissions.
- **CANRover default for route failure.** Count 15 continuous minutes (900 seconds) without an authorized connection on the old route from the loss of the last accepted connection. An accepting TCP WELCOME or an accepted MQTT broker connection ends the outage. A later loss starts a fresh interval. A shorter break leaves a deferred switch pending. The operator may fix the boundaries earlier. In `route_fails_while_pending`, `lose_route` means that the interval has expired. This threshold is independent of the reconnect delay cap in §3.3.
- **Unavailable old route.** Fix the boundaries when the operator requests the switch. If the route fails during deferral, fix them at that point under the pending request. This limits the old work that could be abandoned. Neither loss of the route nor an operator action to fix the boundaries grants permission to discard. Connection trouble alone never requests a switch.
- **After fixing.** Persist the selection, numbering periods and first new positions before assigning work to the new route. Keep acquiring behind the boundaries. Do not move them after a reconnect, restart or return of the old route. Resolve the old side of both queues over the original transport before activating the new one, except for explicit dispositions under §5.12. A lost reply still requires an original-protocol retry. A new alarm behind a fixed boundary waits with the new work. Never automatically convert, discard or resend old records on the other route.

FleetIQ uses the same registered device binding for authorized evidence on both routes. Map MQTT ring `e` to queue 0 and `t` to queue 1. Share confirmed reset boundaries, terminal coverage and loss evidence for reconciliation. Record the original transport and its identity and comparison evidence. For gap detection only, either transport's verified ACCEPTED or QUARANTINED terminal outcome covers its position within the same numbering period. Apply the sequence collision rule within that period. Never count the same position twice. An unrelated alert or unverifiable damaged copy supplies no new coverage. Do not infer receipt from a switch boundary. Do not synthesize a receipt, replace a prior outcome or reapply an observation based on matching position alone. An unexpected second encoding claiming the same identity requires conflict handling and investigation, never automatic cross-protocol success.

For example, MQTT covers telemetry 5000–9000 and TCP covers adjacent positions. There is no gap of 4,001 records. If 7300 lacks any terminal outcome and no specific loss explains it, only that position is a candidate under §8.4. Late arrival through its original route resolves it. Sequence 7300 in a different numbering period cannot fill this gap.

When an MQTT `queue.reset` is accepted, retain the original reset boot. On entering TCP declare the latest affected boundary until TCP confirms it. When returning to MQTT, FleetIQ already knows the confirmed TCP boundary and applies it to the MQTT history. Neither transport change creates a reset. Keep the same numbering origin even if the device has rebooted since the reset. A quarantined reset event alone cannot establish that boundary.

### 5.12 Operator-forced switching

An operator may explicitly abandon unresolved old deliveries when the old transport cannot finish. A device must never select this path solely on timeout, retry count or disappearance of a server. Make the affected queues and risk of local loss visible before the irreversible step.

Permit at most one unresolved forced switch per queue. Refuse a second one for that queue until a matching ACCEPTED for the first report settles its evidence. A timeout, reboot or QUARANTINED leaves the restriction in place. Escalate undeliverable evidence for service under §8.3. Service cannot invent an acceptance. The independent queue remains subject to its own evidence and the joint cutover rule. A normal switch request alone never grants abandonment authority.

1. Freeze the switch boundary. For each queue and numbering period inspect the older stored records. Exclude known terminal records and already accounted local dispositions. Count exactly the records still stored that the device deliberately gives up without known confirmation. Preserve the selected set or equivalent restart-safe release information. Never use the range width as the count. If none are abandoned, generate no drop report.
2. Before freeing anything, durably store the affected queue, numbering period, old and new transport, switch boundary, inclusive bounds, exact count, explicit-discard reason and a discard-started state. Retain this evidence independently of storage being released. Separate ranges by queue and period. Ensure racing confirmations cannot change the frozen decision. If the evidence cannot be saved, do not discard.
3. Release exactly the selected records. On restart finish the same operation from its durable state. Never recount the survivors. Preserve the disposition even if FleetIQ already has some of the data. Release of a stored copy is a local fact only.
4. Queue the report on the destination transport. For TCP use EVENT `0x0102 QUEUE_DROPPED`, reason 4, with the exact positive local count. Use the original period of the affected queue. A TCP report carries no separate period field, so its reporting boot must resolve to that period for the affected queue. Never merge across a reset or attribute prior evidence to a new period. If unrepresentable, preserve the evidence for service and indicate incomplete reporting under §8.3. On MQTT use `queue.dropped` with the actual discard count for a forced switch. Retain the mapping between the durable evidence and the queued report identity through power failure.
5. Clear evidence only for a matching ACCEPTED receipt for that report. A quarantined report may leave the send queue while evidence remains unresolved. Recovery never counts the same local discard twice. A report that disappears before delivery follows §8.3.

**Worked example.** The device abandons 5000, 5002 and 5004 after it loses knowledge of two confirmations. It already knows 5001 and 5003 are settled. It reports `first=5000, last=5004, count=3`. FleetIQ holds 5000–5003. Only 5004 lacks a terminal outcome. The report alone does not identify which three were discarded. A local count of three cannot establish three missing observations. In [the switch suite](vectors/switching.json), event 700 in boot 52 carries the following complete TLV.

```text
04 00 10 01 02 01 04 00 00 13 88 00 00 13 8C 00 00 00 03
```

**Distinct overwrite rule.** For a known storage overwrite with uncertain quantity use TCP reason 1 and count zero. Zero means at least one local loss with unknown exact count. Current CANRover MQTT firmware can instead report `recs = to − from + 1`. Treat those legacy values as upper bounds for affected reports. Preserve the original value and provenance. Do not infer exact membership from width or translate an upper bound into an exact TCP count. If the method cannot be established, retain uncertainty. The proposed MQTT count-quality field belongs to the separate MQTT contract.

## 6. METADATA and STATUS

### 6.1 One snapshot per packet

| Type | Meaning | Fixed part of body | Minimum body | Minimum packet | Example packet |
|---|---|---:|---:|---:|---:|
| `0x12` METADATA | Device, capabilities and current CAN configuration | 17 B | 25 B | 44 B | 124 B |
| `0x13` STATUS | Current state, queues and active alarms | 26 B | 26 B | 45 B | 119 B |

Both messages are optional after an accepted WELCOME. A supporting sender refreshes its current snapshot on connection and when it changes. Neither requires delivery of the other. Neither gates telemetry, enters a persistent queue, consumes a record sequence, earns a RECEIPT or resets a pending record's receipt deadline. Do not replay old snapshots on reconnect.

Use the §2 envelope with exactly one item. All integers are unsigned big-endian without padding. Each example starts at the application preamble, excluding TCP and TLS. For an item body of `S` bytes, `L = S + 7` and the packet occupies `S + 19` bytes. The item bound is 1,024 bytes, so the largest single snapshot packet is 1,043 bytes. No 24-byte persistent-record header is present.

| Packet offset | Width | Field |
|---:|---:|---|
| 0 | 4 | Zero preamble |
| 4 | 4 | L |
| 8 | 4 | `F1 02 12 01` or `F1 02 13 01` for marker, version, type and count |
| 12 | 2 | S, excluding this size field |
| 14 | S | Snapshot body |
| 14 + S | 1 | Repeated count `01` |
| 15 + S | 4 | CRC-16/ARC over L bytes starting at offset 8, zero-extended to u32 |

### 6.2 Ordering across restarts and reconnects

All following header offsets start at **body byte 0**, packet byte 14.

| Offset | Type | Field | Scope |
|---:|---|---|---|
| 0 | u32 | `boot` | Current persistent boot number, at least 1 |
| 4 | u32 | `connection` | Starts at 1 per boot and increases before each connection attempt. Gaps are valid |
| 8 | u32 | `revision` | Starts at 1 independently for each type on each connection. Increase for every new snapshot |

Use the authorized tenant and device from the session. No identifier in these bodies can override HELLO. Use only packets from the currently authorized socket. Bind its first valid snapshot to its `(boot, connection)` pair. Subsequent snapshots on that socket must match the pair. A newer socket must advance it. Do not wrap counters. Reconnect before revision exhaustion. Never reset a boot or connection counter under an existing identity to obtain a lower key.

- Compare `(boot, connection)` lexicographically across **both** types for this device. A higher boot wins even when uptime and connection drop. On reconnect, prior values are last known until refreshed. A superseded connection cannot replace either current snapshot.
- Within a pair compare revision **per type**. METADATA revision 1 is valid after STATUS revision 12. Ignore a smaller revision. The same key and bytes are a harmless duplicate. Discard changed bytes at the same key as a conflict. Revision gaps imply no loss of durable records.
- Validate the entire candidate before advancing any counter. Atomically replace just that type. Omitted optional data becomes unknown for that snapshot. Never infer a zero, clearance or successful delivery from absence.

From the end of each fixed header, read `tag:u8 | length:u16 | value[length]` to the exact item boundary. Length counts only value bytes and is positive. No TLV count is needed. Tags are scoped to this packet type. Element order is unrestricted. Singletons may occur at most once.

### 6.3 METADATA identity and capabilities

| Body offset | Type | Field |
|---:|---|---|
| 0–11 | 3 × u32 | Shared prefix |
| 12 | u32 | Capability mask |
| 16 | u8 | Number of exposed CAN buses, 0–2 |
| 17 onward | TLVs | Descriptors below |

| Tag | Field | Multiplicity |
|---|---|---|
| `0x01` | Manufacturer | Optional singleton |
| `0x02` | Model | Required singleton |
| `0x03` | Hardware revision | Optional singleton |
| `0x04` | Firmware version | Required singleton |
| `0x05` | Bootloader version | Optional singleton |
| `0x06` | Device profile label | Optional singleton |
| `0x10` | CAN descriptor | Exactly one per exposed bus |

Each text value is 1–64 bytes of well-formed UTF-8. Exclude NUL, C0 and C1 control characters and DEL. No terminator or padding. Version strings are descriptive. A profile label cannot change server authorization or decoder selection.

### 6.4 Device capability bits

The u32 capability mask is a set of independent bits. Require every applicable dependency from §§11–13. A single bit does not confer authorization. A sender sets unallocated bits to zero. A receiver ignores unknown bits. Support and current availability are separate. The mask never negotiates packet sizes, the protocol version or queue behavior.

| Bit | Mask | Supported function |
|---:|---|---|
| 0 | `0x00000001` | GNSS position |
| 1 | `0x00000002` | Raw I/O |
| 2 | `0x00000004` | Device alarm transitions |
| 3 | `0x00000008` | Diagnostic measurements |
| 4 | `0x00000010` | Acquisition configuration references |
| 5 | `0x00000020` | STATUS snapshots |
| 6 | `0x00000040` | Signed commands and results |
| 7 | `0x00000080` | Exact CAN configuration read |
| 8 | `0x00000100` | DIAG_GET |
| 9 | `0x00000200` | SNAPSHOT_GET |
| 10 | `0x00000400` | Native CAN configuration writes |
| 11 | `0x00000800` | SETTING_GET |
| 12 | `0x00001000` | SETTING_SET |
| 13 | `0x00002000` | FOTA_POLL |
| 14 | `0x00004000` | DEVICE_REBOOT |
| 15 | `0x00008000` | Portable CAN read |
| 16 | `0x00010000` | Portable CAN write |
| 17 | `0x00020000` | EVERY_FRAME writes |
| 18 | `0x00040000` | Independent format sampling writes |
| 19 | `0x00080000` | Complete CAN acquisition limits inventory |

### 6.5 CAN descriptor

Tag `0x10`, exactly 7 value bytes. Offsets in all TLV tables start at the first **value** byte.

| Offset | Type | Field |
|---:|---|---|
| 0 | u8 | Bus, 0 for CAN0 or 1 for CAN1, unique within METADATA |
| 1 | u8 | Current source slot, 1–255 or 0 if unassigned |
| 2 | u8 | Formats. Bit 0 Classical CAN, bit 1 full CAN FD. Values 1, 2 and 3 allowed |
| 3 | u32 | Current acquisition configuration reference. Zero means unavailable |

The count includes unassigned buses. A nonzero reference requires a nonzero slot and capability bit 4. A reference identifies a stable acquisition configuration within an authorized device, bus and slot. Reuse it across reboots only for the same configuration. If the device cannot supply a stable reference, use zero. A CRC alone does not establish uniqueness.

Use a capture-time reference from §10 for historical data. Never fill a missing historical reference from current METADATA. A reference identifies acquisition behavior independently of a decoding catalogue. Advertise FD only if the whole path preserves valid payloads through 64 bytes.

### 6.6 STATUS health and CAN state

| Body offset | Type | Field |
|---:|---|---|
| 0–11 | 3 × u32 | Shared prefix |
| 12 | u64 | Milliseconds since the current boot at observation |
| 20 | u8 | Device health |
| 21 | u8 | Clock source. 0 unsynchronized, 1 GNSS UTC, 2 NTP UTC |
| 22 | u32 | Clock age in seconds. `0xFFFFFFFF` if unknown, required for source 0 |
| 26 onward | TLVs | Bus states, queue boundaries and active alarms |

The device extends any wrapping uptime source before encoding it. Uptime is independent of UTC. STATUS does not create a CLOCK_ANCHOR. Reachability follows the connection state. A degraded device can still be connected.

| Value | Device health | CAN state |
|---:|---|---|
| 0 | Unknown | Unknown |
| 1 | Operational | Closed |
| 2 | Degraded | Active |
| 3 | Fault | Error passive |
| 4 | Maintenance | Bus off |
| 5 | Reserved | Open failed |

Tag `0x20` is exactly `bus:u8 | state:u8`. Bus is 0 or 1, at most once each. Validate independently of METADATA. Omission means unreported. A missing bus entry does not imply the bus closed.

### 6.7 Queue boundaries

Tag `0x21`, 10 or 18 value bytes. At most one entry per queue.

| Offset | Type | Field |
|---:|---|---|
| 0 | u8 | Queue, 0 events or 1 telemetry |
| 1 | u8 | Fill percentage 0–100 or `0xFF` unknown |
| 2 | u32 | Oldest still pending sequence, or `next` if empty |
| 6 | u32 | Next sequence to assign |
| 10 | u32 | First sequence in the open drop range, only with length 18 |
| 14 | u32 | Last sequence in the open drop range, only with length 18 |

Require `oldest ≤ next`. Equality means empty. Individual receipts allow holes, so the difference counts sequence positions, not necessarily pending records. Omit an unavailable queue, including when fresh bounds cannot be read or represented. Never wrap `next` to zero.

Apply these comparisons inside one numbering period. During a reset hold omit the affected queue descriptor. Do not infer an empty queue from an omission. A confirmed reset starts a new period at zero without wrapping the earlier counter. The observation baseline for a receiver joining that period later is defined separately in §8.4.

With length 18 require `first ≤ last < next`. The range is inclusive. It may precede or overlap the pending interval, and can exist even for an empty queue. Length 10 means no open range. Sequence zero is valid, including the range [0, 0]. A snapshot supplies a current warning only. Preserve QUEUE_DROPPED events and individual receipt outcomes.

### 6.8 Active alarm inventory

Tag `0x22` is optional and appears at most once. Its first byte is `complete`. Then come zero to 64 fixed 13-byte entries. Derive the number from `(length − 1) / 13` and reject any remainder. The largest value is 833 bytes. With both bus states and two 18-byte queue values the maximum core STATUS body is 914 bytes.

| TLV bytes | Meaning |
|---|---|
| Absent | No information on the active set |
| `22 00 01 00` | Partial inventory with no listed entries. Cannot conclude that the device is clear |
| `22 00 01 01` | Complete inventory with zero entries. No active device alarms at observation |

A partial inventory (`00`) establishes only the listed active instances. A complete inventory (`01`) identifies the entire current set. If more than 64 alarms are active, report a partial inventory. Never split one logical snapshot across packets or silently mark a truncated list complete.

| Entry offset | Type | Meaning |
|---:|---|---|
| 0 | u16 | Nonzero alarm code from the alarm dictionary |
| 2 | u8 | Severity. 0 info, 1 notice, 2 warning, 3 critical |
| 3 | u8 | 0 CAN0, 1 CAN1, `0xFF` no bus |
| 4 | u8 | Source slot, 0 device or 1–255 equipment |
| 5 | u32 | Boot of the activation event, 1 through reporting boot |
| 9 | u32 | Event queue sequence of that activation. Zero is valid |

Each activation pair is unique in the list. When event queue bounds are supplied, every listed activation sequence in the current event period must be below its `next`. The code names the condition and is independent of the common event code. Preserve unfamiliar nonzero codes. The standard assignments and their valid scopes appear in §§7.8–7.9.

The list describes current state. It creates no synthetic transition and releases no queued event. With a complete inventory and event queue `next`, transitions from earlier event periods and current-period transitions below `next` are history as of the snapshot. Preserve them on replay. A later transition at or above the boundary supersedes the corresponding observation, even if received first. Without the boundary, avoid inferring the order of historical transitions from their arrival time.

Take the event queue `next` boundary and active inventory in one coherent observation. If any active condition lacks an issued occurrence identity, use a partial inventory of valid known occurrences or omit the inventory. No placeholder sequence is valid. Discard a candidate with two activations claiming the same event position in one period under different boots. If allocation recovers while the condition persists and no identity can be recovered, issue a fresh ACTIVE. Preserve evidence of the original loss independently. An already numbered, locally lost ACTIVE may still be referenced when its exact identity and descriptor survived.

### 6.9 Optional live occupancy in STATUS

Use STATUS `0x13`, TLV `0x84 CAN_SAMPLER_USAGE`, exactly five value bytes. At most one per bus, independently of whether METADATA has arrived. The value describes the active sampler at the snapshot's observation time.

| Offset | Type | Field |
|---:|---|---|
| 0 | u8 | Bus 0 or 1 |
| 1 | u16 | Occupied timed sampling slots |
| 3 | u16 | Current timed slot capacity |

Require used ≤ capacity. Omit an unavailable gauge. `0/64` means idle, `0/0` means no timed pool. A full pool alone proves no loss. An earlier METADATA revision may describe different quotas, so do not cross-reject otherwise valid snapshots. Include the gauge when producing a snapshot if available. No update for every allocation or release is required.

### 6.10 Report current pressure in STATUS

The optional `BACKPRESSURE` descriptor belongs in STATUS packet `0x13`. Its tag is `0x85`. There are three value bytes and six bytes including the TLV header. The three fields are unsigned bytes.

```text
85 00 03 | scope:u8 | known_mask:u8 | active_mask:u8
```

| Scope | Mask | Name | Set while |
|---|---:|---|---|
| `00` CAN0 or `01` CAN1 | `01` | RX_DEFERRED | The device has receive work waiting for local capacity |
| Bus | `02` | SAMPLER_BLOCKED | Allocation for a needed timed identifier is blocked by lack of slots |
| Bus | `04` | SAMPLE_HANDOFF_BLOCKED | A due sample is waiting for the downstream collector or batch |
| `FF` device | `01` | EVENT_QUEUE_BLOCKED | An event is waiting for queue admission |
| Device | `02` | TELEMETRY_QUEUE_BLOCKED | Telemetry is waiting for queue admission |
| Device | `04` | UPLINK_STALLED | Pending output cannot progress because of a known link, write or receipt stall |
| Device | `08` | LOSS_REPORT_PENDING | The device still holds unresolved loss evidence for reporting or acceptance |
| Device | `10` | LOSS_REPORT_INCOMPLETE | The device detected loss of report detail or coverage. Keep set through this boot |

A normal wait for a receipt does not establish a stall. A momentary block can disappear before STATUS. Use the loss event independently if work was discarded. No thresholds, new alarms or additional periodic sends are implied.

Send at most one descriptor per scope. The known mask must be nonzero and contain only assigned bits, up to `07` on a bus or `1F` on the device. Active must be a subset of known. A known bit with active clear means observed inactive. Missing scopes and unobserved bits are unknown in the new snapshot. Never carry them forward as current facts. The incomplete flag indicates a reporting limitation. It carries no count. A subsequent boot cannot certify the completeness of an earlier boot.

Use §6.11 for atomic validation, freshness and conflict handling. A malformed recognized descriptor discards the candidate snapshot and preserves the previous valid one. An older reader can skip the optional TLV. No capability bit or receipt is required. With two sampler gauges and all three pressure descriptors, the existing 914-byte fully populated STATUS body grows to 948 bytes, or 967 bytes in a single packet.

```text
85 00 03 00 07 06
85 00 03 FF 1F 0E
```

Here CAN0 lacks sampler capacity for requested work and has a blocked handoff. The device has blocked telemetry admission, a stalled uplink and a pending loss report. The flags alone supply no lost quantity. A later `85 00 03 00 04 00` says only that the CAN0 handoff is clear.

### 6.11 Validation and compatibility

| Condition | Receiver action |
|---|---|
| Invalid preamble, outer lengths, CRC, repeated count, item count other than 1, direction or session | Apply the close rule in §3 without a receipt |
| Incomplete TCP bytes | Buffer within the existing limit and discard on disconnect |
| Intact envelope with invalid body, field, duplicate, reserved enum, zero tag, empty value, broken TLV or missing required descriptor | Discard the whole snapshot. Keep the prior valid state and continue parsing at the next framed packet |
| Unrecognized tag `0x01–0x7F` for this type | Discard this snapshot because its meaning may depend on the unknown field |
| Unrecognized tag `0x80–0xFF` | Validate its bounds and skip its value |
| Missing snapshot or unknown model | Continue accepting valid telemetry and events |

No snapshot action returns a RECEIPT. The distinction between a malformed snapshot body and corrupt framing is specific to these two nonpersistent messages. Existing durable record rules stay unchanged.

## 7. Events, alarms and clock recovery

### 7.1 Event dictionary

| Code | Event | Value bytes | Complete TLV | Record body | One-item packet |
|---|---|---:|---:|---:|---:|
| `0x0101` | CLOCK_ANCHOR | 10 | 13 | 37 | 56 |
| `0x0102` | QUEUE_DROPPED | 16 | 19 | 43 | 62 |
| `0x0103` | CAN_DATA_LOSS | 12 | 15 | 39 | 58 |
| `0x0104` | RECORD_ERROR | 12 | 15 | 39 | 58 |
| `0x0105` | ALARM_TRANSITION | 16 | 19 | 43 | 62 |
| `0x0106` | PREQUEUE_LOSS | 12 | 15 | 39 | 58 |

Sizes exclude optional extensions. Reserve `0x0100–0x01FF` for FleetIQ transport events. Send only allocated codes in that block. Other nonzero codes are profile-specific. Code 1 in the base examples is synthetic. For a profile event the code may be followed by zero or more opaque bytes within the element bound.

Use packet type `0x11`. Each item has its own persistent identity, event queue `0x00`, clock, time and priority. The complete header and element ordering follow §4. Each item contains exactly one event element and may include separate extensions. Multiple events require separate items. All integers below are unsigned, big-endian and packed without padding.

| Offset within event element | Width | Meaning |
|---:|---:|---|
| 0 | 1 | Tag `0x04` |
| 1 | 2 | Value length in bytes, including both code bytes |
| 3 | 2 | Event code, starting at **value offset 0** |
| 5 | Variable | Fields starting at **value offset 2** |

All subsequent offsets refer to the **value**. When the event is the first element, its code starts at record body offset 27. Item size excludes its own two bytes. Hex examples below include the complete element, starting at the tag.

### 7.2 CLOCK_ANCHOR · 0x0101

| Value offset | Type | Field |
|---:|---|---|
| 0 | u16 | `0x0101` |
| 2 | u64 | `uptime_ms` at the instant represented by the record header |

The header boot identifies the originating boot. Its base time is UTC in Unix milliseconds. Its clock must be `1` (GNSS) or `2` (NTP). Clock age retains its normal meaning, including the unknown sentinel. Measure uptime and UTC at the same instant, even when the event is queued later. Extend a wrapping device clock before encoding.

Emit one logical anchor for the first usable UTC pairing per boot. Apply it only to boot-relative times from the same authorized device and boot. It may arrive before or after those records. For a CAN sample, include its offset when computing sample uptime.

```text
sample_utc_ms = anchor_utc_ms + (sample_uptime_ms - anchor_uptime_ms)
```

Use a signed, widened intermediate and check the result before conversion to u64. Leave UTC unknown if there is no usable anchor, the result is out of range or different anchors conflict. Keep the original timestamps and bytes. Never resolve a conflict by arrival order.

```text
04 00 0A  01 01  00 00 00 00 00 00 4E 20
```

Boot 7, header UTC 1,700,000,000,000 ms, paired uptime 20,000 ms. A sample at 5,000 ms in boot 7 maps to 1,699,999,985,000 ms.

### 7.3 QUEUE_DROPPED · 0x0102

| Value offset | Type | Field |
|---:|---|---|
| 0 | u16 | `0x0102` |
| 2 | u8 | Affected queue, `0` events or `1` telemetry |
| 3 | u8 | Reason |
| 4 | u32 | First affected sequence, inclusive |
| 8 | u32 | Last affected sequence, inclusive |
| 12 | u32 | Exact number of locally dropped records, or `0` if unknown |

| Reason | Meaning |
|---:|---|
| 0 | Unknown or other |
| 1 | Storage capacity exhausted, records overwritten |
| 2 | Persistent write failed after sequence allocation |
| 3 | Stored records became unreadable |
| 4 | Explicit local discard |
| 5 | Multiple causes |

The header dates the report. The inclusive sequence range is for one queue and can span boots within one numbering period. It cannot wrap or cross a reset of sequence identity. Require `first ≤ last`. For the event queue require `last < reporting_event.sequence`. Compute `span = last - first + 1` in at least 64 bits. A positive count cannot exceed the span. Split reports if needed to represent a known count.

The interval encloses at least one local drop. A count equal to the span identifies a contiguous local drop. An unknown count still identifies the lost position in a one-position range. In a wider range, a smaller or unknown count leaves individual positions uncertain. Use separate ranges for exact membership when available. Preserve all received records, accept late arrivals and never infer a delivery receipt or a server loss total from a range. Repeated or overlapping reports cannot be summed blindly.

For a singleton interval `[k,k]`, the report itself proves local loss of position k. Writers should send count 1. Preserve an incoming raw count of zero and the certain singleton membership. An open range in STATUS alone provides no such proof.

```text
04 00 10  01 02  01 01  00 00 03 E8  00 00 05 DB  00 00 01 F4
```

Telemetry sequences 1000 through 1499, 500 verified local drops due to capacity. If only the bounding range is known, encode the last four bytes as `00 00 00 00`. CANRover currently computes the width of the range, which can include records already delivered.

### 7.4 CAN_DATA_LOSS · 0x0103

| Value offset | Type | Field |
|---:|---|---|
| 0 | u16 | `0x0103` |
| 2 | u8 | Bus, `0` CAN0 or `1` CAN1 |
| 3 | u8 | Category, `1` receive overrun in frames, `2` sample buffer overflow in samples |
| 4 | u32 | Exact units lost in this observation, or `0` if unknown |
| 8 | u32 | Observation duration in milliseconds, `0` for a point, `0xFFFFFFFF` if the start is unknown |

The header time is the observation end. For a known positive duration the interval is `(end − duration, end]` in the header clock domain. Reject a known duration greater than the base time. Keep each interval within one boot. Separate reports by bus and category. Report deltas for distinct observations. Do not add a cumulative driver counter to every event. Split large exact counts or intervals as needed.

Only emit when loss is known to have occurred. Deliberate sampling and filtering are outside this event. A hardware overflow indication may represent several lost frames. CANRover combines software drops and hardware indications. Encode zero when that information cannot establish the exact quantity. Leave the raw CAN sample's observed count unchanged.

```text
04 00 0C  01 03  01 02  00 00 00 03  00 00 03 E8
```

Three samples lost on CAN1 through sample buffer overflow during a 1,000 ms interval.

### 7.5 RECORD_ERROR · 0x0104

| Value offset | Type | Field |
|---:|---|---|
| 0 | u16 | `0x0104` |
| 2 | u8 | Affected queue, `0` events or `1` telemetry |
| 3 | u8 | Reason |
| 4 | u32 | Affected record's original boot, at least 1 |
| 8 | u32 | Affected record's sequence, including zero |

| Reason | Meaning |
|---:|---|
| 0 | Other permanent encoding failure |
| 1 | Corrupt stored content with readable identity |
| 2 | Unsupported stored format or version |
| 3 | Encoded record would exceed the 1,024-byte item limit |
| 4 | A field cannot be represented in v2 |

The header identifies and dates the report. The payload identifies a different record of the same device. When naming an event in an earlier period, use its original boot to establish precedence under §5.10. Within the same event period require `target_sequence < reporting_event.sequence`. Keep the original boot even when reporting after a restart. A retry timeout alone is insufficient to declare an encoding error.

If the stored identity is unreadable, never invent a target. Use `QUEUE_DROPPED` only when permanent unavailability and a reliable sequence range are known. Allow other valid records to proceed. A receipt for this report affects only its own event identity.

```text
04 00 0C  01 04  01 02  00 00 00 06  00 00 03 E7
```

The event at boot 7, sequence 53 reports unsupported local format for telemetry boot 6, sequence 999. Its receipt names event queue 0, boot 7, sequence 53.

### 7.6 Validation and receipts

1. Validate the packet and all identities under §5.2. Quarantine each bounded identifiable event with invalid structure, zero code, wrong known length, undefined closed enum or violated event constraint. Other items remain eligible. Only packet or identity failures close without any receipts.
2. Keep any structurally valid unknown nonzero event code and its bytes opaque. Use the normal durable receipt path. An unknown critical **element tag** still follows the separate quarantine rule. Never add trailing fields to these fixed values. Use separate optional elements or a newly assigned event code.
3. Commit each valid record independently. Reuse the base receipt, including event identity and the first 16 bytes of `SHA-256(F1 02 11 || original item body)`. The three prefix bytes are binary. Preserve all elements and their order. A retry retains identical record bytes and receives the same committed outcome. A report never releases any record it references.

### 7.7 ALARM_TRANSITION · 0x0105

Assign `0x0105` to `ALARM_TRANSITION` in the common FleetIQ event range. Use device-to-server packet type `0x11`, queue `0x00` and event element tag `0x04`. No new packet type or header field is needed. A packet can carry up to 16 event records, including a mix of transport events and alarms, subject to the existing byte limits.

All integers are unsigned big-endian without padding. Offsets start at the first **value** byte after `04 00 10`. The length is always 16. Value bytes 3–15 reproduce one 13-byte STATUS alarm entry in its original field order.

| Offset | Type | Field | Wire rule |
|---:|---|---|---|
| 0 | u16 | Event code | `0x0105` |
| 2 | u8 | State | `0x01` ACTIVE, `0x00` CLEARED |
| 3 | u16 | Alarm code | Nonzero, from the separate alarm dictionary |
| 5 | u8 | Severity | 0 info, 1 notice, 2 warning, 3 critical |
| 6 | u8 | Bus | 0 CAN0, 1 CAN1, `0xFF` no bus |
| 7 | u8 | Source slot | 0 device, 1–255 equipment |
| 8 | u32 | Activation boot | At least 1, no greater than the transition's boot |
| 12 | u32 | Activation sequence | Sequence of the original ACTIVE in the event queue. Zero is valid |

The record header provides transition priority, observation time, clock and age, reporting boot and reporting sequence. Priority controls delivery preference. Severity describes the condition. Never infer one from the other.

| Size excluding optional elements | Bytes |
|---|---:|
| Event value | 16 |
| Event element with tag and length | 19 |
| Record body with 24-byte header | 43 |
| Complete packet with one transition | 62 |
| Complete packet with two transitions | 107 |
| One receipt packet for two committed transitions | 73 |

Packet sizes include the preamble and CRC and exclude TLS and TCP/IP.

### 7.8 Common CAN conditions

Alarm codes and event codes are independent integers. Reserve alarm codes `0x1000–0x1FFF` for FleetIQ-wide assignments. Send only assigned codes in this range. Other nonzero codes remain scoped to the authorized device profile. Existing illustrative STATUS codes `0x2001–0x2040` remain available to profiles. A receiver can use the generic lifecycle for an unfamiliar nonzero code.

| Alarm code | Name | Default severity | Condition while active |
|---|---|---|---|
| `0x1001` | `CAN_BUS_OFF` | 3 critical | The controller entered bus-off or the driver failed to recover from it |
| `0x1002` | `CAN_ERROR_PASSIVE` | 2 warning | The controller is error-passive |
| `0x1003` | `CAN_NO_FRAMES` | 2 warning | No frames matching the configured acquisition list arrived during the device's observation interval |
| `0x1004` | `CAN_OPEN_FAILED` | 3 critical | The device could not open the controller with the selected settings or list |

Require bus 0 or 1 and source slot 0 for all four. They describe the device's controller or its observation of that bus. Two buses can raise the same code independently. Multiple conditions on one bus can coexist. Silence alone does not establish a physical disconnection. Detection intervals and recovery thresholds remain device decisions.

A condition has a lifetime. `CAN_DATA_LOSS` (`0x0103`) separately reports evidence of capture loss. Neither implies the other. The CANRover registry and controller mapping supply the four meanings and default severities.

### 7.9 Device-wide conditions

| Alarm code | Name | Default severity | Condition while active |
|---|---|---|---|
| `0x1101` | `STORAGE_FAULT` | 3 critical | The device detects a persistent fault reading or writing local storage |
| `0x1102` | `EXTERNAL_POWER_LOSS` | 2 warning | The device detects loss of its expected external supply |

Require bus `0xFF` and slot 0. These optional assignments cover devices able to observe and report such transitions. CANRover currently describes storage and power as status reasons. The device may lack power or writable storage at the moment of failure. Silence never proves either condition. A full but functional queue and confirmed dropped records have their own reporting mechanisms.

The standard dictionary covers device-reported conditions. Equipment alarms inferred by FleetIQ from CAN data stay separate. A device profile may define its own device-reported equipment codes using a nonzero slot.

### 7.10 Instance identity and pairing

The occurrence key is the authorized tenant, device, event queue, activation boot and activation sequence. The event queue number is implicit in this key. The alarm code names the condition and can recur many times.

1. For ACTIVE, copy the reporting header's boot and sequence into the activation reference. Allocate a new occurrence for each recurrence. Retrying an existing occurrence preserves its exact record bytes.
2. For CLEARED, allocate a new event sequence and repeat the original 13-byte descriptor, including its severity and source. The activation position must strictly precede the clearance. Within one numbering period require a lower activation sequence across ordinary reboots. Across a reset use the activation boot and period ordering in §5.10.
3. Use the actual observed transition time in each record. Do not copy the activation time to the clearance. Order the two sides by their references and event sequences even if UTC is unknown or corrected.
4. The table gives recommended severities. A profile may choose a different valid severity at activation. Keep it fixed for the occurrence. V2 uses only ACTIVE and CLEARED. No implicit severity-update state exists.

### 7.11 Optional alarm details

Allow one additional `0x82` TLV in an alarm record. Its value is 1–978 opaque bytes as defined by the device profile. The upper bound assumes no other extensions. All elements together with the header must fit in 1,024 bytes. For example, `82 00 03 AA BB 00` carries three bytes including a trailing zero. The event element remains exactly 16 value bytes.

Details can differ between activation and clearance and can be absent on either. They cannot change the instance reference, core fields or validation rules. Preserve them in the digest and on identical retries. Unknown optional extensions follow the ordinary element rules.

### 7.12 Retries, late records and conflicts

| Observation | Receiver action |
|---|---|
| ACTIVE received first | Store and track the occurrence, subject to any later authoritative STATUS |
| CLEARED received first | Store the clearance with its activation reference and receipt it after commit. A matching snapshot entry can be cleared even if the historical ACTIVE is missing |
| Matching ACTIVE arrives after CLEARED | Complete the history without reopening that instance |
| Another occurrence has the same code and source | A late clearance affects only its referenced occurrence |
| Same record identity and same bytes | Return the original outcome with no repeated transition |
| Same record identity and changed bytes | Preserve the original and quarantine the conflicting bytes under the approved receipt rules |
| Distinct valid records refer to one occurrence but disagree on code, severity, bus or slot | Preserve both reports and flag a pairing conflict. Never clear from the conflicting descriptor. Keep any earlier receipt valid |

Matching uses the full reference and descriptor. A cross-record mismatch has the same pairing result in either arrival order. A conflict with an unrelated record occupying the referenced identity cannot close an alarm. A second matching clearance creates no second change of state. Never treat a server receipt as an operator acknowledgement or a clearance.

### 7.13 STATUS reconciliation and restarts

Apply only fresh, structurally valid STATUS snapshots under the approved boot, connection and revision rules. A STATUS `0x22` entry carries exactly the descriptor bytes from an ACTIVE. An inventory is evidence of current state and never acknowledges a queued transition.

- A complete list plus the event queue's `next` covers all earlier event periods and current-period transitions with event sequence strictly below `next`. Use the listed set at that boundary, then apply known transitions at or above it. A transition at exactly `next` wins over the snapshot. Late older records still earn receipts and enter history.
- A partial list provides positive observations only. An absent list supplies no information. Neither establishes clearance by omission. A complete list without an event boundary describes that observation but cannot establish relative order against delayed records. Preserve uncertainty when the order is unknown.
- A disconnect, quiet bus or reboot creates no synthetic CLEARED record. A device that persisted an occurrence can clear it under a later boot using the old reference. A device that lost the reference must not invent one. It can resynchronize through a complete STATUS with the event boundary. A still-present condition without a recoverable identity uses a new ACTIVE.

### 7.14 Validation and custody

Apply packet and identity checks under §5.2. An invalid alarm length, state, scope, severity or self-reference quarantines the identifiable event only. A known standard alarm with invalid scope in STATUS follows the snapshot discard rule. Retain valid unrecognized nonzero alarm codes and their bytes. Code zero is invalid.

Commit and acknowledge each event independently. The receipt names the reporting boot and sequence and contains the first 16 bytes of `SHA-256(F1 02 11 || original item body)`. The prefix is binary. Exclude the item size, packet grouping and CRC. A clearance receipt never releases the activation. Missing related history or missing METADATA cannot delay a valid transition receipt.

### 7.15 PREQUEUE_LOSS · 0x0106

Use EVENT packet `0x11`, queue `0x00`, high priority, with the original 24-byte record header and exactly one `0x04` event. The following offsets start at the TLV value.

```text
04 00 0C | 01 06 | scope:u8 | reason:u8 | count:u32 | duration_ms:u32
```

| Offset | Width | Meaning |
|---:|---:|---|
| 0 | 2 | Event code `0x0106` |
| 2 | 1 | `00` CAN0, `01` CAN1 or `FF` device, constrained by reason |
| 3 | 1 | Reason from the table below |
| 4 | 4 | Number lost, in the unit for that reason |
| 8 | 4 | Observation duration in milliseconds |

| Reason | Scope | Unit | First irreversible loss |
|---:|---|---|---|
| 1 · NO_SAMPLER_SLOT | Bus | Matched frame | No slot for a required timed identifier, frame discarded |
| 2 · INCOMPLETE_FRAME | Bus | Frame | Required raw frame could not be preserved in full |
| 3 · SAMPLE_DISCARDED | Bus | Selected sample | Irretrievable sample before record formation, excluding buffer overflow |
| 4 · EVENT_NOT_QUEUED | Device | Unsequenced event record | Formed ordinary event permanently lost before consuming a sequence |
| 5 · TELEMETRY_NOT_QUEUED | Device | Unsequenced telemetry record | Formed telemetry permanently lost before consuming a sequence |

Use `0x0103/1` for RX overrun and `0x0103/2` for selected sample buffer overflow. Use `0x0102` after a sequence is consumed. Count each loss at the first irreversible point only. For example, losing a record carrying 20 samples contributes one lost record. Do not invent 20 additional sample events. Exclude failures to enqueue loss summaries themselves from reason 4 under §8.3.

### 7.16 Bound reports and preserve attribution

Aggregate distinct losses with the same code, reason or category, scope, boot, clock domain and known source configuration. End an interval at a change of source, configuration, boot or clock, or a discontinuity in time. Keep reporting bounded under continuous overload. Emit a summary when space permits, including during sustained loss. Never require an event for every dropped frame. A queued summary is immutable.

Use the §7.4 conventions for both `0x0103` and `0x0106`.

- Emit only on evidence of at least one irreversible loss. Count zero means exact quantity unknown. A positive count is an exact delta. Split larger known totals before overflow. CANRover combines ring drops and hardware indications. A flag that can represent multiple lost frames cannot justify an exact frame count.
- Use the header timestamp for observation end. Duration zero denotes a point. `0xFFFFFFFF` means unknown start. Other durations give `(end − duration, end]` and cannot exceed end. Split known windows that do not fit. Retain the observation boot and time on delayed delivery.
- Optionally include one `0x86 LOSS_SOURCE` when the entire report can be tied to a single verified historical configuration. Its five value bytes are `source_slot:u8 | config_ref:u32`, both nonzero. The event supplies the bus. Allow this only on `0x0103` category 2 and `0x0106` reasons 1–3. Omit it for prefilter overrun, mixed or unverifiable attribution and device-wide records. Never fill it from later METADATA. CAN_CONFIG_REF `0x81` stays telemetry-only.
- Validate scope, reason, duration, lengths, context pairing and multiplicity per record. A malformed known event or context quarantines that bounded identifiable record under §5.2. Include every original byte in its digest.

**Worked example.** Seven matched CAN0 frames were refused in a 1,000 ms observation window. All seven used slot 1 and configuration reference 17.

```text
04 00 0C 01 06 00 01 00 00 00 07 00 00 03 E8
86 00 05 01 00 00 00 11
```

The event adds 15 bytes to the record header. The optional source costs 8 more. The complete single-record packet is 58 bytes without the source or 66 bytes with it. Its receipt is 45 bytes. The examples exclude TLS and TCP/IP.

## 8. Backpressure and loss reconciliation

### 8.1 Decide what counts as loss

| Device observation | Wire representation | Quantity established |
|---|---|---|
| All timed slots occupied | STATUS `0x84` | Occupancy only |
| Matched frames deliberately filtered, coalesced or suppressed under the active rules | Normal acquisition semantics | No loss report |
| A due sample can still be collected, or a full batch successfully splits | Report a current block if one persists | No confirmed loss |
| Hardware signals an RX overflow | `CAN_DATA_LOSS` category 1 | At least one frame, exact count may be unknown |
| A matched frame needs a new timed slot and is permanently rejected | `PREQUEUE_LOSS` reason 1 | Matched frames rejected |
| A selected sample overflows the sample buffer | `CAN_DATA_LOSS` category 2 | Selected samples lost |
| A completed record is lost | Choose by sequence allocation under §8.2 | Records lost |

Keep the approved portable rules, including standard and extended identifiers, Classic CAN and CAN FD selection, and any shared timed state. A saturated `observed_count` of 65,535 gives a lower bound. It cannot establish how many frames were lost. Pressure never authorizes switching EVERY_FRAME to periodic acquisition, changing an interval or mask, truncating or padding a payload, or relabeling historical data.

Keep the diagnostic dictionary. `0xD104/0xD204` count RX overrun indications, `0xD107/0xD207` count sampler rejections, and `0xD403/0xD503` count locally dropped event and telemetry queue records. Compare counter deltas only within a continuous boot and `0xD000` epoch under the existing counter rules. Counters and reports can describe the same incident. Never sum them or infer missing frames from timing, bus utilization or sequence gaps.

### 8.2 Distinguish admission refusal from numbered loss

Protect event reporting capacity from telemetry saturation. The protocol does not specify a storage partition size, an overwrite policy or a retention budget. Both queues can still fill independently.

| Outcome | Device action |
|---|---|
| Refusal leaves data available to retry | Keep the data and indicate current blocking while applicable |
| Permanent loss before a sequence is consumed | Use `0x0106` reason 4 or 5 for the formed record. Assign no fictional target sequence |
| Number permanently consumed, including a failed write | Use `0x0102 QUEUE_DROPPED` for the affected queue and reliable range |
| Known record cannot be encoded | Use `0x0104 RECORD_ERROR` under §7.5. Only a separate, proven permanent discard warrants a drop range |

CANRover can return a provisional number after a full-ring refusal. For TCP, a private reservation canceled before consumption or exposure is different from an issued sequence. Preserve consumed numbers through restart, including failed writes. Do not reuse them within a numbering period. Stop issuing identities if continuity is uncertain.

Retain §7.3 reasons 0 other, 1 overwrite, 2 failed persistent write, 3 unreadable, 4 explicit discard and 5 multiple causes. A range is inclusive, within one queue and one numbering period, with `first ≤ last`. For the event queue require `last < reporting_event.sequence`. Use wide arithmetic for the span. Require `count ≤ last − first + 1`. Equality proves contiguous membership. An unknown count still identifies the lost position in a one-position range. In a wider range, a smaller or unknown count leaves individual positions uncertain. Prefer separate exact ranges when available.

An open CANRover range can span records already delivered. Never substitute its width for the actual number lost. STATUS `0x21` can warn about a currently open range, including on an empty queue. It grants no release or receipt.

### 8.3 Preserve loss evidence when reporting itself is blocked

1. Keep a bounded summary outside ordinary queue admission, durable where possible. Maintain a distinct accumulator for each compatible group. Coalesce only evidence that has yet to be frozen into an event. Set `LOSS_REPORT_PENDING` while unresolved evidence is retained. A failed attempt to admit a summary leaves it pending. Never emit a loss event for every failed attempt or evict another event solely to make room for a loss report.
2. Freeze the evidence covered by a report at queue admission. Subsequent losses belong to another summary. An unchanged retry uses the same event, identity and digest. Preserve enough association through reboot to recognize what its acceptance covers.
3. A matching accepted receipt settles only that report's evidence. A matching quarantined receipt releases the queued item under the base contract. Its evidence remains unresolved. Preserve it for recovery and avoid an automatic loop that republishes the same rejected content. Stale or mismatched receipts release nothing.
4. If event 303 reporting telemetry 100–102 is overwritten, remember both the lost event sequence and its original subject. When possible, report event 303 under `QUEUE_DROPPED` and recover the original evidence separately. A CANRover report can itself be dropped. Overlapping numbered ranges are reconciled by membership. If a previously sent count-only report has uncertain delivery, never publish its delta again under a fresh identity as an independent loss.
5. Where exact detail is unavailable use the supported unknown count, time or source form when truthful. If a report cannot be reconstructed or some evidence can no longer be delivered without ambiguity, set `LOSS_REPORT_INCOMPLETE` through the reporting boot. Do not fabricate a range, an exact delta or an acceptance. The two reporting flags may coexist. No protocol can recover an incident of which the device retained no trace.

For example, acceptance of report 303 covering telemetry 100–102 cannot settle a later loss of 103–105. The second range still needs report 304. If 303 is quarantined, telemetry 100–102 remains unresolved on the device even though 303 itself can leave the queue.

### 8.4 Reconcile gaps without assuming delivery order

Scope each comparison by authorized tenant, registered device, queue and numbering period per §§5.10–5.11. Include verified terminal outcomes from both transports. Retain each original boot for receipt identity. A reconnect or protocol change does not reset a queue. Distinguish the origin of numbering from the earliest observable position. Persist the chosen baseline and its provenance with that period.

| History available to this receiver | Earliest position checked for gaps |
|---|---|
| Known period observed from its confirmed start, including shared MQTT history | Zero. A delayed first STATUS cannot move it forward |
| Intact original queue without reset evidence | First valid reported `oldest` in the period |
| Explicitly commissioned partway through an existing period without its earlier history | First valid reported `oldest` for this queue and period, even after confirming the historical declaration |
| Unexpected loss, partial recovery of required history or uncertain continuity | Suspend inference for the affected scope and recover or reconcile. Never silently establish a later baseline |

An intentional late start requires an explicit commissioning decision recorded at FleetIQ for this device, queue and period. The lack of rows, a large first number, a new socket or a declaration alone cannot make that decision. Preserve any previous authoritative coverage. Record a skipped prefix as unknown, with no inferred receipt or loss. A late observation there can provide real evidence. The baseline does not grant custody, change sequence allocation or relax identity checks.

When a first bound is required, wait for a valid current STATUS carrying the applicable descriptor under §§6.7 and 6.11. Omitted, stale or invalid bounds cannot initialize it. An empty queue may supply `oldest = next`. Never slide the baseline on later snapshots or on a repeated reset confirmation. A genuinely new period observed from the start returns to zero.

**Example.** A separate test receiver is commissioned after MQTT has already advanced the queue. With first `oldest = 200001`, positions 0–200000 remain unknown. If 200001 arrives and two newer eligible snapshots report `oldest = 200003`, only 200002 becomes a provisional gap. The same snapshots after an unexpected loss of the receiver's database cannot establish a replacement baseline.

**Apply these checks only at or above the established baseline.**

1. For a missing position, require two distinct, successively eligible STATUS observations for that queue showing `oldest` strictly beyond it. Use accepted snapshot order under §6.11. Repeated, stale, invalid and queue-omitting snapshots cannot provide the second observation. If a newer eligible bound no longer passes the position, restart that check.
2. Check durable receipt history first. Accepted and quarantined records both arrived. Preserve the difference for ingestion. An exact local drop can explain a missing position. Keep overlapping, sparse or open ranges as possible explanations for the positions whose membership is uncertain. Avoid counting overlapping intervals twice.
3. After the second observation, flag remaining missing positions provisionally. Separate possible local loss from wholly unexplained gaps. Reconcile again on any late record or report. A gap cannot prove a frame count, a server failure, or loss of an unsequenced record. No gap generates a receipt or a device command.

| Evidence in the reconciliation scenario | Remaining unexplained telemetry positions |
|---|---|
| Initial `oldest = 100`, `next = 106`. Receive 101 accepted and 104 quarantined | No provisional gaps yet |
| `oldest = 106` once, then a duplicate and a snapshot without telemetry bounds | Still awaiting a second eligible observation |
| A newer eligible snapshot again has `oldest = 106` | 100, 102, 103, 105 |
| 102 arrives late | 100, 103, 105 |
| Report 303 establishes three local drops in 100–102 | 103, 105 |

FleetIQ retains 101 and 102 as received even though the device lost its local copies. In the separate sparse example, two drops somewhere in 100–105 identify no individual sequence.

## 9. Diagnostic I/O dictionary

### 9.1 Existing raw I/O envelope

Use `TELEMETRY` (`0x10`), queue `0x01` and the existing raw I/O element (`0x02`). Reserve the inclusive I/O range `0xD000–0xDFFF` for FleetIQ diagnostics. Only transmit assigned IDs in this range. All other I/O IDs retain their profile-defined meanings. CAN identifiers, event codes, alarm codes and I/O IDs occupy separate namespaces.

METADATA bit `0x00000008` advertises diagnostic measurements. Bit `0x00000002` independently advertises general raw I/O. A missing capability announcement never prevents a valid telemetry receipt.

```text
02 | value_length:u16 | (id:u16 | size:u16 | bytes[size]) × N
```

| Offset | Width | Interpretation |
|---:|---|---|
| 0 | 1 | Tag `0x02` |
| 1 | 2 | Value length, sum of all entry headers and values |
| 3 | 2 | First I/O ID |
| 5 | 2 | First value size, excluding the 4-byte entry header |
| 7 | Variable | First raw value, followed immediately by the next entry until the TLV ends |

- Exactly one I/O element in a record that carries diagnostics. Include at least one entry. No extra count, bus byte, unit code, alignment or terminator. Each ID appears at most once in that record. Any order is valid. Keep the original order and bytes for storage, digest and retry.
- All entries are optional. Send measured zero explicitly. Omit an unavailable reading. Use an explicit unknown enum only where assigned. A missing field says nothing about a previous value. No empty placeholder record is needed.
- The record base time is the observation time for the I/O sample. With CAN in the same record, this must coincide with the oldest CAN sample. For a different time, create another record. An independently timed GPS fix retains its own timestamp. A diagnostic-only record is valid.
- Diagnostic history is persistent. The existing per-record commit, receipt, quarantine and retry rules apply. A diagnostic record cannot replace STATUS, create or clear an alarm, acknowledge another record or prove data loss. No reporting frequency is prescribed.
- For one I/O-only record, the packet occupies `46 + sum(4 + size)` bytes including CRC. The 51 IDs together need 388 bytes of entries, a 415-byte record body and a **434-byte packet**. Keep the existing 1,024-byte item and 1,280-byte packet limits. Split on complete entries before assigning a record identity.

### 9.2 Device health and scalar encoding

All integers are big-endian. Signed integers use two's complement. The digits in `u8`, `i16`, `u32`, `i32` and `u64` are bits. Use exactly 1, 2, 4, 4 and 8 bytes respectively. No floating-point representation. Divide the raw integer by the dictionary's `divisor` for display. Keep the original integer exactly, including values above the precise range of a JavaScript Number.

| I/O ID | Field | Type | Kind | Meaning and encoding |
|---|---|---|---|---|
| `0xD000` | `COUNTER_EPOCH` | `u32` | context | Continuity marker shared by the device counters within this boot. Zero is valid. |
| `0xD001` | `UPTIME_MS` | `u64` | gauge | Monotonic time since this boot at observation. |
| `0xD002` | `RESET_CAUSE` | `u8` | enum | Primary cause of this boot. 0 other, 1 power on, 2 watchdog, 3 software, 4 low power wake, 5 reset pin. |
| `0xD003` | `SUPPLY_MV` | `u32` | gauge | External supply voltage at the device input. |
| `0xD004` | `BACKUP_BATTERY_MV` | `u32` | gauge | Voltage at the internal backup battery. |
| `0xD005` | `MCU_TEMPERATURE` | `i16` | gauge | MCU sensor temperature. One raw unit is 0.01 °C. |
| `0xD006` | `DEVICE_HEALTH` | `u8` | enum | Current health using the STATUS codes. 0 unknown, 1 operational, 2 degraded, 3 fault, 4 maintenance. |

The reported uptime may have coarser native precision than a millisecond. Multiplying a whole-second observation by 1,000 preserves its precision. Reset cause is a single primary value. The temperature sensor is the MCU sensor. Equipment temperature belongs to its own profile or CAN data.

### 9.3 CAN controllers

| CAN0 | CAN1 | Field | Type | Kind | Meaning and encoding |
|---|---|---|---|---|---|
| `0xD100` | `0xD200` | `STATE` | `u8` | enum | Controller state using the STATUS codes. Acquisition list presence is separate. 0 unknown, 1 closed, 2 active, 3 error passive, 4 bus off, 5 open failed. |
| `0xD101` | `0xD201` | `RX_FRAMES` | `u64` | counter | Frames delivered from the receive path to the device CAN monitor before sampling. |
| `0xD102` | `0xD202` | `SAMPLES` | `u64` | counter | Samples handed out by the sampler before transport. |
| `0xD103` | `0xD203` | `BUS_OFF_ENTRIES` | `u32` | counter | Transitions into bus-off. |
| `0xD104` | `0xD204` | `RX_OVERRUN_INDICATIONS` | `u32` | counter | Receive overflow indications, including individual ring drops. One indication may cover several lost frames. |
| `0xD105` | `0xD205` | `TEC` | `u8` | gauge | Current transmit error counter. This value can fall. |
| `0xD106` | `0xD206` | `REC` | `u8` | gauge | Current receive error counter. This value can fall. |
| `0xD107` | `0xD207` | `SAMPLER_REJECTIONS` | `u32` | counter | Frames rejected because the sampler had no available slot. Excludes intentional filtering. |
| `0xD108` | `0xD208` | `RECOVERY_ATTEMPTS` | `u32` | counter | Controller recovery requests accepted by the driver. |
| `0xD109` | `0xD209` | `LIST_ACTIVE` | `u8` | enum | Presence of an active CAN acquisition list. 0 absent, 1 present. |

Both buses may appear together without duplicate IDs. Use the paired column for the observed bus regardless of source slot. The controller can be active without an acquisition list. Absence of a list alone does not mean a controller fault.

The CAN sample's `observed_count` is specific to one identifier. RX_FRAMES and SAMPLES are bus-wide counters. `RX_FRAMES − SAMPLES` includes intentional selection and cannot establish loss. A hardware receive overflow flag can combine multiple missed frames. Use the existing `CAN_DATA_LOSS` event for an observed loss interval and report its unknown count as defined there.

### 9.4 Cellular link and TCP session measurements

| I/O ID | Field | Type | Kind | Meaning and encoding |
|---|---|---|---|---|
| `0xD300` | `CELL_REGISTRATION` | `u8` | enum | Cellular network registration. 0 unregistered, 1 home, 2 roaming. |
| `0xD301` | `CELL_ACCESS` | `u8` | enum | Current radio technology. Prefer the specific technology if known. 0 other, 1 GSM, 2 UMTS, 3 LTE FDD, 4 LTE TDD, 5 LTE M, 6 NB IoT, 7 NR, 8 LTE unspecified. |
| `0xD302` | `RSSI` | `i16` | gauge | Received signal strength in whole dBm. |
| `0xD303` | `RSRP` | `i16` | gauge | Reference signal received power in whole dBm. |
| `0xD304` | `RSRQ` | `i16` | gauge | Reference signal received quality. One raw unit is 0.1 dB. |
| `0xD305` | `SINR` | `i16` | gauge | Signal to interference and noise ratio. One raw unit is 0.1 dB. |
| `0xD306` | `MODEM_RECOVERY_STEPS` | `u32` | counter | Modem recovery actions initiated, counting each step once. |
| `0xD307` | `ACCEPTED_TCP_SESSIONS` | `u32` | counter | FleetIQ TCP sessions accepted by WELCOME 0x00. Count a connection once. |

Encode physical signal values after conversion by the modem driver. Do not copy modem-specific unknown values or signal quality indices. For example, −69 dBm is `FF BB`. RSRQ −8.5 dB is `FF AB`. A native value that means unavailable is omitted. A successful socket open or an MQTT connection confirmation does not increment the FleetIQ session counter.

### 9.5 Queues and storage

| Events | Telemetry | Field | Type | Kind | Meaning and encoding |
|---|---|---|---|---|---|
| `0xD400` | `0xD500` | `PENDING` | `u32` | gauge | Exact records still held awaiting a terminal receipt at observation time. Omit an estimate. |
| `0xD401` | `0xD501` | `FILL` | `u8` | gauge | Occupied fraction of the allocated queue capacity, rounded down to whole percent. Valid raw range 0–100. |
| `0xD402` | `0xD502` | `OLDEST_AGE_S` | `u32` | gauge | Age of the oldest pending record. Omit for an empty queue or unavailable age. Valid raw range 0–4294967294. |
| `0xD403` | `0xD503` | `DROPPED` | `u32` | counter | Exact count of locally dropped queue records. Never substitute a covering sequence range. |

| I/O ID | Field | Type | Kind | Meaning and encoding |
|---|---|---|---|---|
| `0xD600` | `QUEUE_STORAGE_CAPACITY` | `u64` | gauge | Usable storage allocated to durable queues, counting shared capacity once. |
| `0xD601` | `QUEUE_STORAGE_FREE` | `u64` | gauge | Unused bytes in that storage at observation time. |
| `0xD602` | `QUEUE_SEQUENCE_SPAN` | `u64` | gauge | Sum of next minus oldest for both queues. Includes holes. Omit unless both boundaries are available. |
| `0xD603` | `STUCK_RECORDS` | `u32` | gauge | Records currently marked stuck by the device across both queues. |
| `0xD604` | `QUARANTINED_RECORDS` | `u32` | counter | Records the device released after a matching quarantined receipt across both queues. Count once per record. |

Pending counts are gauges at the sampling instant. Report zero for a known empty queue and omit its oldest age. A drop range can contain records already received. The sequence span can exceed the exact pending count because individual receipts can arrive out of order. Neither a span nor storage utilization can release a record.

### 9.6 Clock diagnostics

| I/O ID | Field | Type | Kind | Meaning and encoding |
|---|---|---|---|---|
| `0xD700` | `NTP_AGE_S` | `u32` | gauge | Elapsed whole seconds since the latest valid NTP synchronization. Valid raw range 0–4294967294. |
| `0xD701` | `GNSS_AGE_S` | `u32` | gauge | Elapsed whole seconds since the latest valid GNSS synchronization. Valid raw range 0–4294967294. |
| `0xD702` | `GNSS_MINUS_NTP_MS` | `i32` | gauge | GNSS UTC minus NTP UTC evaluated at one instant. Positive means GNSS is ahead. |

The header still identifies the acquisition clock and its age. These readings describe the two candidate clocks separately. For a selected source sampled at the same instant, keep any known header and diagnostic age consistent. `0xFFFFFFFF` is reserved for unknown age in the header. Omit unavailable diagnostic ages. An unsynchronized device can still send boot-relative diagnostics. Never infer UTC or construct a CLOCK_ANCHOR from the difference alone.

### 9.7 Counter continuity

A gauge describes the instant of observation and can fall. A counter accumulates since its source began counting. Source counters need not have the same starting instant. `COUNTER_EPOCH` is a device-wide continuity marker within one boot, independent of persistent sequence, configuration reference and connection counters.

1. For comparable counters include `0xD000` in each record containing them. Keep it unchanged across TCP reconnects if all source counters remain continuous. Advance it before reporting after any diagnostic counter reset, unextended wrap or uncertainty about continuity. A sender may maintain continuous wider totals across a hardware reset. Never reuse an epoch in the same boot. If the device cannot track continuity, omit the marker and still report the readings.
2. A single shared epoch conservatively starts a fresh comparison baseline for every counter when one source resets. This costs 8 bytes per record. Sampling must not combine readings from both sides of that change. If a record is split, repeat the same epoch with each comparable subset.
3. De-duplicate records first. Compare the same authorized device, same original boot, same ID and equal **present** epochs. Use acquisition order, never reception order. Use comparable observation times, including paired uptime if present. Skip ambiguous order and ties. Distinct readings must both be usable. A decrease within an epoch invalidates that comparison. Never guess a wrap, absolute delta or a missing value.
4. Subtract earlier from later. For rates require a known positive elapsed time in a consistent time domain. An omitted or changed epoch, reboot, invalid field or missing measurement yields no delta for that pair.

| Earlier RX | Later RX | Epochs | Result |
|---:|---:|---|---|
| 90 | 113 | 0 → 0 | 23 frames |
| 113 | 175 | 0 → 1 | No delta, even though the number increased |
| 113 | 4 | 0 → 0 | Inconsistent continuity, no delta |

### 9.8 Validation and forward compatibility

The raw I/O envelope is fixed. The dictionary adds interpretation without changing the existing receipt contract.

| Case | Receiver action |
|---|---|
| Valid assigned ID | Preserve the bytes and interpret the typed value |
| Unknown or profile ID | Preserve the opaque entry, skip any unavailable interpretation |
| Entry fits its boundaries but a known value has the wrong type width, invalid enum or out-of-range value | Preserve the raw entry, flag that measurement unusable, and process the remaining valid fields. Normal receipt only after durable commit |
| Locally inconsistent readings, such as a known empty queue with a reported oldest age | Retain the evidence. Suppress the inconsistent derived value and flag the discrepancy |
| Duplicate ID, zero entry size, partial entry header, entry overrun or second I/O element | Quarantine just the identifiable record. A broken outer packet follows §5.2 instead |
| Existing record identity with changed content | Preserve the original and quarantine the conflict as in §5 |

A known ID's width and scale remain fixed. Assign a new ID when the meaning, unit or representation changes. Never repair, reorder or re-encode received bytes before checking identity and digest.

## 10. Capture-time CAN configuration references

### 10.1 Placement

Assign `CAN_CONFIG_REF` to optional element `0x81` in `TELEMETRY` (`0x10`, queue `0x01`). Allow at most one per **record**, only alongside at least one CAN group. It covers that record alone. Count it once in the record's element count, regardless of how many buses it covers. The packet's record count is unchanged.

Keep CAN group `0x03` and every sample byte unchanged. A reader unaware of `0x81` can skip its value, preserve the original bytes and produce the same receipt. No new handshake, packet type, event, diagnostic ID or receipt is needed. Snapshot tag assignments remain independent.

### 10.2 Exact bytes

All integers are unsigned big-endian without padding. Length counts only value bytes. Derive the number of entries from the length. There is no separate count.

```text
81 | length:u16 | (bus:u8 | source_slot:u8 | config_ref:u32) × N
```

| Offset within each entry | Width | Meaning |
|---:|---:|---|
| 0 | 1 | Bus 0 for CAN0 or 1 for CAN1, unique within this element |
| 1 | 1 | Source slot 1–255, equal to the slot in this record's CAN group for that bus |
| 2 | 4 | Capture-time configuration reference, 1–4,294,967,295 |

Each entry applies to **all** samples of its matching group. The repeated slot costs one byte and lets a receiver check the historical association within the record. Match by bus and slot, never by position, time, CAN ID or the current slot assignment. Writers should place the element after the groups and emit entries by ascending bus number. Accept any order and validate the cross-references after parsing the whole record. Preserve the order received.

| Covered groups | Value length | Total cost per record | Exact example |
|---|---:|---:|---|
| None | Omitted | 0 B | No element |
| CAN0, slot 1, ref 17 | 6 | 9 B | `81 00 06 00 01 00 00 00 11` |
| CAN1, slot 2, ref 23 | 6 | 9 B | `81 00 06 01 02 00 00 00 17` |
| Both | 12 | 15 B | `81 00 0C 00 01 00 00 00 11 01 02 00 00 00 17` |

### 10.3 Partial coverage and current state

A supporting device includes each captured group's stable reference when available. Skip an unavailable entry. If neither is available, omit the element. A record with CAN0 and CAN1 can legitimately carry just the CAN1 entry. No reference carries forward from a previous record, even within one packet.

Keep METADATA capability bit `0x00000010` and the seven-byte CAN descriptor `bus | slot | formats | current_ref`. The fixed descriptor uses zero for unavailable. The variable telemetry element expresses unavailability by omission. A sender supporting METADATA refreshes it on connection and when the current snapshot changes, per §6.1. Historical records never update current state.

| Received observation | FleetIQ interpretation |
|---|---|
| No entry for the group | Reference unavailable. Never fill it from METADATA, a neighboring record, diagnostic `LIST_ACTIVE` or an arrival timestamp |
| Valid number, matching settings unknown | Keep the exact key as unresolved. Do not infer settings from the number |
| Valid number, matching settings known | Associate that acquisition configuration with this group |
| METADATA absent, capability absent, or current slot or reference different | Use the record exactly as received. No dependency on snapshot delivery |

In all four cases, process valid raw CAN normally. An unresolved reference cannot establish a sampling period, expected freshness or reason for a gap. It never selects a decoding catalogue or overrides frame flags.

### 10.4 Stable identity

Use the full key `(authorized tenant, device, bus, source_slot, config_ref)`. The device identity comes from the authenticated session. Identical numbers in different scopes are independent. Treat the u32 as opaque. Neither ordering nor distance has meaning. `0xFFFFFFFF` is valid.

Within one scope, a number always denotes the same effective configuration across reboots, offline edits, rollbacks and retransmissions. A return from A to B to A may reuse A's original number only if the device can establish that A is identical. A fresh unused number is also safe. Never rebind a number to different settings, including after a reset or counter exhaustion.

The association must be safe across power loss before a record with that number can survive a restart. If a device cannot guarantee this, keep sending raw CAN with that entry omitted and use zero in the current descriptor. Allocation, provisioning and transferring the settings themselves are outside this extension.

### 10.5 What changes the reference

A different effective acquisition rule on a bus requires a different reference in that scope. This includes changes to accepted IDs, ranges, masks, match priority, standard or extended IDs, Classical or FD selection, filtering, inherited or overridden sample periods, change comparison masks and keep-alives when they affect capture. The rule applies even when the new setting has yet to produce a different frame.

A display rename, upload schedule change, reconnect, reboot, unrelated bus edit or server decoding catalogue update alone leaves the reference unchanged. Changes to a default that no entry uses have no effect on the effective configuration. The protocol sets no sampling rates.

If the supported frame formats change the effective set selected by EITHER, change the reference and split at activation even when configuration bytes are identical. A list checksum alone cannot establish reference identity. Never infer earlier capabilities from a newer current snapshot.

### 10.6 Configuration changes during capture

Bind each observation to the bus, slot and settings effective when it was acquired. The boundary is activation on that bus, independent of reception of a command, flash completion, packet assembly or transmission. At a switch, finish or partition pending samples so each record covers at most one configuration interval per bus. Split on a change of slot, reference value or reference availability in either direction. A rapid A → B → A switch still creates separate intervals even if A reuses its original number. Preserve already selected samples and their original attribution.

Start a fresh observation count and change-comparison history for the affected bus when the effective source or rules change. The first new count covers observations since activation, including the sampled frame. It can exceed one. Never manufacture a change flag by comparing against the prior configuration. An ordinary record-size split leaves sampling state intact. An unaffected bus can continue its existing interval. Configuration references are independent of diagnostic counter epochs.

Give each resulting record its own sequence. Choose its earliest CAN timestamp as base and recompute offsets without changing capture times. Never relabel a queued item. Records on either side of the change may share one application packet.

At activation process work already due under the previous rule. Keep all selected samples with their original attribution. Discard only unselected state whose first or next check was still in the future. This intentional reset creates neither a final forced sample nor a loss. A selected sample that becomes irrecoverable still needs the applicable loss report. EVERY_FRAME observations are selected on receipt.

### 10.7 Packing and retries

Include the actual extension cost before assigning final record bytes. Keep the 1,024-byte body limit and 1,280-byte packet limit. Split records as needed and repeat each known reference in every resulting record carrying that group. Do not strip a known reference to make space. Repack complete records across packets if needed.

| Example | Body calculation | Result |
|---|---|---|
| Two Classical groups, one eight-byte sample each | 24 + 2 × (6 + 12 + 8) + 15 | 91 B body, 110 B packet |
| Thirteen full FD samples on one bus, no reference available | 24 + 6 + 13 × 76 | 1,018 B body |
| Same samples with a known reference | 1,018 + 9 | 1,027 B exceeds the bound |
| Split after twelve samples | 951 B + 115 B, two size prefixes and 17 B framing | 1,087 B in one packet |

The FD example assumes a device capable of preserving full FD data. Application sizes exclude TCP/IP and TLS.

Cover the exact element bytes in the original record digest, including order. Apply the existing packet CRC and one durable receipt per record. Regrouping unchanged records leaves their digests intact. Adding, dropping, changing or reordering entries on a retry changes the original content. Preserve the original and quarantine a structurally valid conflicting record with the digest of the conflicting bytes. A reader upgrading to understand `0x81` must still honor previously committed outcomes.

### 10.8 Validation for readers implementing this extension

| Condition | Action |
|---|---|
| Invalid element count, value length other than 6 or 12, repeated `0x81`, duplicate bus, bus outside 0–1, zero slot or zero reference | Quarantine the identifiable record after §5.2 packet validation |
| `0x81` in EVENT, no matching CAN group in the same record, or slot disagrees with that group | Quarantine the identifiable record. A snapshot cannot repair the link |
| Reference valid but unknown, stale relative to METADATA or absent | Accept otherwise valid data through the normal durable receipt path |
| Unknown optional extension in a legacy reader | Keep the bytes and skip interpretation per the base protocol |

The critical distinction is where a mismatch occurs. A record linking its own CAN0 slot 1 to an entry for CAN0 slot 2 is inconsistent. A valid slot 1 record arriving after a current slot 2 announcement is expected.

In the `fd_rebase` example in [the boundary suite](vectors/boundaries.json), with reception times spanning 0 through 12 ms, the second base advances by 12 ms. Its first sample has offset zero. Both records retain the reference. See `fd_rebase` in the [boundary cases](vectors/boundaries.json).

## 11. COMMAND and RESULT

### 11.1 One independent request on the live connection

| Type | Sender | Items | Meaning |
|---|---|---:|---|
| `0x30` COMMAND | FleetIQ → device | 1 | One signed operation |
| `0x31` RESULT | Device → FleetIQ | 1 | One terminal response |

Use the same authorized TCP session after an accepted WELCOME. Use production mutual TLS per the base protocol. Each packet uses the usual envelope and CRC-16/ARC. Each body contains 1–1,024 bytes. All fixed-width fields are unsigned big-endian unless a specific embedded data format defines its own representation.

```text
00 00 00 00 | L:u32 | F1 02 | type:u8 | 01 | size:u16 | body[size] | 01 | crc:u32
```

For body length S, `L = S + 7` and the application packet has `S + 19` bytes. No persistent record header, queue ID, receipt digest or additional payload length is present. Packet sizes exclude TCP/IP and TLS.

Allow one pending command per device, independently of the existing outstanding telemetry/event packet. Both directions may exchange complete packets while either side waits. Serialize complete packets on each outgoing stream. Preserve the existing stream parser across partial and coalesced reads. A transport receipt, heartbeat, snapshot or event cannot complete a command. A RESULT cannot release queued data, reset a receipt timer or acknowledge an alarm.

### 11.2 Explicit support on this connection

Keep the existing four-byte METADATA capability field. Require a valid current METADATA on the same authorized connection before issuing commands. Use the most recent valid snapshot on that connection. A previous socket's capabilities never authorize transmission on a new socket.

| Bit | Meaning |
|---|---|
| `0x00000010` | Existing acquisition references |
| `0x00000040` | Signed COMMAND and RESULT transport |
| `0x00000080` | Exact CAN configuration read |

Send `CAN_CONFIG_GET` only when `(capabilities & 0xD0) == 0xD0` and the requested key is known. A device can advertise support even if the historical list being requested is no longer available. A sender missing any required bit remains eligible for all existing telemetry flows. A change to capabilities controls future sends. A previously issued request can finish on the same socket. Capability bits do not grant permissions.

### 11.3 Signed COMMAND body

Each body contains exactly one tagged [COSE_Sign1 object](https://www.rfc-editor.org/rfc/rfc9052.html#section-4.2) with an embedded payload. Use a dedicated command signing key. Use [ESP256, COSE algorithm −9](https://www.rfc-editor.org/rfc/rfc9864.html#section-2.1) for this TCP profile. This uses ECDSA with P-256 and SHA-256. The algorithm identifier and signed payload here are TCP-specific and require explicit firmware support. No unsigned fallback.

| COSE field | Required encoding |
|---|---|
| Tag and array | `D2 84` for tag 18 and four fields |
| Protected header | Byte string with map `{1: -9, 4: h'01'}` for key 1. The key ID is a one-byte string, `01` primary or `02` backup |
| Unprotected header | Empty map `A0` |
| Payload | Byte string containing the eight-key CBOR map below |
| Signature | `58 40` followed by the [64-byte signature](https://www.rfc-editor.org/rfc/rfc9053.html#section-2.1), 32 bytes each for R and S |

Use [deterministic CBOR](https://www.rfc-editor.org/rfc/rfc8949.html#section-4.2.1) with definite lengths, unique keys in ascending encoded order and shortest integer representations. The table gives value limits. CBOR determines the widths of its encoded integers. Bound all decoding by the 1,024-byte item limit. Reject detached payloads, extra fields, trailing bytes and unsupported profiles.

| Key | Field | CBOR type and constraints |
|---:|---|---|
| 1 | `device_id` | Text, same ASCII identifier as HELLO |
| 2 | `boot` | Unsigned u32, current METADATA boot |
| 3 | `connection` | Unsigned u32, current METADATA connection |
| 4 | `command_id` | Unsigned u64, nonzero, also the per-device command counter |
| 5 | `issued_ms` | Unsigned u64 Unix milliseconds |
| 6 | `expires_ms` | Unsigned u64 Unix milliseconds |
| 7 | `operation` | Unsigned u16, zero reserved |
| 8 | `arguments` | Byte string with the exact operation-specific bytes |

Build the [COSE signature input](https://www.rfc-editor.org/rfc/rfc9052.html#section-4.4) using the exact protected header and payload byte strings, the context `Signature1` and external authenticated data `F1 02 30`. The three external bytes identify this protocol, version and direction-specific packet type. They are already present in the frame. Do not sign a reserialized command, an ASCII hex dump or the CRC. Verify with a locally authorized command key for the device. Never accept a key supplied by the packet.

### 11.4 Counter, session and validity

Allocate an increasing command ID independently for each authorized device. Persist the next safe value at FleetIQ, across reconnects and restarts. The counter spans command key rotation and operation types. A counter belongs exclusively to this TCP protocol. Gaps are valid. Never wrap or reuse it. A new counter may be initialized to zero before first use. An unknown prior counter after state loss cannot be treated as zero.

Apply these checks in order.

1. Validate framing, direction, session, capability, size, COSE structure, key and signature. Match signed target, boot and connection to the device's live session. Discard invalid or untrusted requests without dispatch or a RESULT. Framing errors have the separate close rule in §11.5.
2. Require a usable signed command ID and operation before replying. An authenticated, addressable but malformed command can receive `MALFORMED`. No dispatch occurs.
3. Require `0 < expires_ms − issued_ms ≤ 86,400,000` using checked arithmetic. When UTC is trustworthy, require `issued_ms ≤ now < expires_ms`. Reject violations with `TIME_INVALID`. The 24-hour limit is a ceiling on signed validity. The sender's reply timeout is separate.
4. Without trusted UTC, allow only the read-only `CAN_CONFIG_GET` on the exact signed live boot and connection with a usable persistent counter. The duration is still checked. Absolute expiry cannot be enforced in this case, so a delayed unused read on that same connection could still run. All other operations require trustworthy time. If the device cannot establish its counter, return `UNAVAILABLE` without execution, even for reads.
5. Reject an ID at or below the stored value with `REPLAY`. Check the operation, permitted arguments and readiness. Rejections before dispatch leave the stored value alone. Persist the higher ID before dispatch. If the write cannot be confirmed, withhold execution and return `UNAVAILABLE`. Once reserved, the ID stays consumed even when execution fails or the reply is lost.

Command IDs serve as correlation IDs and persistent per-device counters. Key rotation and a new connection do not restart them. An otherwise validated request with an explicit u16 operation zero and usable correlation receives MALFORMED echoing zero. A missing usable ID, zero ID or absent usable operation has no usable correlation. Discard it silently. An otherwise eligible unassigned nonzero opcode receives UNSUPPORTED.

### 11.5 RESULT and failure handling

RESULT is a binary reply carried on the authenticated session. It has no separate COSE wrapper. Match the authorized device, live socket, pending ID and operation. Match any operation-specific key before associating returned data. No progress message or separate command acknowledgement is defined.

| Body offset | Type | Field |
|---:|---|---|
| 0 | u64 | Exact `command_id` |
| 8 | u16 | Echoed `operation` |
| 10 | u8 | Terminal status |
| 11 | Remaining bytes | Operation-specific success data. Empty for every failure |

| Hex | Status | Meaning |
|---|---|---|
| `00` | `OK` | Complete success, validate the operation-specific body |
| `01` | `MALFORMED` | Invalid signed command with usable correlation |
| `02` | `UNSUPPORTED` | Unassigned or unsupported operation |
| `04` | `INVALID_ARGUMENT` | Wrong argument length, unknown bus, zero slot or zero reference |
| `05` | `TIME_INVALID` | Signed interval invalid, premature or expired |
| `06` | `UNAVAILABLE` | Required device state or counter unavailable |
| `07` | `REPLAY` | ID already consumed or superseded. No execution under this delivery |
| `08` | `BUSY` | Cannot start the requested work now |
| `0A` | `INTERNAL_ERROR` | Device failed to complete the operation |
| `0B` | `NOT_FOUND` | Exact configuration unknown or no longer retained |
| `0C` | `TOO_LARGE` | Complete data cannot fit the result |
| `0D` | `CONFLICT` | Live binding, reference or scalar precondition changed |

Codes `03` and `09` remain unassigned on the wire. Unknown nonzero statuses with empty data mean terminal failure and retain their original code. Never treat one as success.

| Condition | Receiver action |
|---|---|
| Bad CRC, broken outer framing, oversized item, wrong item count, direction or session phase, or RESULT shorter than 11 bytes | Base close rule, no acknowledgement and no execution. A partial TCP read waits for completion |
| Intact COMMAND with untrusted signature, wrong target, wrong signed session or missing usable correlation | Discard silently. Keep the connection available for normal traffic |
| Valid but unsupported operation or invalid arguments | Return the corresponding terminal error |
| No matching pending request, previous socket, duplicate RESULT, wrong ID or wrong operation | Ignore for completion. Never consume a different request |
| Matched RESULT with inconsistent content, wrong configuration key, malformed known encoding or trailing data on an error | End this attempt as an invalid response. Preserve the evidence, leave the configuration unresolved and continue normal traffic |

### 11.6 Loss and retries

No COMMAND or RESULT is queued for offline delivery. Neither consumes a persistent telemetry/event sequence or earns a RECEIPT. Start a bounded local response timer when the complete COMMAND has been handed to the connection. Its duration is independent of the existing receipt and heartbeat timers. It cannot extend the signed validity of a command at dispatch.

On a response timeout retire that attempt with outcome **unknown**. A timeout alone does not close an otherwise healthy connection. Disconnect also retires the attempt. A later RESULT cannot reopen it. A lost RESULT never proves that the operation failed or did not run.

If the read is still needed, recheck current eligibility and issue a new signed request with a higher ID, applicable session fields and fresh timestamps. Keep the requested configuration key identical. After reconnect, wait for a fresh METADATA. Never replay signed bytes from the old session. A late reply to 501 cannot satisfy 502. A repeated earlier ID never repeats the original lookup once that ID was consumed.

### 11.7 Operations and feature gates

Each operation uses a separate signed COMMAND. An addressable request can receive one terminal RESULT under §§11.1–11.6. The opcode is the numeric value of signed CBOR key 7. Arguments are the contents of the byte string at key 8. Success data starts at RESULT body offset 11. Empty arguments are the empty CBOR byte string `40`. Empty success data ends at the 11-byte header. All payload numbers below are unsigned big-endian without padding. A named embedded format retains its own byte order.

| Code | Operation | Required METADATA bits | Arguments in order | Success data in order |
|---|---|---|---|---|
| `0x0001` | `CAN_CONFIG_GET` | `0x000000D0` | `bus:u8 slot:u8 ref:u32` | `bus:u8 slot:u8 ref:u32 format:u16 data:bytes[1..1005]` |
| `0x0002` | `DIAG_GET` | `0x00000148` | Empty | `boot:u32 sequence:u32` |
| `0x0003` | `SNAPSHOT_GET` | By type below | `type:u8` | `type:u8 revision:u32` |
| `0x0100` | `CAN_CONFIG_STAGE` | By format below | `bus:u8 slot:u8 expected_ref:u32 format:u16 total:u16 first:bytes[min(total,512)]` | `stored:u16` |
| `0x0101` | `CAN_CONFIG_APPLY` | By format below | `stage_id:u64 tail:bytes[max(0,total-512)]` | `bus:u8 slot:u8 effective_ref:u32` |
| `0x0200` | `SETTING_GET` | `0x00000840` | `key:u16` | `key:u16 current:u32 minimum:u32 maximum:u32 writable:u8` |
| `0x0201` | `SETTING_SET` | `0x00001840` | `key:u16 expected:u32 desired:u32` | `key:u16 effective:u32` |
| `0x0300` | `FOTA_POLL` | `0x00002040` | Empty | Empty |
| `0x0301` | `DEVICE_REBOOT` | `0x00004040` | Empty | `boot:u32` |

The mask includes existing dependencies. Require every bit in the indicated mask on this socket. `SNAPSHOT_GET` for STATUS also requires `0x20`, giving `0x260`. The capability mask never authorizes an operation by itself. Commands require device and service authorization. No supported operation accepts arbitrary console text, transmits CAN frames, changes CAN mode or bit rate, controls the vehicle or reads secrets.

For STAGE and APPLY, choose the mask that matches the format and the full intended configuration. For SNAPSHOT_GET select the requested snapshot. These are conjunctive requirements within each row and alternatives across rows.

| Selection | Required mask |
|---|---:|
| METADATA snapshot | `0x00000240` |
| STATUS snapshot | `0x00000260` |
| Native write | `0x000004D0` |
| Portable write | `0x000180D0` |
| Portable write including EVERY_FRAME | `0x000380D0` |
| Portable write with independent format sampling | `0x000580D0` |
| Portable write with both features | `0x000780D0` |

Check feature eligibility for the whole intended object before sending STAGE. The device validates the available prefix, retains its format and rechecks the full object and live binding at APPLY. Check writable profile limits under §13 whenever present. No native write bit is needed for portable writes.

Use existing PING and PONG for reachability. All unassigned nonzero operations return `UNSUPPORTED` when otherwise valid and addressed to a command-capable device. Zero remains reserved. The command, event and I/O namespaces are independent. Exact lengths are mandatory. No unassigned suffixes, optional strings or extra key-value pairs.

**Shared constraints.** Require trusted UTC for every operation except `CAN_CONFIG_GET`. Require the signed current boot and connection and a usable persistent command counter for all operations. Each request uses a fresh increasing ID, including an APPLY referring to an earlier STAGE. Persist the accepted ID before any effect. Keep one command outstanding, independently of the telemetry/event packet. Preserve all prior frame, signature, capability, duplicate, session, timeout and receipt rules.

### 11.8 Exact acquisition configuration lookup

| Argument offset | Type | Meaning |
|---:|---|---|
| 0 | u8 | Bus 0 or 1 |
| 1 | u8 | Source slot 1–255 |
| 2 | u32 | Exact nonzero reference from an eligible source in §11.9 |

Arguments contain exactly six bytes. For CAN0, slot 1, reference 17 they are `00 01 00 00 00 11`. Use the target device and tenant of the authorized session. The source slot may have changed since capture. The operation has no wildcard or implicit current value.

Return only a coherent copy of the exact requested configuration. A device may retain only the current list. It can return `NOT_FOUND` for a historical reference. If a change occurs during the lookup, finish from an immutable matching copy or return a failure. Never substitute another version. Successful lookup of an older reference does not change current METADATA, the stored raw observation or the decoding catalogue.

### 11.9 Single-packet result and configuration encoding

| Success body offset | Type | Meaning |
|---:|---|---|
| 0–10 | 11 bytes | RESULT header with status `00` |
| 11 | u8 | Echoed bus |
| 12 | u8 | Echoed slot |
| 13 | u32 | Echoed reference |
| 17 | u16 | Nonzero configuration format ID |
| 19 | 1–1,005 bytes | Entire configuration in the identified format |

The item size supplies the data length. Send one complete configuration for one bus. A device unable to fit the complete data returns `TOO_LARGE` without partial data. No chunk numbers, reassembly or truncation. An unknown nonzero format is a successful opaque transfer. Retain the key, format and bytes. Leave the settings uninterpreted until the format is supported.

Use an exact key learned from METADATA, a telemetry `0x81` entry, a verified loss report `0x86` with its event bus, or a matched successful APPLY result. Only the same authorized tenant and device can supply that key. No historical key permits a write. No lookup can delay a receipt. A native label change may be invisible in portable readback.

### 11.10 DIAG_GET · 0x0002

Use empty arguments. Take a fresh observation and queue one diagnostic-only TELEMETRY record under the standard I/O dictionary. Include all currently available assigned readings with their usual widths, units and counter epochs. All 51 fit in one 415-byte record. Future dictionary revisions must preserve this single-record contract or provide a separately gated operation. Omit unavailable measurements. If no reading is available, return `UNAVAILABLE` without an empty record.

Only after the record is durable, return its original `boot:u32` and `sequence:u32`. Queue `0x01` is implicit. This is a promise that the device queued the record. FleetIQ may receive the record before the RESULT, after it or on a later connection. Match on the authorized device, queue, boot and sequence. Only its normal matching RECEIPT releases it. A fresh request after a lost reply can create a second observation.

### 11.11 SNAPSHOT_GET · 0x0003

Request exactly one byte, `12` for METADATA or `13` for STATUS. Emit one fresh snapshot on this connection, advancing its type-specific revision even when values are unchanged. Serialize that snapshot before the successful RESULT. Echo its type and u32 revision. Example `12 00 00 00 02` refers to METADATA revision 2 on the same boot and connection.

Accept a snapshot through the usual independent validation path. RESULT cannot restore an older revision or make an invalid snapshot valid. If only the snapshot arrives, the snapshot remains valid and the command outcome stays unknown. If only the RESULT is usable, no snapshot values can be inferred. There is no persistent snapshot queue or receipt.

### 11.12 One-bus CAN configuration replacement

Write only an exposed, already assigned bus and slot with a known nonzero live reference. Wildcards, deletion, initial assignment, slot reassignment and multi-bus transactions are outside this operation. Use the exact encoding and size limits of §12 and the applicable constraints of §13.

**Why two commands are needed.** The 1,024-byte item limit includes the signed envelope. At maximum field widths, the §11.3 COSE object and encoded command fields take 165 bytes before the operation's argument bytes. A single write of 10 header bytes and a 1,000-byte configuration would require a 1,175-byte item. A 1,000-byte read still fits in the existing 1,019-byte RESULT item.

#### CAN_CONFIG_STAGE · 0x0100

| Argument offset | Width | Meaning |
|---:|---|---|
| 0 | 1 | Bus 0 or 1 |
| 1 | 1 | Assigned source slot 1–255 |
| 2 | 4 | Expected nonzero current reference |
| 6 | 2 | Format ID `0x0001` native or `0x0002` portable |
| 8 | 2 | Total configuration length N, before division |
| 10 | min(N, 512) | Exact initial bytes of the configuration |

Require the encoded header, bus, version, declared size and known layout to agree. Check all constraints available from the prefix. For format 1, `N = 40 + entry_count × entry_size` with entry size 12 or 16 and N at most 1,000. The inner header and entries remain little-endian. A zero-byte request is invalid. The 512-byte cut may fall inside an entry. Treat the two parts as one byte stream and parse every entry before applying the list.

A successful STAGE stores an immutable prefix in one temporary slot on the live session. It returns the number of stored bytes as u16. Its signed command ID becomes the stage ID. No current settings, configuration references, observations or bus state change. A successful new STAGE replaces any earlier unapplied one. A rejected STAGE cannot overwrite it. Discard a stage on disconnect, reboot, a successful replacement, consumption or the signed STAGE expiry, whichever applies first. An expired or missing stage cannot be resumed.

#### CAN_CONFIG_APPLY · 0x0101

| Argument offset | Width | Meaning |
|---:|---|---|
| 0 | 8 | Command ID of the successful STAGE on this device and socket |
| 8 | max(0, N − 512) | All remaining bytes in their original order |

Send APPLY only after a matching successful STAGE result with the correct byte count. The new signed APPLY binds the stage ID and remaining data. Both commands must be valid at acceptance of APPLY. An APPLY whose own validity interval has failed returns `TIME_INVALID`. A valid APPLY naming an expired stage returns `NOT_FOUND`. No tail bytes are sent when N ≤ 512. Validate the entire object and the current source again before making any change. Never apply the first part alone.

An accepted APPLY consumes the stage once. Pre-dispatch rejections may leave it until its ordinary expiry. To recover from a failed or uncertain attempt, FleetIQ must use the reconciliation rules in §11.13 and start a fresh STAGE for any further write. There is no persistent transfer queue or generic packet fragmentation.

| Body size using maximum-width command fields | STAGE | APPLY |
|---|---:|---:|
| Command fields and COSE | 165 B | 165 B |
| Operation header | 10 B | 8 B |
| Portion of a 1,000-byte configuration | 512 B | 488 B |
| Total item | **687 B** | **661 B** |
| Total packet with framing | 706 B | 680 B |

#### Worked exchange for CAN0

In the `periodic` fixtures, CAN0 slot 1 starts at reference 18. CAN1 stays at 23. The replacement contains 80 periodic entries. New reference 19 is an illustrative device choice. References are opaque.

| Flow | Contents in hexadecimal | Actual packet |
|---|---|---:|
| STAGE ID 700 | `00 01 00 00 00 12 00 01 03 E8` followed by 512 bytes | 670 B |
| STAGE success | `02 00` | 32 B |
| APPLY ID 701 | `00 00 00 00 00 00 02 BC` followed by 488 bytes | 644 B |
| APPLY success | `00 01 00 00 00 13` | 36 B |

The four packets total 1,382 application bytes with the fixture's field widths. METADATA refresh and any subsequent verification read are additional. Tests include 508-byte and 520-byte configurations immediately on either side of the split for the periodic layout.

### 11.13 Write preconditions, failures and uncertain delivery

**Compare before replacing.** STAGE checks the expected bus, slot and live reference. APPLY must repeat this check at the actual change boundary, serialized with local edits and other writers. A scalar write compares its expected current value at that boundary. The guard checks equality of current state. It cannot prove there were no intervening edits that returned to the same value.

Add `0x0D CONFLICT` for a changed live binding, reference or scalar value. Return no error data, including on conflict. No write occurs on a failed precondition. Refresh the actual state before deciding whether the requested change is still appropriate.

**Meaning of success.** An APPLY success returns the six-byte effective key `bus | slot | effective_ref` only after the whole configuration and its binding are durable, the intended configuration is active and any required bus reopen has succeeded. Preserve the existing key for an identical configuration. A change to effective acquisition rules requires a different stable reference per §10. A label-only change does not change the acquisition identity. The device assigns the reference. FleetIQ must never infer it by incrementing the old number or trusting the list CRC alone.

At activation, split the affected bus's in-progress observations at the boundary under §10.6. Refresh current METADATA when it changes. A failure before activation leaves the old list intact. A failure after a possible effect, including a failed reopen, must never produce success. Report the actual state, avoid claiming a rollback, and use the existing `CAN_OPEN_FAILED` transition when observed. A lost reply, power interruption or internal failure after dispatch can leave the actual outcome uncertain.

| Situation | Outcome |
|---|---|
| Unsupported operation, setting, write access for a read-only key or encoding | `02 UNSUPPORTED` |
| Malformed operation arguments, invalid structural lengths, invalid list or out-of-range value | `04 INVALID_ARGUMENT` |
| Required clock, state, counter or observations unavailable | `06 UNAVAILABLE` |
| Another device operation prevents safe dispatch | `08 BUSY` |
| Accepted work failed, including flash or controller failure | `0A INTERNAL_ERROR` |
| Missing, displaced, consumed or expired stage | `0B NOT_FOUND` |
| Declared complete configuration exceeds the supported size | `0C TOO_LARGE` |
| Stale expected state | `0D CONFLICT` |

Apply §11.5. No operation-specific fields follow the failure status. Every failure has an 11-byte RESULT body. A transport-level invalid frame still follows the close rule in §3.

**After an unknown outcome** never blindly retry a write, poll or reboot. For CAN, get fresh METADATA, then read the exact active key with `CAN_CONFIG_GET` and compare the required settings. For a scalar, run `SETTING_GET`. If the desired state is present, record the observation without inferring which command caused it. If the state is unknown, leave it unresolved. If a new write is warranted, re-evaluate the precondition and use fresh command IDs. An original timed-out attempt never becomes a confirmed success merely from matching state.

### 11.14 Scalar settings

Limit the first generic settings dictionary to two optional positive whole-second values. No reporting frequency, default or data budget is imposed.

| Key | Name | Meaning |
|---|---|---|
| `0x0001` | `TELEMETRY_BATCH_WINDOW_S` | Time window for assembling telemetry. Independent of CAN acquisition periods |
| `0x0002` | `STATUS_REFRESH_INTERVAL_S` | Periodic STATUS refresh. Independent of PING, PONG and receipt deadlines |

A device can expose either setting as read-only. `SETTING_GET` takes a two-byte key. It returns the same key, current value, inclusive minimum, inclusive maximum and `writable` (0 or 1). Require `1 ≤ minimum ≤ current ≤ maximum`. A writable key requires write support. The device reports the contiguous range it can accept. Unknown keys are unsupported.

`SETTING_SET` takes a two-byte key, four-byte expected value and four-byte desired value. Recheck writability, bounds and expected value. Never silently clamp. Return the key and its effective value only after persistent storage and activation. An unchanged value with a matching expectation is a harmless success. Each command covers one key. No credentials, identity, network endpoints or connection-disrupting trial settings are exposed.

For example, `00 01 00 00 00 0A 00 00 00 0F` requests a change from 10 seconds to 15. Success data is `00 01 00 00 00 0F`. The fixture's 5–59 second range is illustrative. In this example, the device requires a window strictly shorter than its 60-second stopped-position interval. The reported bounds and writable flag govern each device.

### 11.15 FOTA_POLL · 0x0300

Empty arguments and empty success data. A successful RESULT means one normal firmware update poll was scheduled under device policy. An update may subsequently download, install and restart the device. It is an action with potential side effects. Success proves neither a version change nor update completion.

Allow no supplied URL, image, key, policy override or forced reattempt of a previously failed version. A missing configured source returns `UNAVAILABLE`. A running update or already pending request returns `BUSY`. Devices unable to honor these constraints must leave this capability clear. CANRover's updater can progress from a check to a trial restart. Its forced console path is unsuitable for this ordinary poll.

### 11.16 DEVICE_REBOOT · 0x0301

Empty arguments. Return the accepting boot as u32, equal to the current signed boot, after accepting an orderly restart. Preserve persistent telemetry, events, references and the command counter. Reject with `BUSY` if a critical write, update or other protected operation prevents safe restart. No factory reset, queue deletion, arbitrary delay or boot-mode change is implied.

Submit the complete RESULT to the live connection before intentionally closing and restarting. If it cannot be submitted, cancel the requested reboot when still possible. A successful local write cannot guarantee delivery. A later authorized METADATA or STATUS with a higher boot confirms a new boot was observed. It does not prove which cause triggered it. A higher connection number on the same boot is insufficient. Never repeat the reboot automatically after a timeout.

## 12. CAN acquisition formats and sampling

### 12.1 Native CANRover CANID v1 · 0x0001

This optional representation describes a single bus. Only the nested native object uses little-endian fields. Check its embedded bus against the enclosing key. Total length must be exactly `40 + count × entry_size` and at most 1,000 bytes. Use 12 bytes for an all-periodic list. When any rule uses change detection use 16 bytes for every entry. This TCP profile accepts only those two sizes.

| Header offset | Type | Field |
|---:|---|---|
| 0 | u8 | Version 1 |
| 1 | u8 | Bus 0 or 1 |
| 2 | u8 | Entry size 12 or 16 |
| 3 | u8 | Count 0–80 for size 12 or 0–60 for size 16 |
| 4 | u8 | Unmatched policy 0 LISTED drops, 1 ALL accepts |
| 5 | u8 | Origin 0 template, 1 modified template, 2 device |
| 6 | u16 | Default period in 100 ms units. Zero collects at each polling pass if supported |
| 8 | u32 | Template version |
| 12 | u32 | Template hash as published |
| 16 | 24 bytes | Printable ASCII name, NUL-terminated and zero-padded |

| Entry offset | Type | Field |
|---:|---|---|
| 0 | u8 | 0 exact, 1 inclusive range, 2 mask |
| 1 | u8 | Bit 0 extended identifier, bit 1 reject. Bits 2–3 select 0 either, 1 Classical, 2 FD. Other values and bits invalid |
| 2 | u16 | Period override, 100 ms per unit. Zero inherits |
| 4 | u32 | A, numeric ID or first operand |
| 8 | u32 | B, zero for exact, upper bound for range or mask bits |
| 12 | u8 | Size 16 only. Mode 0 periodic, 1 change |
| 13 | u8 | Size 16 only. Compared bytes 0–7 selected by bit. Bytes beyond 7 always participate |
| 14 | u16 | Size 16 only. Keep-alive seconds |

For periodic entries the extra fields are zero when present. Change mode requires a nonzero comparison mask and a keep-alive of zero for 60 s or 10–3,600 s. Check the same operand width, ordered matching, inclusive range and masked predicate as below. Preserve order and the full native header. Native sampling shares timed state between formats. A zero default period can merge several frames. It does not imply EVERY_FRAME.

The native template hash is CRC-32/IEEE over the encoded template entries in order. It excludes the list header. The hash of the published template and the capture configuration reference have separate meanings. Reject an invalid list as a whole. A failed operation cannot silently skip an entry.

### 12.2 Interoperability and capabilities

Assign format ID `0x0002` to the first portable layout. Keep CANRover CANID v1 as `0x0001`. The outer format ID identifies the complete layout. The portable body contains effective acquisition instructions for one source. It excludes template provenance, flash addresses, decoder catalogues, bus electrical settings and configuration IDs. A different encoding of the same acquisition behavior leaves the existing reference valid.

Use the same six-byte `CAN_CONFIG_GET` arguments and the existing result format discriminator. On a device advertising portable read, prefer `0x0002` whenever it represents the requested settings exactly. Otherwise return the true supported native representation with its own format ID. Preserve an unknown format opaquely. If the requested configuration is absent return `NOT_FOUND`. Never substitute the live configuration for a historical one.

| METADATA bit | Meaning | Required combined mask |
|---|---|---|
| `0x00008000` | Can return portable configurations | `0x000080D0` |
| `0x00010000` | Can stage and apply a portable configuration | `0x000180D0` |
| `0x00020000` | Can accept EVERY_FRAME writes | `0x000380D0` |
| `0x00040000` | Can accept independent sampling state per format | `0x000580D0` |

Require all applicable bits, including both optional features when both are used. Existing `0x00000400` remains specific to native CANRover writes. A portable-only manufacturer need not implement native writes. Explicit FD rules require a bus able to preserve all valid payload lengths up to 64 bytes. EITHER uses the supported formats on that bus. Never use an EITHER rule as permission to truncate data.

### 12.3 Six-byte header

All fields in the portable configuration are unsigned, big-endian and packed. Offsets begin at the first configuration byte. The enclosing operation carries the length, format and configuration reference.

| Offset | Type | Field |
|---:|---|---|
| 0 | u8 | Bus, 0 or 1 |
| 1 | u8 | Source slot, 1–255 |
| 2 | u16 | Default sampling period in 100 ms units, 1–65,535 |
| 4 | u8 | Options below |
| 5 | u8 | Ordered rule count, 1–124, subject to the actual byte limit |
| 6 | variable | Exactly that many rules, no padding or trailing data |

- Option `0x01` selects periodic sampling at the default period for unmatched frames. Clear means drop unmatched frames.
- Option `0x02` selects independent timed sampling for Classical CAN and CAN FD. Clear means shared state, as in CANRover.
- All other bits must be zero.

The embedded bus and slot must equal the enclosing key. For historical reads check the echoed historical key. For writes recheck the active source and reference at activation. An empty object cannot delete a configuration.

### 12.4 Ordered rules

| Rule offset | Type | Field |
|---:|---|---|
| 0 | u8 | Selector |
| 1 | u8 | Action |
| 2 | u16 | Period override in 100 ms units. Zero inherits the default for timed samples |
| 4 | u32 | A, numeric ID or first operand |
| 8 | u32, conditional | B, present only for RANGE and MASK |
| 8 or 12 | conditional | Change-detection suffix defined in §12.7 |

| Selector mask | Values |
|---|---|
| `0x03` | `00` EXACT, `01` RANGE, `02` MASK, `03` invalid |
| `0x04` | Clear for 11-bit, set for 29-bit |
| `0x18` | `00` EITHER, `08` Classical CAN only, `10` CAN FD only, `18` invalid |
| `0xE0` | Reserved, must be zero |

Compare width and frame format before testing the numeric predicate. EXACT means `ID == A`. RANGE means `A ≤ ID ≤ B`. MASK means `(ID & B) == A`. For MASK require `(A & B) == A`. For RANGE require `A ≤ B`. Both operands must fit the declared width. For MASK, A = B = 0 explicitly matches all IDs of the selected width and format.

The first complete match decides. An explicit DROP ends the search. Ordered exceptions and overlapping ranges are valid. A different frame format can fall through to a later rule. Never sort rules. These are receive filters only.

### 12.5 Identity and frame-format example

For matching, use the key `(bus, ID width, numeric ID, frame format)`. Each incoming frame has one winning action. Two EXACT rules for the same width and ID are legal when their formats are disjoint. A duplicate exact match or an EITHER exact rule overlapping a format-specific exact rule is invalid. The protocol also allows the same number in separate 11-bit and 29-bit rules, consistent with CANRover's matcher.

For example, the following 22-byte configuration gives standard ID `0x100` a 1-second Classical period and a 2-second FD period on CAN0, slot 1.

```text
00 01 00 32 00 02
08 01 00 0A 00 00 01 00
10 01 00 14 00 00 01 00
```

Changing only header byte 4 from `00` to `02` selects independent timing. In raw telemetry the existing sample flags `0x01` (extended ID) and `0x02` (FD) identify the actual observation. These are distinct from the selector bits above. A short FD frame is still FD. Never infer format from length.

### 12.6 Acquisition actions

| Code | Action | Extra bytes | Meaning |
|---|---|---:|---|
| `00` | DROP | 0 | Ignore matching frames |
| `01` | PERIODIC | 0 | Select the latest accepted frame at each due check |
| `02` | CHANGE8 | 3 | Timed comparison with a compact byte selector |
| `03` | CHANGE64 | 10 | Timed comparison with an explicit 64-byte selector |
| `04` | EVERY_FRAME | 0 | Select each received matching frame independently |

Require zero period for DROP and EVERY_FRAME. EVERY_FRAME bypasses timed state, yields `observed_count = 1` and leaves the change flag clear. This selects individual raw frames without promising that hardware and queues can never overflow. Report observed losses with the existing protocol. It does not configure TCP transmission frequency.

For timed actions, schedule the first check one period after the first accepted frame. Use the latest frame available at the check and its original reception timestamp, actual length, flags and entire payload. New frames at the check are considered if acquired before collection. Count accepted observations since the last selected sample, saturating at 65,535. An ordinary batch split, retransmission or receipt never resets this sampling state. A late check produces at most one sample, with no catch-up burst. Advance by one period from the scheduled check, or from the current check time if the next deadline falls at or before the current check time.

### 12.7 Change detection

Append `keepalive_s:u16` followed by a nonzero unsigned mask, u8 for CHANGE8 and u64 for CHANGE64. Keep-alive is explicit, 1–65,535 seconds. Bit i selects payload byte i, starting at zero. In CHANGE8, every present byte from 8 onward participates automatically. In CHANGE64, the mask selects all participating bytes. CHANGE64 requires a selector permitting FD. Compare only bytes present. Length changes always count.

At each due check, emit the initial value, a changed value or an unchanged value whose keep-alive is due. Compare the latest accepted frame with the last sample handed out. A change that reverses between checks may disappear. A keep-alive requires an observation since the previous sample. Never invent frames during silence. Measure from the previous scheduled emission time and round up to a due check. A detected difference takes priority over keep-alive. Only a difference sets raw sample flag `0x04`. Masked-out bytes still travel unchanged with the selected frame.

An input frame resets the timed slot's idle count. At a silent due check with no sample handed out, increment the count and retire the state on the third such increment. A successful handoff of a pending keep-alive skips that increment. When downstream space blocks a due handoff, leave the sample due. Never expire it solely because output is blocked. Retain suppressed observations in the count while the slot is active. The next accepted input after retirement starts a fresh interval and baseline.

**Example.** Use a 5 s period and a 20 s keep-alive. A arrives at 0 s and is emitted at 5 s. Another A at 6 s is suppressed at 10 s. Checks at 15 and 20 s advance the idle count to 2. At 25 s emit the pending A with its capture timestamp of 6 s. The idle count remains 2. A different B arriving at 26 s is a change at the check at 30 s. It is not a new baseline.

### 12.8 Shared or independent sampling

CANRover stores one timed slot per bus, numeric ID and width. Its latest matching frame replaces the previous pending value and supplies the next period and change settings. The current deadline stays fixed. Both formats contribute to the pending count. A format change alone does not set the change flag. Independent mode adds frame format to this state key. A change between shared and independent sampling can change behavior and therefore requires a distinct acquisition reference when effective.

Using the 22-byte example, receive Classical data `10` at 0 ms and FD data `20` at 400 ms. Assume no other input.

| Timed state | Due time | Captured at | Sample | Observed count |
|---|---:|---:|---|---:|
| Shared | 1,000 ms | 400 ms | FD `20` | 2 |
| Independent | 1,000 ms | 0 ms | Classical `10` | 1 |
| Independent | 2,400 ms | 400 ms | FD `20` | 1 |

A shared count cannot be interpreted as the number of frames of the final sample's format. When the historical configuration is unknown, avoid drawing that conclusion. No device may silently substitute one mode for the other.

### 12.9 Bounds and translation

For a rule, add 8 bytes, 4 more for RANGE or MASK, then 3 for CHANGE8 or 10 for CHANGE64. Sum these lengths and the six-byte header. The total must fit **14–1,005 bytes**. A wire-size maximum is independent of the number of active sampling slots a device can support.

| Example | Portable bytes | Complete GET result packet |
|---|---:|---:|
| ES3000, two ranges and four exact rules | 62 | 100 |
| EnerSys, four exact rules | 38 | 76 |
| 80 periodic ranges | 966 | 1,004 |
| 60 CHANGE8 ranges | 906 | 944 |
| 124 periodic exact rules | 998 | 1,036 |
| 82 periodic ranges and one CHANGE8 range | 1,005 | 1,043 |

Use the unchanged STAGE and APPLY layouts with format ID `0x0002`. STAGE takes up to 512 configuration bytes. APPLY carries the remaining 0–493 bytes after the stage ID. At maximum-width signed command fields the two item sizes are at most 687 and 666 bytes. The cut may occur within a rule. Validate the complete object before activation. A maximum GET success uses exactly 1,024 item bytes. No extra checksum, configuration fragmentation or packet type is added.

| Problem | Required handling |
|---|---|
| Invalid selector, value, duplicate exact definition, mismatch with enclosing bus or slot, length or count error | `04 INVALID_ARGUMENT` for writes. Invalidate an inconsistent read result |
| Unsupported representation, action, period precision, capture mode or FD retention | `02 UNSUPPORTED`. No approximation |
| Size or stated rule count beyond device capacity | `0C TOO_LARGE` |
| Changed live binding or expected reference | `0D CONFLICT` |
| Unknown returned format | Preserve bytes with the original key, leave interpretation unresolved |

Honor the signed transport checks before operation-level errors. A failed validation cannot partially replace the active list. Never reduce a mask, truncate a frame or silently skip a rule.

Native CANRover lists use little-endian records. Translate fields and preserve rule order. Map LISTED and ALL to option bit 0 clear and set, respectively. Turn native zero keep-alive into 60 s. A native zero default period samples on each collection pass and may merge frames. It has no exact EVERY_FRAME equivalence. Retain the native representation if semantics cannot be preserved. Template name, origin and CRC are outside the portable bytes. A translation can preserve acquisition behavior without reconstructing the original native file. The default sampler cannot demonstrate complete 64-byte FD capture.

## 13. Device capability inventory and resource limits

### 13.1 Where capabilities travel

Use the existing METADATA packet `0x12`. Assign capability bit `0x00080000` for a complete acquisition limits inventory, with optional TLV `0x83 CAN_ACQUISITION_LIMITS`. Each entry describes **one bus and one configuration format**. The seven-byte `0x10` bus descriptor continues to supply the slot, supported frame formats and current reference.

| Current METADATA | Interpretation |
|---|---|
| Inventory bit clear and no limits TLVs | Detailed limits unknown. Continue using the agreed capability gates and device validation |
| Bit set | At least one exposed bus, with at least one entry per exposed bus. Each bus and format pair occurs once |
| Bit set with a requested format missing from a bus | No configuration write in that format on that bus |
| Bit and TLVs disagree, duplicate pair or missing parent bus | Discard the candidate snapshot under §6.11 |

Any TLV order is valid. Validate cross-references after parsing the entire item. The CAN bus count remains the number of `0x10` descriptors. Native and portable profiles for the same bus represent alternative encodings, so their limits do not add together. A historical GET is still allowed under its existing capability requirements. Treat the response by its own format and capture key.

An older implementation can skip the two optional tags in this edition. No new handshake, command, packet type or receipt is required. A device can supply an inventory with no command support. If inventory support is absent, never infer limits from the model name or grant a missing permission.

### 13.2 Exact descriptor and feature masks

Value length is 26 bytes, so each descriptor costs 29 bytes with its TLV header. All offsets are from the start of the value. All numbers are unsigned big-endian without padding.

| Offset | Type | Field |
|---:|---|---|
| 0 | u8 | Bus, 0 or 1 |
| 1 | u8 | Flags |
| 2 | u16 | Configuration format, `0x0001` native CANRover, `0x0002` portable |
| 4 | u8 | Supported identifier widths |
| 5 | u8 | Supported selector kinds |
| 6 | u8 | Supported acquisition actions |
| 7 | u8 | Supported fallback and sampling modes |
| 8 | u8 | Maximum total rules without change detection |
| 9 | u8 | Maximum total rules with any change detection |
| 10 | u16 | Maximum complete encoded configuration bytes |
| 12 | u16 | Simultaneously available timed sampling slots on this bus |
| 14, 16, 18 | 3 × u16 | Minimum period, maximum period and step in 100 ms units |
| 20, 22, 24 | 3 × u16 | Minimum keep-alive, maximum keep-alive and step in seconds |

| Field | Set bits |
|---|---|
| Flags | `01` writable, `02` reserve all possible timed keys, `04` native zero-period collection supported |
| Widths | `01` 11-bit, `02` 29-bit |
| Selectors | `01` EXACT, `02` RANGE, `04` MASK |
| Actions | `01` DROP, `02` PERIODIC, `04` CHANGE8, `08` CHANGE64, `10` EVERY_FRAME |
| Modes | `01` may sample unmatched frames periodically, `02` may sample the two formats independently, `04` may share sampling state between formats |

Values in the mask table are hexadecimal. In each selector or action mask, bit number equals the corresponding portable code. A capability mask such as `07` for actions means DROP, PERIODIC and CHANGE8. It is not an action code. Width, selector and action masks must be nonempty. Use only assigned bits. The zero format ID is invalid. Keep an unrecognized nonzero format opaque after validating common framing and uniqueness. Never enable an unsupported encoder.

Existing frame format bits in the parent bus descriptor remain authoritative. CHANGE64 requires full FD retention. Explicit FD rules require the complete path to retain valid FD frames through 64 bytes. EITHER uses the bus's actual supported formats. A controller's electrical support alone is insufficient. An explicit width or format requirement must never be silently narrowed.

**Illustrative portable CAN0 descriptor.** This hypothetical device offers writable portable settings, on-demand slots, both ID widths, all three selectors, DROP, PERIODIC and CHANGE8. It supports periodic fallback and shared format sampling. Its parent descriptor advertises Classical CAN. The 966-byte ceiling is illustrative, chosen to fit 80 portable range rules. It is not a measured CANRover TCP limit.

```text
83 00 1A
00 01 00 02
03 07 07 05
50 3C 03 C6 00 40
00 01 FF FF 00 01
00 0A 0E 10 00 01
```

Two such entries add 58 bytes to the 124-byte `two_bus_meta` example in [the snapshot suite](vectors/snapshot.json), producing a 182-byte application packet. Two encodings on each of two buses add 116 bytes. Preserve the 1,024-byte snapshot body limit.

### 13.3 Storage and list limits

Check the encoded length in the **requested format**, including its internal configuration header. Exclude command fields, signatures, transport framing and the enclosing key. Check total rule count independently. Count all rules, including exclusions. If even one uses CHANGE8 or CHANGE64, compare the **entire count** with byte 9. Require a nonzero change limit exactly when CHANGE8 or CHANGE64 is supported. It must not exceed the ordinary limit.

| Representation | Whole-object bounds | Rule bounds |
|---|---|---|
| CANRover native v1 | 40–1,000 B, subject to its exact length formula | At most 80 periodic entries, or 60 total when any uses change detection |
| FleetIQ portable v1 | 14–1,005 B | 1–124, subject to actual encoded size and lower device ceilings |

Advertise an ordinary limit of at least one and a byte ceiling within the format's bounds. The ceilings apply together. On native CANRover, a single change rule causes all entries to use the 16-byte layout. The firmware validation and list constants establish these limits. An adapter converting portable rules to this layout must also enforce the resulting native storage constraints.

The portable transport still uses STAGE for the first 512 bytes and APPLY for the remaining bytes. A smaller device ceiling never changes the split point. A size or count violation returns `0x0C TOO_LARGE`.

### 13.4 Time ranges and precision

Use an inclusive grid for each range. For minimum L, maximum H and step S, require L > 0, H ≥ L, S > 0 and `(H − L) mod S = 0`. A value V fits when `L ≤ V ≤ H` and `(V − L) mod S = 0`. For a single supported value use L = H and S = 1.

Apply the period grid to the portable header's positive default and nonzero timed overrides. An override of zero inherits. DROP and EVERY_FRAME retain their required zero override. A native list's special zero default requires flags bit `04` on the native profile. It means collection on polling and may combine frames. It does not imply EVERY_FRAME.

Without change detection, the keep-alive triple must be all zeros. Otherwise use the same positive grid rule in seconds. Expand a native keep-alive of zero to 60 seconds before checking. The native rules otherwise allow 10–3,600 seconds. Portable change rules require an explicit nonzero interval.

Example grid (5, 55, 5) permits 500 ms, 1,000 ms and so on through 5,500 ms. A 700 ms request is numerically in range but unsupported. Return `0x02 UNSUPPORTED` without rounding. These fields do not set a reporting frequency.

### 13.5 Timed sampling slots

A slot preserves the latest accepted observation, count, timing and comparison state for one active key. It is separate from the source slot in the CAN descriptor.

| Acquisition mode | Timed slot key |
|---|---|
| Shared | Bus, identifier width, numeric ID |
| Independent | Bus, identifier width, numeric ID and Classical/FD format |
| DROP or EVERY_FRAME | No timed slot for this action |

Evaluate first-match ordering, supported widths and formats, fallback, exclusions and overlap before counting distinct timed keys. Two disjoint Classical and FD rules for `0x100` can use one shared slot or two independent slots. Different widths use distinct keys. A periodic fallback may cover a large unmatched population. EVERY_FRAME still consumes processing and buffering resources.

Require nonzero slots and at least one supported timing mode for timed actions. Without timed actions use zero slots, no timing mode and no reservation requirement. Periodic unmatched capture requires PERIODIC. CANRover's native format uses shared state and excludes CHANGE64 and EVERY_FRAME.

| Example | Rules | Possible timed keys |
|---|---:|---:|
| ES3000 locomotive | 6 | 10 |
| EnerSys battery | 4 | 4 |
| Standard ID mask `0x02A/0x07F`, earlier exclusion `0x72A` | 2 | 15 |
| Standard ID mask `0/0` on a Classical bus | 1 | 2,048 |

Count without expanding the full 29-bit ID space. Stop once a proven lower bound exceeds the relevant limit. If FleetIQ cannot prove the count, mark it unknown. The device must make its own decision and may never treat an estimate as a reservation.

### 13.6 On-demand allocation and shared resources

When flags bit `02` is clear, allocate on demand. A list can match more potential IDs than there are slots. After the other checks pass, FleetIQ can issue a **capacity warning** and still submit the list. If the sampler is full, an incoming new key may be rejected. This matches CANRover's allocation path. Do not predict a loss solely from the candidate list.

With bit `02` set, require capacity for every possible timed key before applying the configuration. If 65 distinct timed keys compete for a 64-slot reservation, the device must reject the change with `TOO_LARGE`. Check the candidate as the replacement for the current list. Subtracting current occupancy from the ceiling would incorrectly count old and new state together.

Advertise quotas that can coexist with the other bus active. A common pool of 128 slots can expose 64 per bus or 96 and 32. Do not promise 128 on each bus. A device that cannot advertise independently usable quotas may omit the detailed inventory and retain the existing command validation rules. Update METADATA when quotas change. A shared buffer's size is separate from these quotas.

Advertise full FD only when every required stage, including the sampler and batch storage, retains the complete payload through 64 bytes. A bus controller alone does not establish this capability. Rule counts and slot capacity imply no guaranteed frame rate.

For a known format, a writable descriptor must agree with the corresponding global write capability and the optional features it claims. A contradictory descriptor invalidates the entire candidate. A valid snapshot that simply lacks a required command bit suppresses the request. An unfamiliar nonzero format remains opaque and cannot enable an encoder.

### 13.7 Validation, refresh and authority

1. Use only the latest valid, authorized METADATA on the current socket. SNAPSHOT_GET can refresh it when already supported. No capability request blocks historical telemetry or changes its receipt.
2. Enforce all existing global capability masks and authorization. A reported writable flag can narrow eligibility only. Native writes require `0x000004D0`, portable writes require `0x000180D0`, and the existing `0x00020000` and `0x00040000` bits still gate writable EVERY_FRAME and independent modes respectively.
3. Check current bus, source slot, expected nonzero reference, configuration format, masks, timing grids, bytes, rule count and timed-slot policy. Only a declared writable profile can be changed when the inventory is present. An unassigned source cannot be targeted. The device rechecks the live binding and the complete object before activation. A stale expected reference or changed binding yields `0x0D CONFLICT`.
4. Retain the existing command failure codes. Use `02` for unsupported features, `04` for malformed arguments, `06` for unavailable required state, `08` for temporary contention and `0C` for exceeded hard limits. No partial activation, silent trimming, rounding or sampling-mode substitution. An advance check cannot promise activation or lossless capture.
5. Reject a malformed known descriptor as a whole-snapshot error. Retain the prior valid snapshot. A newer valid snapshot replaces the entire previous snapshot of its type. Missing inventory or usage in it clears those details to unknown. Never reuse capabilities from a previous connection to issue commands. A framing or CRC failure follows the close rule in §3.

## 14. Versioning, compatibility and migration

### 14.1 Version numbers

The release identifier is `2.0.0-rc.3`. The single unsigned byte at offset 9 carries only major `0x02`. Reserve zero. No packed nibbles, wildcard value, minor field, patch field or release candidate number. Use the same version throughout the connection. The marker at offset 8 stays `F1`. Release candidates are coordinated out of band. Do not assume interoperability between unqualified drafts.

```text
Offset      8     9    10    11
Field     marker major type count
HELLO      F1    02    01    01
TELEMETRY  F1    02    10    01
EVENT      F1    02    11    01
```

| Change | Release | Wire consequence |
|---|---|---|
| Clarification, typo or corrected example with identical valid bytes and behavior | Patch | No change |
| Compatible optional addition that passes §14.2 in both directions | Minor | Same major |
| Change to a required behavior, incompatible field, framing, identity, receipt or limit | Major | New major and explicit migration |

A reader implementing 2.0 and one implementing 2.3 both see `F1 02`. They discover supported optional behavior from its defined signal. Firmware version, local queue format, catalogue revision, configuration format and `config_ref` remain independent. Adding a signal to FleetIQ's CAN decoder catalogue alone requires no transport release.

### 14.2 The compatibility test

For any minor addition show that a new reader handles previously valid traffic with its original meaning and outcome. Also show that an older reader can safely consume newly emitted traffic, or that a sender suppresses the new behavior until the receiving side has positively advertised support. Include a lost-receipt retry in both upgrade and rollback tests.

| Candidate change | Classification under these rules |
|---|---|
| New optional field that leaves all required data independently valid | Minor if the older reader can skip it safely |
| Additional event code with an opaque fallback, diagnostic ID, alarm code or configuration format | Minor under the specific registry's handling and limits |
| New operation with a fresh opcode, advertised support and agreed command grammar | Minor if unsupported peers never need it |
| New CAN bus number in the current group, reserved CAN flag, new loss category inside `0x0103`, or additional bytes in a fixed known value | Breaking in those fields. Choose a separate compatible representation or a new major |
| New unsolicited packet type, new receipt outcome, mandatory TLV, different digest input, change to a fixed unit or change to a wire size limit | New major |

### 14.3 Extension ownership and parsing

Keep independent registries for packet types, TLVs by enclosing type, capability bits, event codes, alarm codes, I/O IDs, operations, result statuses, receipt outcomes, settings and configuration formats. A numeric value has meaning only in its declared context. Record each allocation's parent, value, length, multiplicity, semantics, prerequisites, older-reader behavior, introduction and deprecation. Never assign a retired value a different meaning in that namespace. Illustrative unknown values in test packets reserve no new production assignments.

New optional TLVs use `tag:u8 | length:u16 | value[length]` in an existing extensible parent, with a nonempty value and tag `0x80–0xFF`. They cannot change the interpretation of required bytes, override authorization, make a standalone telemetry record out of an optional field, or require an older implementation to act. Preserve the existing maximum of 1,024 bytes per item, 16 items and 1,280 bytes per packet. Type-specific limits win. Omit an optional addition before queueing when permissible. Never strip one on retry.

| Tag | Parent | Assigned field | Value size |
|---|---|---|---:|
| `81` | TELEMETRY | CAN_CONFIG_REF | 6 or 12 |
| `82` | EVENT, alarm transition | Profile alarm details | 1–978 within item limit |
| `83` | METADATA | CAN_ACQUISITION_LIMITS | 26 |
| `84` | STATUS | CAN_SAMPLER_USAGE | 5 |
| `85` | STATUS | BACKPRESSURE | 3 |
| `86` | EVENT, eligible loss report | LOSS_SOURCE | 5 |

Manufacturers may use existing profile-scoped event, alarm, I/O and alarm-detail provisions under the authorized device profile. Keep shared event codes `0x0100–0x01FF`, alarm codes `0x1000–0x1FFF` and diagnostic IDs `0xD000–0xDFFF` reserved for common assignments. Require registration for new shared TLVs. No arbitrary private use of unallocated tags, reserved flags or capability bits.

#### Receiver behavior by context

| Input | Wire major 2 behavior |
|---|---|
| Unknown optional element in TELEMETRY or EVENT | Check boundaries and preserve exact bytes and order in storage and digest. Skip interpretation. Process remaining valid data. |
| Unknown critical element `05–7F` in a structurally valid identifiable persistent record | Quarantine that record durably and return its matching quarantine receipt. A known element in an illegal context is still an error. |
| Malformed recognized record extension or broken record structure with intact identity and envelope | Durably quarantine the affected item. Honor proven prior outcomes per §5.2. If identity or envelope validation fails close without any receipts |
| Unknown optional snapshot TLV | Check bounds and skip. For example, `91 00 02 01 FF` consumes five bytes. |
| Unknown required snapshot tag `01–7F` or malformed known field in an intact snapshot envelope | Discard the candidate snapshot. Preserve prior valid state and continue. Framing errors still close. |
| Unfamiliar nonzero event, alarm or I/O ID | Preserve an event opaquely, use the generic alarm lifecycle or retain the raw I/O entry as applicable. A known bounded diagnostic of wrong width is unusable individually. Duplicate I/O IDs break structure per §9.8. |
| Unknown nonzero configuration format in a valid matching read result | Retain its key, format and bytes opaquely. No permission to write or translate it. |
| Otherwise valid authenticated command with an unsupported nonzero operation | Return `0x02 UNSUPPORTED` without execution after the usual session, freshness and authorization checks. |
| Unknown nonzero matched RESULT status | With empty error data, preserve as terminal failure. With trailing error data, invalidate the response. |
| Unknown RECEIPT outcome | Invalid receipt packet. Close without releasing any item. |

The high bit marks optionality only in an applicable TLV tag. It has no such meaning for a packet type, enum or CAN sample flags. The snapshot capability mask explicitly permits unknown bits. Closed masks inside acquisition controls, pressure descriptors and raw CAN samples retain their own validation rules.

### 14.4 Capabilities and new operations

Keep the existing 32-bit METADATA mask. Bits 0–19 currently have assignments, giving a combined assigned mask of `0x000FFFFF`. Bits 20–31 remain unassigned for this baseline. Senders set unassigned bits to zero. Readers ignore unknown bits. A bit signals a specific supported behavior. It never grants access, proves availability or negotiates a protocol version. Preserve all operation dependencies and format-specific dependencies.

- **FleetIQ → device.** Use only the most recent valid METADATA from this authorized socket. For example, `CAN_CONFIG_GET` requires `(mask & 0xD0) == 0xD0` and the applicable authorization and key checks. Missing bits suppress the operation. Neither a model name nor a firmware string can substitute for the mask.
- **Device → FleetIQ.** V2 WELCOME contains no server capability advertisement. A device can send an addition unconditionally only when the older server's existing grammar safely handles it. An advertised device bit cannot authorize sending a new unsolicited packet to a server. Operations returning unfamiliar formats must retain their agreed opaque fallback.
- **Future additions.** Allocate a new opcode or format for incompatible operation-specific data, keeping the existing envelope and supported response behavior. Do not append fields to the signed command map, a fixed result body or the four-byte mask. If more capability space becomes necessary, a separately registered optional METADATA TLV can extend discovery. No such TLV is assigned here.

### 14.5 Reader upgrades and rollback

Preserve the accepted or quarantined outcome of an exact committed record through reader changes. This resolves the case where a previously skipped extension becomes understood. Use the existing authorized tenant, device, queue, original boot and sequence. A digest match alone cannot establish byte equality.
**Concrete edge case.** The `wrong_slot` case in [the acquisition suite](vectors/acquisition.json) has a CAN0 group for slot 1 and a reference for slot 2. A reader unaware of `0x81` could have committed those exact bytes. If its reply was lost, honor that outcome on exact retry after upgrade. A first submission of the same invalid association to a reader that understands `0x81` requires durable quarantine of that record per §10.8. This exception requires proof of the earlier committed body and outcome. It never relaxes validation for a new record.

### 14.6 Migration with outstanding data

Deploy support for reading the new major on FleetIQ before enabling a device to use it. Keep the existing decoder and receipt history available. The device must be able to reproduce every pending record under its original wire contract. Reuse an old encoder and compatible session until its data drains, or finish that work before installing incompatible firmware. A change to the software version alone never permits relabeling queued bytes.

For a concrete migration, choose a boundary in each persistent queue. Continue storing new observations behind that boundary while resolving the earlier records. Before activating the new major, resolve every older pending record under its original contract and close the old session. A sender unable to support both stored formats must stay on the original contract until a safe transition. Actual storage loss still follows §8.2–§8.4. A version switch is never a reason to clear the queue.

Preserve device identity, queue sequence continuity, configuration references, command counter and prior receipt history across upgrade and rollback. V2 receipt digest inputs include `F1 02 10` or `F1 02 11`. V2 signed command external data includes `F1 02 30`. Changing the version byte changes the context. Never recalculate an old receipt under a new major, reissue an old signed request or reset a counter. A rollback must also support any newer pending records or wait until they are resolved.

Retain the original wire major with the record or its queue generation. Different flash layouts are permitted only if they reproduce the required exact bodies.

### 14.7 Deprecation and support

Publish a deprecation in at least one released minor revision before removing an assignment in a later major. Retired numeric values remain reserved. Keep each superseded major supported by FleetIQ for at least 12 months from the production release of its successor. A faster release cycle must not shorten a promised window.

Before retirement, check active devices and pending queues for outstanding migration needs. Keep stored history readable and preserve deduplication evidence for supported replays. Stopping new sessions of a retired major does not authorize deleting its history or silently converting its records. No release dates or future major encodings are assigned by this edition.

**One-time withdrawal.** The unused 1.0.0 design is withdrawn from implementation. The 12-month support window does not apply to that pre-deployment baseline. CANRover reported no implementation, deployment or pending v1 records. FleetIQ must verify its own deployment and backlog inventory before relying on the exception operationally. Any discovered deployment or unresolved copy requires explicit migration review. Preserve the archive. No other support window is shortened.

## 15. Interoperability and conformance

Each implementation must check the core packet grammar, session ordering, preservation of raw bytes, exact record receipts, retries, loss boundaries and supported optional features. Exercise old and new readers with unfamiliar values under §14. At minimum include the two-bus exchange, partial reads, coalesced packets, maximum sizes, failed commit, lost receipt, restart, duplicate and conflict cases. Exercise every capability that the implementation advertises.

An implementation must support the relevant behavior throughout this specification even when a test file gives only one representative example. For example, two matching receipts may arrive in different orders, and a valid change of grouping preserves the per-record digest. Each negative case indicates the scope of failure. Do not equate rejecting one snapshot with losing an entire socket.

Major 2 additionally requires reset controls, isolated retries, recovery through restart, independent holds, explicit count semantics and the withdrawal test. Implementations supporting both transports must also exercise boundary persistence, shared gap detection and operator-forced switching. Exercise every claimed feature on authorized connections. Test device-wide retry rotation, receipt-driven reconnect recovery, late onboarding, loss of prior history and the explicit service path after refused resets. Verify that implementations distinguish a requested switch from fixed boundaries. See [JOINT-TESTS.md](JOINT-TESTS.md).

**CANRover implementation note.** The reference firmware at `fb568df` uses a 1,024-byte flash record with a 24-byte little-endian header. Translate its fields and check the resulting wire size before admission. The default sampler retains eight payload bytes. Full CAN FD support requires preserving lengths through 64 bytes across acquisition, batching, persistence and replay. An eight-byte FD frame must retain the FD flag even when its length also fits Classical CAN. Only advertise capabilities that the complete device path can meet.

Use the [registry index](registries/index.json), [vector catalogue](vectors/index.json) and [verification guide](README.md) with this edition. The examples describe application bytes. They do not include TLS or TCP headers. Example IDs, times, limits, keys and observed hardware values are test inputs. They confer no device qualification, operational defaults or permission to send commands to equipment.
