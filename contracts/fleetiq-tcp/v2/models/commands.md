# Optional command safety and S07 handoff

## TL;DR

[Commands.tla](Commands.tla) checks one authenticated, disposable device
under [rc.3 §§11.3–11.16](../vendor/FleetIQ-TCP-v2.0.0-rc.3/SPECIFICATION.md).
The [offline runner](README.md) walks actual TLC edges for the
[S07 cases](s07.json). A matching readback establishes current state.
It leaves the timed-out attempt unknown. Keep all real operations disabled.

## What the bound represents

Start with permission for one immutable CAN0 slot 1 replacement or one
separately approved reboot. The latter represents a disruptive operation
with no automatic retry. Authorization, capability, trusted time, exact
signed bytes and a trusted counter history are prerequisites. Stop models
failure of a gate, including revocation, expired stage or uncertain counter
storage. It closes the workflow. No recovery path initializes lost history
to zero. A new approval requires a new request. An idempotent resubmission
of the same request consults the journal and makes no transition.

- The journal index plus 699 is the host command ID. Each entry binds
  operation, authenticated socket generation (including boot) and stage ID.
  Allocate appends before signing. Failure leaves a gap. The signing service
  gets no dispatch authority. Only the bound owner can dispatch one pending
  attempt. Verification and matching RESULT on that socket are abstract
  success events. Ignore unrelated or delayed results.
- Reserve advances the peer's durable counter before Execute. Rejected
  input cannot reserve. A consumed ID survives a failed effect, restart,
  key change or rollback. The model splits a crash before and after each
  atomic write. The transition property preserves the journal prefix,
  counter and unresolved IDs. No transition touches telemetry custody.
- Stage success represents a matching 512-byte prefix acknowledgement.
  APPLY gets its own ID and signature, consumes the slot at reservation
  and checks the live reference again at activation. Edit changes that
  reference. Execute represents the complete valid object and successful
  reopen. Failure after possible activation takes the uncertain branch.
  Disconnect invalidates the slot even if the device has sent no reply.
- A lost disruptive result cannot authorize another dispatch. Only fresh
  METADATA followed by a matching, separately signed exact-key GET can
  supply a new observation. Here a reference denotes a known binding and
  complete settings, including comparison of the returned bytes. Real
  consumers must compare those bytes and treat references as opaque.
  A lost GET leaves the outcome unresolved. Only observing the original
  settings allows a new approval in this profile.

The bound permits five IDs (700–704), one crash per path and additional
connection losses. Each reachable pre-crash state must have a crash edge
that clears the stage and approval. The normal profile checks 473 states
including 125 such cuts. The [retry mutation](Retry.cfg) grants approval
directly from uncertainty and must violate NoBlindRetry. The
[inheritance mutation](Inherit.cfg) retains a prefix across generations
and must violate LocalStage. There is no progress assumption, wire parser,
clock model, cryptographic verification or hardware qualification here.

## Simulator acceptance

The [simulator owner](https://github.com/stanimirivanov/fleetiq-simulator/issues/126)
can replay each case independently with virtual time and test trust after
the command peer is available. Use the periodic examples in the
[operation vectors](../vendor/FleetIQ-TCP-v2.0.0-rc.3/vectors/operation.json)
for the configuration shape. Sign fresh attempts for the test session.
Never replay example credentials or send to equipment.

1. Begin at reference 18 with both counters at 699. Follow the shared
   stage steps for 700, then the apply steps for 701 naming stage 700.
2. Run each case's beforeLoss actions. Disconnect(FALSE) drops the
   connection. Disconnect(TRUE) restarts from durable state. Check the
   expected peer counter, empty stage and unknown attempt 701.
3. On socket 2 follow readback with GET 702. Compare the returned settings
   with the fixture's observed value. Original (18), desired (19) and
   third-party (23) are three distinct outcomes. None confirms 701.
4. Only after explicit reapproval of the unchanged original, stage 703 and
   apply 704. Lose its result after activation. Require both 701 and 704
   to remain unknown and clear the previous observation. Also lose the GET
   result separately and require no write. Preserve this evidence through
   rollback and keep the simulator campaign separate from field testing.
