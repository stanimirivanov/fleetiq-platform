# Dependency rules

## TL;DR

- Run `cargo xtask architecture` after changing a Cargo manifest.
- Every workspace package and direct dependency has an explicit owner and kind.
- Reject nonmember path dependencies; all members inherit workspace lints.
- Normal, development, and build dependencies are checked separately.
- Semantic policy owns its read ports; PostgreSQL adapts them without a
  policy-to-application dependency.
- Access policy owns authentication, authorization, and evidence; adapters
  implement its narrow ports directly.

## Crate roles

| Package | Role | Responsibility |
|:--|:--|:--|
| `fleetiq-domain` | Domain | Product vocabulary, invariants, and state transitions |
| `fleetiq-telemetry` | Contract | Protocol-neutral telemetry facts |
| `fleetiq-protocol-sdk` | Contract | Values shared by protocol packages and the trusted host |
| `fleetiq-live` | Contract | Revisioned snapshot, delta, cursor, and resnapshot contracts |
| `fleetiq-analytics` | Policy | Calculator contracts and deterministic analytics policy |
| `fleetiq-access` | Policy | Authentication, action vocabulary, authorization, and evidence |
| `fleetiq-semantics` | Policy | Temporal semantic attribution |
| `fleetiq-protocol-host` | Policy | Trusted framing, state, reply, and processing decisions |
| `fleetiq-identity` | Application | Actor, external-identity, grant, tenant, and bootstrap use cases and consumed ports |
| `fleetiq-metadata` | Application | Asset graph use cases and consumer-owned persistence ports |
| `fleetiq-ingestion` | Application | Durable ingestion orchestration and consumer-owned persistence ports |
| `fleetiq-history` | Application | Durable semantic work, exact observation processing and semantic history append/read ports |
| `fleetiq-projection` | Application | Current-property policy, typed snapshots and atomic maintenance/read ports |
| `fleetiq-archive` | Adapter | Bounded exact property-history Parquet segments and immutable object I/O; no retention authority |
| `fleetiq-postgres` | Adapter | SQLx implementations of persistence and policy ports |
| `fleetiq-protocol-wasm` | Adapter | Wasmtime component admission and invocation |
| `fleetiq-server` | Composition root | Process configuration, inbound HTTP, and concrete wiring |
| `fleetiq-mqtt` | Adapter | Private MQTT 5 subscriber, single-owner checkpoint and live responses |
| `fleetiq-canrover` | Adapter | Import-free FMS boot guest and native wire evidence checks |
| `fleetiq-mqtt-gateway` | Adapter | Import-free synthetic gateway v1 payload decoder |
| `fleetiq-teltonika` | Adapter | Bounded vendor wire parser and import-free Teltonika guest |
| `fleetiq-tcp` | Adapter | Import-free rc.3 packet and record identity proposals |
| `fleetiq-custom-protocol-example` | Tooling | Import-free, source-built custom protocol guest and authoring example |
| `fleetiq-postgres-test-support` | Tooling | Local SQLx fixture timing, consumed only by PostgreSQL and server development dependencies |
| `fleetiq-test-support` | Tooling | Shared Hegel settings, consumed only through development dependencies |
| `fleetiq-xtask` | Tooling | Repository checks that do not enter production binaries |

These roles describe the current workspace. Capability crates own their
contracts and use cases directly while one backend process composes them.

## Enforced policy

The [internal policy](../../harness/xtask/src/architecture/policy.rs) records exact
edges between workspace members. The [external policy](../../harness/xtask/src/architecture/external_dependencies/policy.rs)
records every member's approved direct third-party packages by canonical name
and normal, development, or build kind, including an explicit empty list when
none are needed. `cargo xtask architecture` reads Cargo's normalized metadata.
It rejects:

- a new workspace package without a role and dependency policy;
- a policy entry whose package was removed;
- a direct internal or external dependency absent from its exact allowlist;
- duplicate, invalid, or stale rules after a dependency is removed;
- any direct path dependency outside the selected workspace members;
- root manifest/config source overrides that bypass declared ownership;
- a cycle in the production internal dependency policy; and
- a member without `[lints] workspace = true`, including local replacements,
  unreadable manifests, and malformed TOML.

Optional and target-specific declarations are included even when inactive on
this host. Cargo's canonical names identify renamed external dependencies;
workspace paths identify internal packages. A registry package with the same
name as a workspace member is still external. Approval of a registry dependency
never authorizes replacing it with an excluded helper or vendored path. Add a
local helper as a classified workspace member, or first propose a separate
reviewed decision and narrow sensor change.

