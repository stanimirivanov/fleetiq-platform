# ADR 0167: Authorize MQTT delivery and receipts

## Status

Proposed, 22 December 2026.

Supersedes: none. Superseded by: none.

## Context

An external broker can acknowledge a publication before any subscriber
receives it. The forwarded message carries no verified publisher principal.
A gateway deleting its only copy on broker PUBACK could therefore lose a
sample even when both MQTT exchanges use QoS 1.

## Decision

For the [provisional gateway profile](../../contracts/mqtt/v1/README.md),
trust one private broker and its administrators to authenticate each writer,
enforce exclusive generation-specific topics in both directions and prevent
session takeover. FleetIQ independently verifies the current mapping and
registered claim. The gateway durably retains each event until an authorized
application receipt matches the topic, key and digest of its exact bytes.

Require QoS 1 for each transfer. Only the trusted live host may issue that
receipt after [exact durable confirmation](0168-preserve-mqtt-first-receipt.md).
Recover a missing response by reauthorizing and confirming the same event.

## Consequences

The broker can read, suppress or forge traffic. Excluding it from trust would
require separately reviewed, authenticated envelopes and replay-bound
receipts. A full or damaged spool can stop collection. This proposal grants
no device support, availability target, command access or change to TCP.

## Alternatives considered

Broker custody alone would weaken the deletion guarantee and needs explicit
product review. QoS 2 still ends at a peer. A server-owned publisher handshake
would move broker and session security into the trusted host. Reconsider it
only with evidence that the publisher cannot use an application receipt.
