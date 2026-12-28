# CANRover recovery under bounded load

## TL;DR

One synthetic device drained both rings after a blocked PostgreSQL write
and broker overflow. Four of six history copies exceeded the offline
queue. The sender confirmed the event while all four remained
outstanding. Reconnect raised attempts from 9 to 14 per nine originals
(1.56×). The slowest receipt took 4.741 s from first send. No ring record was lost. This qualifies the tested forced
reconnect schedule only. It does not establish a safe production rate.

## Reproduce the experiment

Use the [qualification build](README.md#qualify-the-canrover-v10-software-path)
and [budget procedure](README.md#measure-the-canrover-recovery-budget).
The [runner](https://github.com/stanimirivanov/fleetiq-platform/commit/dcdfca5b233cbdf65f81867ee9f98acda358ac1f)
checked the runtime inputs against `1a2882230682e9e51df73977543eb3d64c336c54`
and [profile](../../contracts/mqtt/canrover/v1/README.md) tree
`4dcc62c63a141e1a7d4b68e003279c96db97bc31`. The CANRover source pin is
`cd8a61068cdb5c573c13933947fbb4cfdf6633b9`. The broker fixture comes from
`fleetiq-deploy` at `54bb44e1324962f99537307d3e5025df7d17f2e0`.
The broker used an internal network without published ports. The synthetic
publisher used mutual TLS directly on that network. PostgreSQL was on
loopback. Each case had a fresh database, broker, session and ledger.

- Linux 7.0.0-48-generic, Intel i7-12800H, 20 logical CPUs, shared host.
  One-minute load averaged 1.82 near the start. No CPU pinning.
- PostgreSQL 18.6, Mosquitto 2.1.4-alpine, Docker 29.10.2, Compose 5.5.1,
  Python 3.14.4, Rust 1.100.1. Release guest and isolated workers, dev
  server and examples with line tables. Two build jobs. No tuning for
  sustained throughput.
- The separate [software qualification](README.md#qualify-the-canrover-v10-software-path)
  at platform `0f7e9efd84b30bea95b06edb47bdfdb88ec8ddc6` passed all ten
  cases including cleanup with simulator `54ba891688e06854f1173b5b67725a9a2dd21897`,
  Node 24.18.0 and pnpm 12.30.1. That sender replays one unjournaled
  original and explicitly drops one T record in each journal case. The load
  probe uses the same builds and its own controlled publisher. It injects
  early disconnects, without waiting for a 120-second expiry or modeling
  automatic backoff. It does not run the simulator's full connection lifecycle.

## Observations

All 20 measured cases and their cleanup passed. Zero failed, incomplete
or unsupported cases in this matrix. Queue overflow is an expected loss
of broker copies, and would fail a broker-only custody requirement.

Five repetitions per row, alternating normal then impaired on 3.1.1 and
then 5.0. Values show median (minimum–maximum). Use the highest observed
delay for the deadline comparison. Latency runs from the first QoS 1
send to reading the matching receipt, including time spent checking
earlier records. Recovery starts before reopening the publisher and
subscriber and ends after the recovered subscriber exits. The elapsed
workload includes connection setup, control probes, SQL checks, output
reads and pacing. It excludes lab provisioning and offline application
drain. The impaired burst skips the normal per-record pacing while the
subscriber is offline. Comparing the rates cannot establish a speedup.

| MQTT | Case | Slowest first send to receipt (s) | Longest connection timer (s) | Event (s) | PostgreSQL stall (s) | Recovery (s) |
|---|---|---:|---:|---:|---:|---:|
| 3.1.1 | normal | 0.229 (0.214–0.234) | 0.229 (0.214–0.234) | 0.193 (0.186–0.204) | — | — |
| 3.1.1 | impaired | 4.708 (4.697–4.741) | 0.258 (0.250–0.267) | 0.479 (0.462–0.504) | 0.218 (0.209–0.225) | 5.595 (5.586–5.649) |
| 5.0 | normal | 0.234 (0.217–0.374) | 0.234 (0.217–0.374) | 0.208 (0.190–0.263) | — | — |
| 5.0 | impaired | 4.706 (4.693–4.735) | 0.263 (0.253–0.263) | 0.480 (0.472–0.494) | 0.222 (0.211–0.223) | 5.635 (5.567–5.643) |

A disconnect ends a connection timer. Only another send starts a new
one. The first-send target continues across disconnects. Neither crossed
120 seconds. Event time includes the lost reply and reconnect in impaired
runs. Stall time includes the lock witness and silence checks.

| MQTT | Case | Elapsed (s) | Settled originals/s | Host timing samples | Database growth (bytes) | Outbox bodies (bytes) |
|---|---|---:|---:|---:|---:|---:|
| 3.1.1 | normal | 7.822 (7.775–7.858) | 1.151 (1.145–1.158) | 9 | 671,744 (573,440–679,936) | 5,907 |
| 3.1.1 | impaired | 6.709 (6.673–6.754) | 1.341 (1.333–1.349) | 8 (8–9) | 671,744 (573,440–688,128) | 5,907 |
| 5.0 | normal | 7.810 (7.769–7.836) | 1.152 (1.149–1.158) | 9 | 671,744 (573,440–671,744) | 5,905 (5,905–5,907) |
| 5.0 | impaired | 6.714 (6.638–6.752) | 1.340 (1.333–1.356) | 8 (8–9) | 671,744 (573,440–688,128) | 5,907 |

Settled throughput counts all nine originals, including quarantine.
Host sample opportunities were nine normal and ten impaired. Database
growth is the change in `pg_database_size` from commissioned baseline
to second drain. Outbox bodies are the sum of `pg_column_size(body)`.
The outbox relation including indexes grew from 16,384 to 32,768 bytes.
Publication advanced the cursors and left all six rows in place.

| MQTT | Case | Broker (KiB) | First subscriber (KiB) | Recovered subscriber (KiB) |
|---|---|---:|---:|---:|
| 3.1.1 | normal | 9,284 (9,236–9,364) | 17,060 (16,992–17,128) | — |
| 3.1.1 | impaired | 9,316 (9,300–9,372) | 16,928 (16,644–17,008) | 17,344 (17,288–17,456) |
| 5.0 | normal | 9,272 (9,236–9,344) | 17,028 (16,892–17,112) | — |
| 5.0 | impaired | 9,360 (9,304–9,368) | 16,612 (16,528–16,948) | 17,344 (17,328–17,440) |

Linux process high-water marks from `VmHWM`. Sample the broker after the
workload and each subscriber before stopping it. These samples exclude
child workers and PostgreSQL. They cannot establish a fleet memory limit.

## Custody and failure behavior

Each case settled eight accepted originals and one stored quarantine.
One alert, six decoded revisions with 66 observations, six outbox messages
and two completed event inputs remained after reconciliation. No pending
ring records, device drops or duplicate effects. All six offline sends
received publisher PUBACKs. Only two reached custody without a retry.
The broker's two-slot queue **failed to retain the burst**. This count
comes from exact deliveries and committed identities. The probe did
not sample a broker depth gauge. The publisher saw no receipt at either
silence barrier around the locked custody query. The separate boot-fault
case interrupted the insert and proved rollback without a receipt.

The event committed during backlog. The probe discarded
its valid receipt, reconnected and replayed the same event while four T
originals remained unsent on the new connection, above the modeled
one-publication in-flight limit. It confirmed the event before retrying T.
The sender kept the original first-send timestamps.

The first development runs failed an extra diagnostic count check on
both impaired paths. On 5.0 only seven of nine host timing rows survived
despite all six publications completing. [ADR 0186](../../docs/adr/0186-inspect-canrover-recovery.md)
allows a new delivery to interrupt a timing write. The measured runner
reconciles all nine device receipts against committed evidence, checks
each available host sample, requires the final settlement witness on each
subscriber connection and checks clean disconnection.

## Mobile traffic

Application MQTT bytes per case after the subscription gate, including
the probe's PING exchanges. The last two columns are included in the total.
Each completed exchange includes the MQTT PUBLISH and the device's
four-byte PUBACK. The discarded event receipt has no return PUBACK.
The broker delivered publisher PUBACK first in this workload.
The profile also permits earlier receipts. This run does not cover that order.

| MQTT | Case | Up | Down | Combined | Nine completed reply exchanges | Discarded reply frame |
|---|---|---:|---:|---:|---:|---:|
| 3.1.1 | normal | 1,475 | 860 | 2,335 | 858 | 0 |
| 3.1.1 | impaired | 2,284 | 981 | 3,265 | 858 | 91 |
| 5.0 | normal | 1,484 | 869 | 2,353 | 867 | 0 |
| 5.0 | impaired | 2,298 | 991 | 3,289 | 867 | 92 |

The nine completed exchanges carried 498 CBOR bytes, or 55.33 bytes
per receipt. The discarded reply added 55 CBOR bytes on impaired runs. For a comparison with [draft ADR-0024](https://github.com/dannypm/CANRover/blob/cd8a61068cdb5c573c13933947fbb4cfdf6633b9/docs/decision/protocol-design/0024-server-receipts.md),
assume one original every ten seconds over 30 days, a 30-byte topic
and the draft's 180-byte per-message overhead. Using its 57-byte
payload gives 259,200 × (57 + 30 + 180) = 69.21 decimal MB per device.
Substituting the measured mean payload gives 68.77 MB. This estimate
does not add the measured MQTT framing a second time. Neither estimate
measures a cellular bill. TLS, TCP/IP, connection setup, reconnects,
idle traffic and carrier accounting need separate measurement.

## Admission and rollback

For this [single commissioned assignment](../../crates/mqtt/src/canrover.rs),
the normaliser accepts payloads up to 16,384 bytes. MQTT 5 Receive Maximum
is one, with a one-packet handoff and two control slots. The durable
session expires after 86,400 seconds. The private broker allows eight
connections, one in-flight message and 524,288 queued bytes per client.
This experiment reduces the message cap from 32 to two.

The [subscriber](../../crates/mqtt/src/canrover/connection.rs) independently
charges rolling one-second windows of 16 inputs or 32,768 payload bytes
and eight replies or 2,048 payload bytes, whichever limit comes first.
Each receipt is at most 512 bytes. These limits survive reconnection on
the same owner and reset on process restart. These subscriber limits do
not establish fleet-wide quotas or sustained throughput.
A full handoff or exhausted window rejects the connection. Each incoming
packet has five seconds from host arrival, including the database work.
Commit can succeed before reply admission fails. Keep the original queued,
reconnect with fresh authority and replay against the durable outcome.
Never delay eligible replies for batching or infer custody from broker
PUBACK. Only a matching terminal reply releases a record. A QoS 0 live
copy can win durable ingestion but cannot settle the sender.

Under the [pinned sender rules](../../contracts/mqtt/canrover/v1/README.md#sender-timeline-at-the-approved-pin)
the oldest hole on each ring anchors its own 128-position window. After
five qualifying connections with other progress, the next attempt uses
recovery. A missed recovery deadline marks the record stuck. Retry hourly
and admit at most ten distinct recoveries per device in a rolling day.
Reboot loses the RAM counters and can repeat unjournaled work. Do not
size server protection from that device allowance. The simulator replay
checks journal continuity across boots. Neither that replay nor this
short load probe measures a 24-hour firmware budget.

On saturation, stop new admissions, fence the assignment and broker in
both directions and verify the stop before retiring the route. Require
denied restart. Drain preserved application inputs with the restricted
consumer and recheck counts on a second pass. Retain the ledger, outbox,
alerts and device journals until reconciliation. Investigate holes and
conflicts before commissioning a fresh route. Discard only the isolated
lab after recording its outcome. Reverting the harness has no runtime or
schema effect.

## Related checks and limits

Run `node --test --test-isolation=none tests/session/canrover-recovery.test.ts`
with the simulator pin above and its frozen offline dependencies. All 19
tests passed, including the eleventh distinct recovery waiting across both
rings and reboot resetting the budget. The released TCP boundary test and
the provisional gateway on both MQTT versions passed separately.

No firmware, installed capacity or hardware claim follows. The live
clock-quality restriction in [#768](https://github.com/stanimirivanov/fleetiq-platform/issues/768)
and the older UI baseline.39 in [#769](https://github.com/stanimirivanov/fleetiq-platform/issues/769)
remain. The separate software suite uses protected HTTP for Inspect.
