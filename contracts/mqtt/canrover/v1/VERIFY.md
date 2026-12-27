# Verify the CANRover v1.0 examples

## TL;DR

From the repository root at the reviewed platform commit, run the
[offline verifier](../../../../harness/mqtt/canrover.py) with Python 3.10+
and its standard library. Expect 11 tests, `OK` and exit code 0.

```sh
python3 -B harness/mqtt/canrover.py
```

The verifier checks each fixture in turn, hashing its exact bytes before
parsing that file. A hash mismatch stops verification, so the first fixture
(publications and receipts) may already have been parsed if the second fails.
Keep both files byte-for-byte, including whitespace. Expected SHA-256 values follow.

| File | SHA-256 |
|---|---|
| [Publications and receipts](canrover-receipt-v1-vectors.json) | `42e8eb66623b4d65c258371a09e95767adf875b35a938085dd14c299fa70bdcd` |
| [Stored recovery and receipt](canrover-stored-recovery-v1-vector.json) | `3d48bd351b078dc50728ce25bcd9a4ffa9cf65475d34301d36844a9e92d502a6` |

## Expected comparisons

The verifier has its own small deterministic CBOR encoder for these
synthetic examples. Expected bytes and hashes come from the reviewed
vectors and the normal recovery example below. The check needs no broker,
network, application, simulator or firmware.

- Match eight publication byte strings from typed display records. Derive
  the ring from the message type and compare the boot and sequence in the
  scope of `demo` and `CR1-000017`. Check the encoded map before copying
  stable pairs, then compare all eight digest inputs, full SHA-256 values
  and first 16 bytes. An extra literal map retains nested `tp` and `h`
  inside an unknown extension.
- T1, T2 and T3 have identical stable bytes. T4 changes the last byte
  of the first CAN frame from `ff` to `fe` at the same identity.
- Expect a 55-byte T1 acceptance, a 93-byte mixed E1 acceptance and T5
  quarantine, and a 58-byte stored quarantine. Eight distinct maximum-width
  counter pairs with quarantine outcomes occupy 356 bytes.
- Construct normal recovery from T1's 116 stable bytes, its identity and
  the recomputed digest. Omit `stored`. The 182-byte envelope hashes to
  `03788d4c1719f777011b3ce5ca961f591b82eb3a4aedf85421d5d685721ff122`.
- For stored recovery concatenate the 24-byte little-endian v1 header
  and the single body byte `80`. Check the header identity, digest,
  99-byte wrapper with `stored: true`, quarantine receipt, topics, QoS,
  retain flags and both payload hashes.

Three in-memory controls must fail their respective comparisons. Change
the CAN byte against T3, increment the wrapper sequence with the original
stored header, and substitute T4's digest into T1's receipt. These checks
run after file verification so a file hash failure cannot satisfy them.

## Simulator handoff

For [simulator #112](https://github.com/stanimirivanov/fleetiq-simulator/issues/112),
record the immutable platform commit supplied with the reviewed change and
both file hashes. Run the command above at that commit. Compare the independent
publisher's `device.boot` bytes directly with `E1-boot.publish_cbor_hex` on
both MQTT versions. The identity suffix is `["e",412,1129]` and the digest is
`5becc32e691fe8edfcb53cc772ad56d8`, the first entry's digest in the mixed
receipt. The mixed example also contains a diagnostic outcome. A boot-only
commit needs just the boot entry. Keep this check separate from runtime
and physical qualification.
