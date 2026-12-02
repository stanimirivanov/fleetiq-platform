# Browser identity dependency review

## TL;DR

The selected OIDC implementation is openidconnect 4.1.0. Its transitive rsa
0.9.10 remains affected by RUSTSEC-2023-0071 for private-key operations.
The upstream fix is in rsa 0.10, outside this OIDC release’s Cargo range.
FleetIQ uses RSA only to verify provider signatures with public keys. The
project owner approved this exact dependency edge on 2 December 2026.

## Exposure assessment

The [RustSec advisory](https://rustsec.org/advisories/RUSTSEC-2023-0071.html)
describes private-key recovery from observable timing of private RSA operations.
The dependency path is fleetiq-server -> openidconnect 4.1.0 -> rsa 0.9.10.
FleetIQ uses CoreClient discovery, authorization-code exchange, and
IdToken::claims signature verification. The only client credential is a
confidential OIDC secret; no RSA client assertion is created. The adapter loads
provider public JWKS and does not accept a private key, decrypt a message, or
call the library's signing API. Crypto tests use EdDSA fixture signing, not RSA.

An alternative library must preserve equivalent issuer/audience/nonce/expiry
and signature checks and provider interoperability. Replacing protocol
verification with ad-hoc JWT validation is not a suitable shortcut. This review
records the approved dependency and usage; it does not claim that rsa itself
is patched.

## Upgrade review

The [openidconnect 4.1.0 release](https://github.com/ramosbugs/openidconnect-rs/releases/tag/4.1.0)
supports Rust 1.88 and keeps the existing reqwest and rustls features. The
new lockfile selects ed25519-dalek 3.0.0 and curve25519-dalek 5.1.0, the
patched release for [RUSTSEC-2026-0620](https://rustsec.org/advisories/RUSTSEC-2026-0620.html).
It also selects p256 and p384 0.14.0 with crypto-bigint 0.7.11, clearing
[RUSTSEC-2026-0387](https://rustsec.org/advisories/RUSTSEC-2026-0387.html)
and retiring the associated EC advisory exception. ctutils 0.4.8 satisfies the
updated graph. Dependencies remain crates.io releases and are subject to the
existing license allowlist.

The only RSA consumer remains openidconnect. FleetIQ retains the existing
public verification calls, HTTPS trust, and confidential client secret.
The exact RSA scope below supersedes the [4.0.1 review](https://github.com/stanimirivanov/fleetiq-platform/blob/ebf503fb7f74499fb0d39f1396e194aa0e539491/docs/development/plans/browser-identity-dependency-review.md).
Move to patched RSA when a compatible OIDC release is available.

## Approved exact exception

The pinned `cargo-deny` 0.20.2 does not yet implement the upstream
`advisories.ignore.allow` field. The approved scope is enforced with supported
configuration and an exact lockfile sensor; the tool pin is unchanged.

```toml
[advisories]
ignore = [
    { id = "RUSTSEC-2023-0071", reason = "OIDC adapter performs public-key verification only; no RSA private-key operations or keys" },
]

[bans]
deny = [
    { crate = "rsa", wrappers = ["openidconnect"], reason = "Only the reviewed OIDC verifier may depend on RSA" },
    { crate = "openidconnect:<4.1.0", reason = "OIDC versions outside 4.1.0 need a new RSA exposure review" },
    { crate = "openidconnect:>4.1.0", reason = "OIDC versions outside 4.1.0 need a new RSA exposure review" },
]
```

The wrapper rule checks every direct RSA consumer. The version bans reject
other stable OIDC releases. `cargo xtask architecture` additionally parses the
lockfile with the maintained TOML library and requires exactly the reviewed
crates.io packages `openidconnect` 4.1.0 and `rsa` 0.9.10, with only the reviewed
direct edge. It rejects prereleases, duplicate versions, changed package
sources, additional RSA consumers, and malformed lockfiles. Both architecture
and supply-chain checks are required before merge and run in CI.

Browser identity maintainers own this exception. Re-review before dependency
changes or private-key operations; remove the ignore, associated bans, and
lockfile guard together when upstream is patched or the path is replaced. The
approval covers only the documented verification-only path, not private-key
use, another consumer, or an unreviewed dependency upgrade. All other advisory
checks remain enabled.

The supported [wrapper policy](https://embarkstudios.github.io/cargo-deny/checks/bans/cfg.html#wrappers)
and upstream [changelog](https://github.com/EmbarkStudios/cargo-deny/blob/main/CHANGELOG.md)
explain the tool-version constraint. Focused harness fixtures prove the exact
lockfile boundary; temporary dependency-policy mutations verify rejection of
another RSA consumer and another stable OIDC version.

## HTTPS verification licenses

The provider client uses rustls TLS and public-root verification. Exact
permissive license exceptions cover ring 0.17.14, rustls-webpki 0.103.15, and
untrusted 0.9.0 (ISC), and webpki-roots 1.0.9 (CDLA-Permissive-2.0 public-root
data). The global license allowlist is unchanged. Browser identity maintainers
own review when these versions change; remove entries when dependencies are
replaced. These license entries do not suppress any vulnerability advisory.

## Harness parser

The architecture sensor uses `toml` 0.9.12 with only `parse`, `serde`, and `std`
features. The parser is MIT OR Apache-2.0 licensed, requires Rust 1.76 or newer,
and runs only in repository tooling. Reusing it avoids a custom Cargo lockfile
parser and introduces no production authentication dependency. Remove it if
the exception guard is replaced and no other harness check consumes it.