Declaration-only metadata does not expose resolved `[patch]` substitutions.
The sensor therefore also rejects nonempty root manifest `[patch]`/`[replace]`
and root `.cargo/config.toml` or legacy `.cargo/config` `paths`, `[patch]`, and
`[source]` replacement settings. An override requires a separately reviewed
policy and sensor change; there are no approved overrides today. These guards
cover repository-root inputs, not parent/user Cargo configuration, environment,
or command-line overrides. Run the documented gates from the repository root
with trusted tool configuration; Cargo metadata also runs from that root.

## Third-party ownership and lint inheritance

Owning a dependency means that the package's current responsibility needs it.
For example, `bigdecimal` implements domain value arithmetic; SQLx belongs to
PostgreSQL persistence and server wiring, Wasmtime to the protocol adapter, and
HTTP/OIDC libraries to the server. Inner application crates use Tokio only in
tests today. These examples explain current policy; they do not grant every
crate with the same role the same dependencies.

A development allowance does not authorize normal or build use. Multiple target
or feature declarations of the same owning package, dependency, and kind form
one ownership edge. Version and feature changes keep that edge but still need
dependency review. Ownership approval does not approve a source, version,
license, or advisory exception. `cargo deny check` owns those supply-chain
questions, and `cargo machete` checks suspected unused declarations.

Every member must inherit the root Rust, Clippy, and rustdoc configuration:

```toml
[lints]
workspace = true
```

Package-local replacement lint tables are rejected. Narrow source-level lint
exceptions still need a recorded reason under the engineering standards. The
sensor guarantees inheritance; it does not prove that the workspace lint values
or source-level exceptions are sufficient. Cargo validates complete manifest
semantics; the maintained TOML parser reads the lint and source-override
declarations omitted from Cargo metadata. See [ADR 0096](../adr/0096-enforce-external-dependency-ownership-and-lint-inheritance.md).

The architecture check also validates the exact locked OIDC/RSA packages and
consumer edge for the approved verification-only advisory exception, including
prereleases and inactive targets. Its [dependency review](../development/plans/browser-identity-dependency-review.md)
records the approved scope and removal conditions. The supply-chain ban policy
provides an additional direct-consumer guard.

Exact dependency review supplements the directional model:

- domain and contract crates do not import application or infrastructure;
- application code owns use cases and the ports they consume;
- policy crates own deterministic semantic, analytics, and protocol decisions;
- adapters implement inward ports and translate external representations; and
- the composition root selects concrete implementations.

The checker covers crate dependencies. The engineering standards continue to
govern module responsibility, source organization, public APIs, and file-size
review.

## Semantic read-port direction

The semantic resolver owns its bitemporal snapshot query and narrow binding
and property-definition read ports. PostgreSQL implements those ports directly.
`fleetiq-metadata` consumes and re-exports the policy-owned snapshot query
for metadata callers. The architecture checker rejects policy-to-application
dependency edges. This implements the removal required by ADR 0066; see
[ADR 0069](../adr/0069-own-semantic-read-ports-in-policy.md).

## Access boundary direction

`fleetiq-access` owns identity resolution, credential-authenticator and
authorization-policy ports alongside their evidence types. It depends only on
domain values. PostgreSQL implements the resolver and exact access-policy
ports directly. Identity and metadata use cases consume access evidence from
the defining crate. The architecture checker rejects an access-to-application
dependency. See [ADR 0070](../adr/0070-extract-access-policy-boundary.md).

Tenant use cases require action-typed evidence issued from the access-policy
decision. A read grant cannot enter a metadata write or access-administration
method, while the persisted action vocabulary remains closed. See
[ADR 0071](../adr/0071-type-tenant-authorization-evidence.md).

Platform administration likewise requires action-typed evidence issued by
the platform policy decision. Identity, grant, tenant provisioning, and tenant
lifecycle authority are distinct types; see
[ADR 0072](../adr/0072-type-platform-authorization-evidence.md).

## Identity application boundary

`fleetiq-identity` owns actor, external-identity, platform and tenant grant,
tenant lifecycle, provisioning, audit, and bootstrap use cases and their
consumer-owned ports. It depends on access policy and domain values, not on
a database adapter. PostgreSQL implements its ports directly, and the server
composes bootstrap directly. See
[ADR 0073](../adr/0073-extract-identity-application-capability.md).

## Metadata application boundary

