# FleetIQ TCP telemetry threat model 1.0.0

## TL;DR

The [software review](../../contracts/fleetiq-tcp/v2/security-acceptance.json)
covers a private synthetic peer, one administrator and no exporters.
It grants no device, installation or release approval. Keep selection off
until the applicable checks pass. Preserve the existing MQTT and Codec
security profiles and readers independently.

This is the P41 baseline for architecture 1.0.0 (Q112–114, Q121–122,
Q272–303), [rc.3](../../contracts/fleetiq-tcp/v2/README.md) and
[ADR 0187](../adr/0187-fleetiq-tcp-record-custody.md). It specifies
required outcomes, including work still pending in the runtime.

## Data and authority

```mermaid
flowchart LR
    Device[Device and offline queue] -->|mTLS and claimed ID| Host[Socket owner]
    Host -->|bounded bytes| Guest[Untrusted protocol package]
    Guest -->|proposals| Host
    Host -->|fenced transaction| DB[(PostgreSQL)]
    DB -->|committed proof| Host
    Host -->|receipt| Device
    Admin[Administrator] -->|IdP session| API[Operator API]
    API -->|scoped grants| Routes[Commissioning]
    Routes -->|registration and revision| DB
    API -->|authorized history| DB
```

Record channel authentication, registration match, structural validation,
durable outcome and catalogue interpretation independently. None proves
sensor truth. A compromised registered peer can fabricate plausible
measurements. Keep raw CAN, position, diagnostics and identifiers confidential.
Collect only required signals. Never infer command authority from telemetry,
a receipt, an admitted package or a transport switch.

## Mandatory controls

STRIDE codes are S spoofing, T tampering, R repudiation, I information
disclosure, D denial of service and E elevation of privilege. Each row is
a repeatable negative test. Apply the fault to an otherwise valid synthetic
exchange and require the complete outcome. The named role owns both
verification and incident response. Costs describe incremental resources
for the first installation. Residuals stay open until separately accepted.

| ID | Boundary | STRIDE | Fault and required outcome | Owner | Cost | Residual risk |
|---|---|---|---|---|---|---|
| D1 | Device | S E | Try a wrong server name, expired or revoked client certificate and mismatched HELLO in separate runs. Require mutual TLS with verified server and unique registered device before WELCOME. Derive tenant only from registration. Deny each attempt without data access. | Identity admin | Private CA and renewal time | Stolen valid key until revocation |
| D2 | Device | T I | Feed malformed CAN from a valid peer. Validate lengths and IDs before use and never publish invalid values. Inspect an offline queue after power loss using synthetic data. Block physical approval without build-specific queue protection evidence or explicit scoped exposure acceptance. | Device lead | Bench time and storage protection | Removable unencrypted queue and invented samples |
| G1 | Package | T E | Substitute a component or request host imports. Reject digest, world or admission mismatch before activation. Recheck dependencies and image scan on release. Block on failed checks. | Platform maintainer | Existing CI and digest checks | Reviewed dependency may contain defects |
| G2 | Package | D E | Exhaust fuel, memory or output and forge an identity or custody proposal. Bound each turn, validate proposals against original bytes and host authority, reject without side effects. Run without ambient network, files or database handles. | Ingestion maintainer | Per-turn metering | Repeated traps consume CPU |
| S1 | Socket | D | Flood handshakes and oversized frames while another tenant sends valid work. Cap time, concurrent sessions, buffers, queues and tenant rates. Shed excess without custody and verify the other tenant progresses. | Ingestion maintainer | Counters and bounded buffers | Shared link saturation |
| S2 | Socket | S T | Revoke a grant or replace the owner during an in-flight turn. Recheck revision and generation at commit and reply. Fence the loser, close it and withhold stale writes and replies. Repeat with deterministic scheduling and PostgreSQL contention. | Ingestion maintainer | Lock checks per operation | Disconnect delays progress |
| P1 | PostgreSQL | T R | Lose commit confirmation, retry identical bytes and then alter one byte under the same identity. Require fresh durable proof of acceptance or quarantine before receipt, one immutable winner and no repeated effects. Hold unresolved conflicts. | Storage maintainer | Evidence bytes and index writes | Storage outage stalls settlement |
| P2 | PostgreSQL | I E | Attempt cross-tenant read and write with the runtime role and restore a backup in isolation. Require scoped roles, tenant keys, encrypted volumes and backups, separately protected recovery keys and successful authorized restore. | Database admin | Encrypted storage and restore drill | Privileged host compromise |
| C1 | Commissioning | E T | Use an uploader grant to activate, switch tenants or reuse a stale revision. Require independent admission, policy, activation and registration checks under lock. Reject without changing selection. | Route admin | Revision history and locks | Authorized selection mistake |
| C2 | Commissioning | S I | Rotate a synthetic credential and retry the old key after restore. Deny it and require a fresh authorized binding. Keep CA, device and recovery secrets separate, access restricted and absent from reports and logs. | Identity admin | Restricted local secret store and inventory | Loss of recovery material |
| A1 | Operator | S E | Try an expired session, missing MFA, stale authentication and absent confirmation on a sensitive change. Require current IdP MFA, recent authentication, explicit confirmation and a separate grant for each privileged action. Deny each invalid request. | Access admin | Existing IdP and extra prompt | Compromised active session |
| A2 | Operator | I E | Request raw CAN, GPS and diagnostics with interpreted-history access alone or submit a foreign catalogue. Deny each, validate catalogue scope and bounds, and inspect local errors for leaked data. | Access admin | Grant checks and redaction tests | Authorized user can copy data |
| A3 | Operator | E T | Try command dispatch, configuration write, reboot and unsolicited RESULT. Deny all effects even for the administrator. Any future command profile needs separate approval, dedicated signing, freshness and session binding before enablement. | Platform maintainer | Disabled by policy | Future profile requires new review |
| A4 | Operator | R D | With exporters off revoke a session, restart and inspect local evidence. Repeat with unavailable audit storage. Deny unauditable privileged changes and keep access isolated until evidence can be written. | Site admin | Local durable rows and backup | Sole admin can lose access |

