# Dependency management and supply-chain checks

## TL;DR

- `cargo xtask architecture` checks direct dependency ownership and inherited
  workspace lints before supply-chain review; it rejects nonmember paths.
- Both locked Cargo workspaces must pass the canonical supply-chain group
  before handoff. It runs `cargo-deny` and `cargo-machete`.
- `deny.toml` rejects known vulnerabilities, unapproved licenses and sources,
  yanked packages, and unused or inconsistent workspace dependency declarations.
- The tools are pinned to `cargo-deny` 0.20.2 and `cargo-machete` 0.9.2.
  The deny checks need network access to crates.io and RustSec.
- OpenAPI verification requires the inventoried Node.js 24 major and pins pnpm and Redocly CLI in `package.json`
  and `pnpm-lock.yaml`; its separate CI job checks the contract bundle.
- Secret protection uses checksum-verified Gitleaks 8.30.1; its exact version
  and exception policy are maintained with the [protection guide](harness-protection.md).
- Dependabot proposes weekly Cargo, npm, GitHub Actions, and container updates.
  Review and verify each proposal; an automated update is not an approval.

## Run the checks

Install the same CLI versions used by CI with the pinned Rust toolchain:

```bash
cargo install cargo-deny --version 0.20.2 --locked
cargo install cargo-machete --version 0.9.2 --locked
```

From the workspace root, run:

```bash
cargo xtask verify --group supply-chain
```

`cargo-deny` checks the complete locked dependency graph against `deny.toml`.
The runner uses fresh Cargo homes to load the registry index and current RustSec
advisory database. If a prerequisite prevents the command from starting, record
**not run**. If the started command cannot load registry or advisory data, record
**failed** with the operational blocker and incomplete
review; that status is neither a passing review nor proof of a vulnerability.
Rerun when advisory data is available. The
[verification runner](verification.md) preserves these statuses. CI runs the
same supply-chain group in a separate `Supply-chain policy` job after the
repository and architecture checks.

`cargo-machete` is a fast heuristic for unused direct dependencies. Its
metadata mode resolves renamed packages and target-specific declarations, but
it cannot prove that every dependency is used or unused. Investigate each
finding against source, tests, generated code, and build scripts. If a real
usage is invisible to the tool, add a narrow `package.metadata.cargo-machete`
exception beside the affected manifest with a reason. Do not use `--fix` in CI.

## Policy and exceptions

The platform executable-registration sensor uses `yaml-rust2` in xtask to
parse GitHub's inline command definitions, including quoted keys and flow
mappings. The dependency is version-locked with default encoding support
disabled and licensed MIT OR Apache-2.0. xtask reuses the workspace's
`sha2` dependency to identify inline commands without printing their bodies.
Both dependencies belong to the repository tooling. A future replacement
needs to preserve exact command identity and the workflow parser fixtures.

`deny.toml` permits only the listed SPDX license choices and the crates.io
registry. It rejects unknown Git and registry sources. The license check
includes build and development dependencies because their code runs in build,
test, and CI environments. Unpublished FleetIQ crates are excluded from this
third-party license policy. Duplicate transitive versions are warnings for
review; they can be required by unrelated upstream version constraints.
Duplicate external workspace dependency declarations and unused workspace
declarations are errors. `cargo xtask architecture` independently checks exact
owning packages and normal, development, or build kinds for both internal and
third-party dependencies. It rejects nonmember paths, root source overrides,
and missing workspace lint inheritance. See the canonical [dependency rules](../architecture/dependency-rules.md)
for policy updates; approval of ownership never approves a supply-chain source
or advisory exception.

Do not suppress a new advisory or widen the license/source allowlist merely to
make the gate green. Record the affected package, advisory or license, actual
usage path, available upgrade or replacement, exposure, owner, and removal
condition in the dependency PR. Any temporary exception must be exact and
documented next to the `deny.toml` entry. A vulnerability in reachable runtime
code should be resolved before merge unless an explicit security decision says
otherwise.

When adding or updating a dependency, use the [PR template](../../.github/PULL_REQUEST_TEMPLATE.md)
to explain the capability it supplies, layer that owns it, alternatives,
features, MSRV, license and source, maintenance and security status, graph
change, and exit path. Keep runtime features narrow and verify the full Rust
gate after changing the lockfile.

## Update proposals

[Dependabot](../../.github/dependabot.yml) checks Cargo and npm manifests and the
lockfiles, GitHub Actions, and the local Docker inputs weekly. It limits open
version-update PRs so security work and capability changes remain reviewable.
Each update follows the normal PR gate and must preserve architecture
boundaries and protocol fixture compatibility.