`fleetiq-metadata` owns authorized asset, definition, device, relationship,
and signal-binding operations and the repository ports those use cases consume.
PostgreSQL implements these ports directly. Semantic policy retains its own
narrow read ports for resolution; metadata re-exports its snapshot query
for metadata callers. See
[ADR 0074](../adr/0074-extract-asset-graph-application-capability.md).

## Ingestion application boundary

`fleetiq-ingestion` owns accepted-message and decoded-result append ports,
protocol-package catalogue ports, and the orchestration that preserves pending
work across failed durable writes. It consumes protocol-host policy and
protocol-neutral contracts without depending on PostgreSQL or unrelated
application capabilities. PostgreSQL and its integration tests import the
ingestion ports directly. See
[ADR 0075](../adr/0075-extract-ingestion-application-capability.md).

## Live projection contract boundary

`fleetiq-live` owns transport-independent snapshot, delta, revision-cursor,
and resnapshot types. It has no workspace dependencies. A later projection
runtime can depend on this defining crate without taking on unrelated
application capabilities. See [ADR 0076](../adr/0076-extract-live-projection-contracts.md),
which refines only the crate placement in ADR 0008.

## Direct capability imports

The flat application compatibility facade has been removed. Callers import
access evidence, identity use cases, metadata ports, ingestion orchestration,
and live contracts from their defining crates. The exact dependency policy
rejects reintroducing an unclassified broad package. See
[ADR 0078](../adr/0078-retire-application-compatibility-facade.md).

## PostgreSQL adapter organization

`fleetiq-postgres` keeps one database and migration chain, but its private
`access`, `identity`, `metadata`, and `ingestion` modules mirror the ports they
implement. The crate root preserves the public adapter API. A private action
codec owns persisted platform and tenant action names for policy, command,
audit, and catalogue paths; decoders retain the exact source-column context
on corruption. See [ADR 0077](../adr/0077-organize-postgres-adapters-by-capability.md).

## Protocol fixture toolchain

The architecture check also compares exact pinned development requirements for
`wit-parser` and `wit-component` in `fleetiq-protocol-wasm`. Their fixture
helpers pass parser values into the encoder, so different releases cannot share
those Rust types. The complete fixture suite remains the compatibility check
for the associated `wat` compiler. See the
[dependency management guide](../development/dependency-management.md).

Linux nightly verification and the Unix template pilot in `fleetiq-xtask` use
Bytecode Alliance's
`rustix` 1.1.6 (MIT or Apache-2.0, optionally with LLVM exception) with
`std`, `fs` and `process`. Safe directory-relative operations prevent
redirected writes and process-group signals bound timed-out descendants.
The standard library alone lacks these operations. The independent harness
lockfile and supply-chain gate cover updates and advisories. Remove this edge
when safe standard APIs cover both operations or both consumers retire.

## SQLx fixture measurements