## Single-administrator drill

One person may hold multiple roles through separate explicit grants.
Keep a protected offline recovery credential and test access before rotation.
No paid vault, SIEM, second operator or remote exporter is assumed.

1. With exports disabled, record the affected tenant, opaque subject and
   actor references, action, reason, time, grant and route revisions,
   generation, outcome and correlation ID locally. Check failed and
   successful lifecycle transitions after restart. Restrict audit reads,
   protect backups and set audit retention separately from telemetry and
   optional logs. Hold unresolved evidence through expiry. Exclude payloads,
   private keys, tokens and direct device identifiers.
2. Isolate the smallest affected scope. Revoke the device certificate and
   registration or expire the operator session and grants at the IdP and
   platform. Disable the affected selection, fence sockets and stop suspect
   package activation. Keep commands off. For storage uncertainty stop
   receipts. If authority or audit is unavailable, isolate ingress externally
   and record the interruption offline.
3. Recover admin access through the tested IdP recovery path, renew MFA and
   invalidate old sessions. Restore an encrypted copy in isolation if needed.
   Compare restored authority against protected revocation and audit history.
   Reapply denials before reconnecting. If history is uncertain keep the
   scope disabled. Reconcile pending work against original bytes and durable
   outcomes. Never rewind generation or fabricate missing proof.
4. Rotate exposed material, verify the approved package and re-commission
   at a fresh revision. Repeat D1, S2, P1, C2 and A4, including old credential
   denial, one authorized retry and local evidence after restart. Record the
   decision and restore only the tested scope. On failure disable selection
   again and preserve history. Report suspected compromise privately through
   the [security policy](../../SECURITY.md).

## Evidence rules

Run `cargo test --manifest-path harness/Cargo.toml --locked --test fleetiq_tcp_contract security`.
The harness checks completeness and scope. The report pins the implementation
under review. Each ID references its test and owner above. Supporting Rust
tests run in the workspace acceptance suite and cover only parts of a row.
A walkthrough predicts the required response. Neither evidence type closes
a control. The synthetic review format cannot approve physical trust or
accept risk.

For a new profile or a change to a boundary, implementation, credential,
device build, enabled capability or customer requirement, version the model
and record together. Preserve previous results. Require scoped evidence,
actual outcome, environment, reviewer, residual decision and retest trigger
before any separate qualification. The device lead owns physical testing
and the installation owner verifies at-rest protection and recovery.