### Rust toolchain and builder updates

A Rust builder-image update must be coordinated with `rust-toolchain.toml`,
workspace `rust-version`, the verification catalogue, current development
instructions, and regenerated CI. Keep the immutable image digest and compiler
version consistent; do not bypass the producer-policy check to accept an isolated
image update. Historical qualification records retain the compiler actually used.

Run the xtask sensor tests, producer-policy fixtures, CI consistency check and
Rust verification with the new compiler. Producer-test mutations derive their
baseline from the canonical pin and must change the Dockerfile before asserting
rejection, so a version bump cannot turn a negative fixture into a no-op.

### GitHub Actions updates

Action major tags live only in the workflow. The template has no duplicate
version list to maintain, and minor and patch releases do not require workflow
edits. Review major-version changes and runtime compatibility, then run the
applicable checks. See the canonical
[CI resilience rules](verification.md#ci-resilience-rules) for tag validation,
structural regeneration, tooling isolation, and cache policy.

### Wasmtime security patch qualification

The protocol adapter retains the same Wasmtime features and owning layer, with
minimum version 49.0.5 and coordinated Cranelift 0.136.5/internal runtime patches.
This fixes the three advisories published on 29 October 2026:

- [GHSA-3982-jqvv-277m](https://github.com/bytecodealliance/wasmtime/security/advisories/GHSA-3982-jqvv-277m): insufficient typed-function checks for i31/nullref.
- [GHSA-qw58-7h65-crq2](https://github.com/bytecodealliance/wasmtime/security/advisories/GHSA-qw58-7h65-crq2): cross-engine struct/supertype confusion.
- [GHSA-6fr9-xmw9-5352](https://github.com/bytecodealliance/wasmtime/security/advisories/GHSA-6fr9-xmw9-5352): uncharged memory for borrowed component resources.

The [49.0.5 release](https://github.com/bytecodealliance/wasmtime/releases/tag/v49.0.5)
also retains the earlier 49.0.4 fixes for RUSTSEC-2026-0378/0379. The owner remains
`fleetiq-protocol-wasm`; alternatives are affected 49.0.4 or a broader major-version
migration, so this is the narrow compatible patch. Features remain `anyhow`,
`component-model`, `cranelift`, `runtime` and `std`, with defaults disabled. Upstream
MSRV is 1.96.0, within the pinned project compiler 1.100.1; license remains
`Apache-2.0 WITH LLVM-exception` from crates.io. The maintained upstream patch
updates 27 existing package versions, adding/removing no package names.

No WASI/network capability, new direct dependency, advisory exception or policy
weakening is added. Existing protocol admission, fuel, memory, deadline,
cancellation and cleanup tests qualify the patch, followed by the full workspace
gate and authoritative supply-chain group. Future advisories still fail cargo-deny.
Rollback must use a qualified patched successor, never restore the vulnerable runtime.

The protocol component fixture parser and encoder (`wit-parser` and
`wit-component`) must pin the same exact wasm-tools release. The repository
architecture check enforces that requirement, and Dependabot groups their
updates with the `wat` fixture compiler for joint review. The parser's
`std` feature enables the in-memory `Resolve::push_str` fixture helper.
`wat` may use a neighboring wasm-tools release only when the complete
`fleetiq-protocol-wasm` fixture suite passes and the resolved `wasmparser`
and `wasm-encoder` versions have been reviewed. These dependencies build test
fixtures; they do not change the production protocol package contract.

## Secret detector tooling

Gitleaks is an external development tool rather than a Rust production library.
`node scripts/install-gitleaks.mjs` installs official 8.30.1 archives after
verifying reviewed platform-specific SHA-256 digests. The Rust wrapper rejects
other versions; update both pins together in a dedicated reviewed change and
run `cargo xtask secrets --fixtures` plus the current/base-qualified scan.
The upstream project is feature-complete and maintains fixes; a reviewed pin
still requires monitoring releases and maintenance status.

The wrapper uses the existing maintained TOML parser to validate exact scanner
policy and the existing workspace serde_json dependency to parse detector
reports safely. serde_json gains only a direct xtask tooling ownership edge;
the lockfile adds no package version or production edge. Neither parser is
reimplemented. Exact nonproduction scanner exceptions and missing-tool handling
are defined in [harness protection](harness-protection.md), separately from
RustSec advisory exceptions.

## Browser identity dependencies

The OIDC boundary uses openidconnect for protocol and ID-token verification,
reqwest/rustls through its supported HTTP adapter, cookie for parsing and cookie
attributes, OS getrandom for opaque credentials, and the existing SHA-256
implementation for credential lookup digests. It does not implement JWT crypto
or an identity provider. Version-scoped TLS license entries and the approved
verification-only RSA advisory assessment are documented in
[the dependency review](plans/browser-identity-dependency-review.md).

The approved RSA exception is enforced by cargo-deny's supported wrapper/version
bans and the architecture check's exact lockfile sensor, including prereleases
and package sources. Keep both guards with the exception. The harness uses the
maintained TOML parser; no parser or crypto dependency enters the domain crates.


### Certificate verification security patches

D06 publication qualification found RUSTSEC-2026-0382 and RUSTSEC-2026-0381 in
the previously locked provider HTTPS verification path. The lockfile selects
`rustls-webpki` 0.103.16 and `webpki-roots` 1.0.10 to reject distrusted emSign
intermediates/remove their affected public trust anchor. See the upstream
[webpki change](https://github.com/rustls/webpki/pull/546) and
[root inventory change](https://github.com/rustls/webpki-roots/pull/133).
Keep the existing OIDC transport ownership, features and additional-CA contract;
no direct dependency, source exception or advisory waiver is added.

The existing exact-version ISC and CDLA-Permissive-2.0 license selectors move
only to these patched versions. Comparing the published crate `LICENSE` files
confirmed byte-identical terms for each old/new pair:

| Package pair | LICENSE SHA-256 (both versions) |
| --- | --- |
| rustls-webpki 0.103.15 / 0.103.16 | `5b698ca13897be3afdb7174256fa1574f8c6892b8bea1a66dd6469d3fe27885a` |
| webpki-roots 1.0.9 / 1.0.10 | `e271993808fec50ab29350b39539cdec611a9103f827e0aa26d61da70e2d33f8` |

The old selectors are removed; the global license allowlist and every advisory
exception remain unchanged. Requalify the actual dependency graph with
cargo-deny and the full Rust/PostgreSQL gate; do not roll back to a vulnerable
trust store to work around provider certificate problems.

## M06 archive dependency review

Archive maintainers own exact parquet 60.3.0 (Apache-2.0, MSRV 1.88), with default
features disabled. It supplies interoperable bounded segment writing and metadata
reading. Version 60.3 adds arrow-bit-utils 60.3.0 (Apache-2.0, MSRV 1.88)
and drops its direct chrono dependency. No Arrow engine, cloud transport
or compression backend is enabled.
Bytes 1.12.1 and the existing SHA-256 primitive retain their existing license choices.
The adapter has no reverse dependency into domain/history.

The complete all-target graph adds tiny-keccak 2.0.2 via Parquet's WASM-specific
ahash compile-time-rng -> const-random -> const-random-macro path. Native Linux
uses ahash runtime-rng instead. The CC0-1.0 license is a public-domain waiver with
a fallback license; it grants no patent/trademark rights. Reviewed sources are
[upstream license](https://github.com/debris/tiny-keccak/blob/master/LICENSE),
[CC0 legal code](https://creativecommons.org/publicdomain/zero/1.0/legalcode.en),
and the pinned registry manifests.

Use one exact-version license entry, with a parent-wrapper ban limiting the path
to const-random-macro. Do not add CC0 to the global license list. This is not an
advisory waiver or permission to use this implementation for archive integrity;
archive logical digests use the already-reviewed SHA-256 implementation.
Re-review Parquet/const-random/tiny-keccak upgrades and remove the entry when the
upstream target path disappears or the archive adapter is replaced. Downgrading
the parser or patching/vendoring upstream merely to change this license path was
rejected. Full advisory/source/license and architecture checks remain enforced.

Immutable-object storage adds object_store 0.14.2 (MIT/Apache-2.0, MSRV 1.85),
with only aws-base/ring enabled. Archive maintainers own its S3 boundary and a
bounded HttpConnector using existing reqwest 0.12.28/Rustls/ring. This avoids a
second reqwest major version and an additional crypto engine. The connector
uses async-trait 0.1.92 (MIT/Apache-2.0) and http-body-util 0.1.5 (MIT), already
present transitively. No license or advisory exception is added.

The real-provider fixture pins Apache-2.0 RustFS 1.0.4 by immutable image digest;
it is test infrastructure, not a production provider recommendation or image
security certification. See [ADR 0143](../adr/0143-store-immutable-archive-objects.md)
for alternatives, transport bounds, provider qualification and trust boundaries.