The unpublished [fixture helper](../../crates/postgres-test-support/src/lib.rs)
keeps the SQLx test lifecycle in one place without importing the harness or
linking database support into property tests. The two integration suites supply
their own migrator and scenarios. The helper reuses locked SQLx 0.9.1
(MIT or Apache-2.0) with the workspace PostgreSQL, migration, macros,
BigDecimal, Tokio runtime and Rustls features, and Tokio 1.54.2 (MIT) with
`rt` and `time`. Both follow the existing workspace update and supply-chain
checks. Review SQLx test internals on upgrades. Retiring both
[measurement commands](../development/postgres-fixture-costs.md#fixture-phases)
removes the helper, two development edges and corresponding policy entries.

The Unix template pilot shares the application's `indoc` 2.0.8 pin with
default features disabled. It keeps runtime SQL in the
[checked multiline format](../development/harness.md#sql-formatting)
without splitting statements across calls. Remove this harness edge when
the pilot or the multiline requirement retires. Both `indoc` and its
build dependency `rustversion` 1.0.23 use MIT or Apache-2.0 licensing.
The crates.io index records releases of [indoc 2.0.9](https://crates.io/crates/indoc/2.0.9)
in December 2026 and [rustversion 1.0.23](https://crates.io/crates/rustversion/1.0.23)
in July 2026. Neither package had an advisory in the RustSec snapshot below.

On Unix, the template pilot in `fleetiq-xtask` uses `signal-hook` 0.3.18
(MIT or Apache-2.0, default features disabled) to record SIGINT and SIGTERM
in an atomic flag. The standard library lacks safe signal registration.
The supervisor can finish a pending CREATE and clean up its databases
without executing database operations in the signal handler. The harness
lockfile and supply-chain checks cover this edge and its transitive
`signal-hook-registry` 1.4.8 (MIT or Apache-2.0). Both projects have
subsequent releases in the crates.io index, [0.4.6](https://crates.io/crates/signal-hook/0.4.6)
and [1.4.9](https://crates.io/crates/signal-hook-registry/1.4.9) respectively.
The pilot uses the older 0.3 line, so review compatibility before upgrading.
The [RustSec snapshot of 2026-12-17](https://github.com/RustSec/advisory-db/tree/79da0be5562ad9d0ef2455b2ec0144c376375db4/crates)
listed no advisories for either package. Remove the edge when the pilot
retires or equivalent safe standard APIs are available.

The FizzBee verifier in `fleetiq-xtask` directly uses the already locked
serde 1.0.230 (`std` and `derive`, MIT or Apache-2.0) to inspect object members before
serde_json maps discard duplicate keys. The crates.io index records its
release on 2026-12-08. The RustSec snapshot above lists no serde advisory.
Remove this direct edge if serde_json supports rejecting duplicate keys
recursively during value decoding.

Hosted Rust measurements in `fleetiq-xtask` use serde derives for the
GitHub metadata subset, time 0.3.55 (`parsing` only) for RFC 3339 timestamps,
and regex 1.13.2 (`std` only) for fixed Cargo, Nextest and cache patterns.
Both additional crates use MIT or Apache-2.0 licensing. The RustSec
snapshot above lists no applicable vulnerability or maintenance warning
for these versions. The standard library lacks RFC 3339 parsing, and
maintaining a custom timestamp parser or invoking JavaScript for matching
would complicate this read-only command. Remove these edges when hosted
measurement retires or structured timing data replaces the logs.

## Changing dependencies

When a task changes a manifest:

1. identify the capability and role that require the dependency;
2. confirm the dependency points toward stable domain or policy meaning, or is
   confined to an adapter, composition root, test, or repository tool;
3. update the exact internal or external policy in the same pull request, using
   the canonical Cargo package name and precise dependency kind; remove stale
   rules when removing a dependency, and preserve workspace lint inheritance;
4. record third-party features, license, maintenance and security status,
   alternatives, and exit path when applicable; and
5. run `cargo xtask architecture` and the complete quality gate; when changing
   the sensor or its policy model, also run `cargo test --manifest-path harness/Cargo.toml --locked`.

A temporary exception requires an accepted decision, an owner, a reason, a
concrete removal task and review trigger, and a diagnostic that remains visible
on successful checks. Nonmember paths have no exception mechanism today; adding
one requires a separately reviewed decision and tested sensor change. An
exception is not a general permission for other dependencies between the same
roles.

## Related decisions

- [Capability dependency enforcement](../adr/0066-enforce-capability-dependency-policy.md)
- [External ownership and lint inheritance](../adr/0096-enforce-external-dependency-ownership-and-lint-inheritance.md)
- [Explicit semantic resolution](../adr/0003-explicit-semantic-resolution.md)
- [Semantic read-port ownership](../adr/0069-own-semantic-read-ports-in-policy.md)
- [Access policy ownership](../adr/0070-extract-access-policy-boundary.md)
- [Action-typed tenant evidence](../adr/0071-type-tenant-authorization-evidence.md)
- [Action-typed platform evidence](../adr/0072-type-platform-authorization-evidence.md)
- [Identity application capability](../adr/0073-extract-identity-application-capability.md)
- [Metadata application capability](../adr/0074-extract-asset-graph-application-capability.md)
- [Ingestion application capability](../adr/0075-extract-ingestion-application-capability.md)
- [Live projection contract ownership](../adr/0076-extract-live-projection-contracts.md)
- [PostgreSQL adapter organization](../adr/0077-organize-postgres-adapters-by-capability.md)
- [Application facade retirement](../adr/0078-retire-application-compatibility-facade.md)
- [Single backend composition root](../adr/0041-establish-single-backend-composition-root.md)

## Generated guest ABI boundary

Owner-approved issue #315 changes workspace unsafe policy from forbid to deny
solely to permit wit-bindgen's generated canonical ABI exports. Handwritten Rust
remains denied. The two existing fixed out-of-line bindings modules are
`examples/custom-protocol/src/component/bindings.rs` and
`packages/teltonika/src/component/bindings.rs` (issue #321).
[Proposed ADR 0169](../adr/0169-isolate-synthetic-gateway-exports.md) adds only
`packages/mqtt-gateway/src/component/bindings.rs`, subject to owner review.
[Proposed ADR 0171](../adr/0171-validate-canrover-boot-evidence.md) covers
only `crates/canrover/src/component/bindings.rs` under the same review.
[ADR 0187](../adr/0187-fleetiq-tcp-record-custody.md) isolates the record reader.
Only `packages/fleetiq-tcp/src/component/bindings.rs` can generate its
`record-v1` exports. It reuses the pinned wasm32-only `wit-bindgen` with
the same features and no new third-party dependencies.

`cargo xtask architecture` parses Rust attributes with Syn and rejects other
allow/expect/cfg_attr allowances. The generated file must contain only the
reviewed generator and export invocations, preventing handwritten unsafe from
entering the exception. No allowlist permits runtime/application unsafe code.

Those generated modules allow `clippy::same_length_and_capacity` because
canonical ABI allocations have capacity equal to length. They also allow
`clippy::mem_forget` because the pinned WIT generator uses `mem::forget` to
transfer ownership of buffers to the canonical ABI without dropping them first.
The sensor requires the exact attribute and rejects extra allowances there.
The [repository policy owner](../../.github/CODEOWNERS) reviews this allowance
when the pinned `wit-bindgen` version changes.
Handwritten code keeps the full Clippy policy.

Protocol artifact admission adds ingestion-to-access evidence and pure SHA-256
validation, server-to-ingestion/telemetry composition and Linux-only rlimit in
the Wasm adapter worker. The server does not link Wasmtime; it supervises the
reviewed sibling executable. See [ADR 0112](../adr/0112-store-and-isolate-protocol-admission.md).

Protocol routing promotes postgres-to-protocol-sdk from development to normal
ownership: its ingestion port consumes the bounded, redacted device identity
claim. No Wasmtime dependency enters server or postgres; no new library is added.

Stateful replay adds server-to-protocol-sdk for the private process envelope.
The SDK uses existing workspace serde (derive/std) for closed DTOs and SHA-256
for the versioned execution identity. The supervised process boundary owns
production JSON encoding. The SDK uses workspace serde_json only in development
to verify the private envelopes through its external conversion tests. These are
existing audited library families, with no new resolver versions.
The ingestion policy still has no database/process/Wasmtime dependency, and the
server still does not link the Wasm adapter. JSON is confined to the supervised
child boundary; native domain constructors validate its decoded values. See
[ADR 0115](../adr/0115-persist-fenced-stateful-protocol-replay.md).

## Protected property history reads

`fleetiq-history` consumes `fleetiq-access` for typed `ReadTelemetry` evidence
at its service boundary. Its read ports remain transport/storage independent.
The composition root also consumes semantic interpretation identities for the
HTTP token codec; PostgreSQL retains set-based row mapping. These are explicit
normal internal edges in the architecture inventory, with no new external
package or policy exception. See [ADR 0119](../adr/0119-expose-bounded-property-history.md).

## Current property projection

`fleetiq-projection` is an application capability consuming access evidence, domain
values, immutable history, semantic interpretation identities and live snapshot
contracts. PostgreSQL and the server consume its narrow read/maintenance ports.
It has no direct external dependencies; `fleetiq-live` remains a contract crate.
The shared immutable history row mapper stays private to the PostgreSQL adapter.
See [ADR 0121](../adr/0121-materialize-durable-current-property-state.md).


## Current-property live delivery

The server owns the explicit normal futures-util dependency for pull-driven SSE
unfolding. Its version is already locked; it does not enter domain, live-contract
or projection policy crates. Projection owns pure coalesced continuity policy
using its existing dependencies and read port. No persistence edge, grant
exception, detached producer or new broker is added. See
[ADR 0122](../adr/0122-deliver-authorized-property-state-over-sse.md).

## Fleet location evidence

Projection policy directly consumes the telemetry contract's source-quality
vocabulary while validating coordinate grouping and precision. This adds one
explicit inward `fleetiq-projection -> fleetiq-telemetry` edge, with no external
library or transport dependency. Metadata/history reconstruction and set-based
query ownership remain in PostgreSQL; see [ADR 0123](../adr/0123-expose-observed-fleet-locations-and-coverage.md).

## Alert notification transport

The server directly owns reqwest 0.12.28 (Rustls TLS only) and time 0.3.55 (std and
formatting only) for the fixed outbound Alertmanager adapter and UTC RFC3339
conversion. Both were already locked/transitively present; no resolver versions
or new packages are added. Licenses are MIT OR Apache-2.0; their declared MSRVs
1.64 and 1.88 fit the pinned 1.100.1 compiler. Native delivery snapshots stay in
analytics and fencing stays in PostgreSQL; neither depends on HTTP or the router.
See [ADR 0134](../adr/0134-deliver-durable-alert-notifications.md). New direct
ownership does not waive current advisory or license verification.

## MQTT gateway subscriber

Only `fleetiq-mqtt` owns the normal `rumqttc-v5-next` 0.35.0 edge.
The [qualification record](../development/mqtt-client-qualification.md)
covers its Apache-2.0 license, release, advisory snapshot, Rustls ring-only
feature choice and rejected alternatives. Recheck both locks on upgrades.
The harness keeps its separate development edge. Neither the guest nor an
inner crate receives a broker dependency. The server composes this adapter
and the existing protocol-host validation policy without linking Wasmtime.

The adapter reuses workspace Tokio (runtime, macros, sync, time) and getrandom
for bounded reconnect jitter. Its loopback tests additionally own Tokio net
and I/O helpers, rcgen and tokio-rustls with the same ring features and pins
as server TLS fixtures. These existing MIT or Apache-2.0 families follow
the workspace security gate. Removing MQTT ingestion removes the composition
edges, adapter, its policy entries and unused lock records. Requalify the
wire behavior and replay fingerprint on any replacement.

[Recovery schedules](../development/mqtt-recovery.md) add only development
edges from this adapter. They reuse the [pinned Hegel engine](../development/model-based-testing-research.md#strict-domain-text-hegel-pilot-652),
shared `fleetiq-test-support` settings and Tokio's test clock. The client
requires a Flume sender for direct observation of manual ACK and publication
requests. The normal builder hides that channel. Pin the already locked
crates.io `flume` 0.12.0 (MIT or Apache-2.0) without default features.
It declares no MSRV and builds with the pinned compiler. Review it with
rumqttc upgrades and the ordinary advisory gates. Removing these tests
removes these edges and their exact policy entries. No new package, version
or runtime feature is required. The lockfile still changes replay identity.

## CANRover boot adapter

The Wasm build uses the same crates.io `wit-bindgen` 0.64.1 with macros
and realloc (MIT or Apache-2.0, also available with LLVM exception).
The native build uses the protocol SDK and existing `sha2` 0.11.3
(MIT or Apache-2.0, Rust 1.88) to verify the exact input and artifact.
Only development uses shared test settings and `hegeltest` 0.54.7
(MIT, Rust 1.86). All three keep default features off. The pinned Rust
toolchain builds the generator, which declares no MSRV. The registry
records releases of [wit-bindgen](https://crates.io/crates/wit-bindgen/0.64.1)
on 11 December 2026 and [sha2](https://crates.io/crates/sha2/0.11.3) on
30 November 2026. Reuse these maintained implementations to avoid
handwritten ABI and hash code. The [Hegel review](../development/model-based-testing-research.md#strict-domain-text-hegel-pilot-652)
covers its beta status and engine. Generated cases supplement fixed
examples without introducing a second property framework. No new
external version or feature enters the lock. Check both workspaces for
current advisories on each change and review generated glue on upgrades.

The Wasm adapter consumes this crate only in tests. The server composition
root uses the native verifier and deterministic receipt encoder for the
[opt-in boot subscriber](../adr/0172-commit-canrover-boot-events.md). This
one normal workspace edge adds no external packages or features. The
server still invokes the admitted component through its isolated child.
No host dependency enters the guest. Using a generic value decoder would
lose original pair boundaries. Removing the profile removes the member,
server and test edges, precise policy entries and generated
module allowance. Follow the [replay upgrade procedure](../operations/protocol-replay.md#upgrades-and-compatibility)
on adoption and rollback because the application lockfile changes.

## Private history listener

The server owns normal edges to the existing crates.io versions of
tokio-rustls 0.26.6 (MIT OR Apache-2.0, Rust 1.71) and ring 0.17.14
(Apache-2.0 AND ISC, Rust 1.66). Use the existing workspace Rustls ring
provider and restrict this listener to TLS 1.3 with client authentication.
A shared browser listener would extend its trust surface. Ring's HMAC
authenticates complete, scoped page positions without server-side cursor
storage. The native public position alone can be edited. No new package
version or inner dependency is introduced. Keep both under the advisory
and license gates. Removing this listener removes the direct ring edge
and restores tokio-rustls to server test use only.
