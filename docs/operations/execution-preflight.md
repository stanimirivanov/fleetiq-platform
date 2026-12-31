# Replay execution preflight

## TL;DR

Before selecting a new reader or rolling back, fence writers and compare every
original runtime with the proposed release. Run the checks below against the
candidate platform checkout. Keep selection disabled if any group is missing,
unverified or incompatible. A prior image cannot process work on a changed
schema. Drain it on the original ledger before migrating.

This read-only harness command evaluates release evidence. It opens no
database, changes no route and grants no operational authority. The
[existing replay worker](protocol-replay.md#upgrades-and-compatibility)
continues to enforce its stored execution identity under [ADR 0115](../adr/0115-persist-fenced-stateful-protocol-replay.md).
[ADR 0187](../adr/0187-fleetiq-tcp-record-custody.md) remains proposed.
The record-aware guest requires separate approval and commissioning.

## Prepare a transition

1. Stop new selection and fence writers. Freeze an inventory of pending
   work, leases and unresolved outcomes by tenant, registered device and
   original execution identity. Include every affected world, including
   legacy replay and MQTT. Keep identifiers and originals private.
2. Check the source database against the original image with its exact
   schema check. Require the complete successful version/checksum ledger.
   Collect the target pins from the exact source tree used to build the
   candidate. Review the migration history against the trusted base too.
3. Group work sharing the same immutable runtime pins. Prepare one
   `plan.json` per group. Obtain the exact file's SHA-256 from the release
   reviewer who verified the inventory and build manifests. A new snapshot,
   candidate, reader or change of direction requires new review.
4. For changed pins obtain a separate `proof.json` and its SHA-256 from
   the operator who verified drain or retention. Keep evidence in a private,
   immutable directory through the decision. Supply pins from trusted
   records independent of the files being checked. Anyone able to replace
   both files and pins can assert a false transition.

```bash
cargo xtask migrations --base origin/main
cargo xtask execution-pins
cargo xtask execution-preflight "$group" "$plan_sha256"
# For a changed runtime use this invocation instead
cargo xtask execution-preflight "$group" "$plan_sha256" "$proof_sha256"
```

The [checker](../../harness/xtask/src/verification/execution.rs) reads the
platform workspace lock and migration files. It cannot inspect a remote
ledger, count actual outstanding work, authenticate an operator or establish
image availability. Stop if those observations are stale or unavailable.
A missing group or an empty list of checks gives no approval.

## Plan and proof formats

Use UTF-8 JSON objects, unique fields, regular files up to 8 KiB each and
lowercase 64-character SHA-256 hex strings. Hash exact bytes, including any
final newline. Replace the placeholders below before use.

```json
{
  "contract": "execution-plan-v1",
  "inventory": "<digest of the frozen inventory for this group>",
  "original": {
    "world": "identity-v1",
    "image": "<immutable platform image digest>",
    "artifact": "<admitted package digest>",
    "lock": "<original Cargo.lock digest>",
    "interpreter": "<original executor build digest>",
    "policy": "<execution policy digest>",
    "reader": "<reader implementation and ABI digest>",
    "schema": "<verified original ledger digest>"
  },
  "candidate": {
    "world": "identity-v1",
    "image": "<candidate image digest>",
    "artifact": "<admitted package digest>",
    "lock": "<execution-pins lock>",
    "interpreter": "<candidate executor build digest>",
    "policy": "<execution policy digest>",
    "reader": "<reader implementation and ABI digest>",
    "schema": "<execution-pins schema>"
  }
}
```

The world identifier starts with an ASCII letter or digit and contains
at most 64 ASCII letters, digits, dots, underscores or hyphens. A world
string identifies the reviewed interface. It cannot admit a new world.
Pin the host and isolated executor together. Include limits and
interpretation rules in the policy. One immutable image cannot have
different locks, embedded interpreters or migration chains.

For a transition the separate proof has exactly these fields. Replace the
empty runtime object with the complete original runtime from the plan.

```json
{
  "contract": "execution-proof-v1",
  "plan_sha256": "<approved plan digest>",
  "runtime": {},
  "action": "drained",
  "remaining": 0
}
```

The operator attests the exact nonnegative remaining count for this
group after reconciliation. For retention use `retained` with a positive
count only after verifying the original immutable image is retrievable,
its worker is runnable against the target ledger and remaining work will
stay routed to that worker. An image tag or an unverified drain flag is
insufficient. Never substitute a later reader for the original.

## Decisions and recovery

Exit zero prints the decision followed by original and candidate release
fingerprints. Save the command result with the approved pins, inventory,
build identities and reviewer. A nonzero exit holds the entire transition.

| Decision | Required evidence | Next action |
| --- | --- | --- |
| `compatible` | All fields match and no proof was supplied | Keep the matching reader available. |
| `drained` | Pins changed and the exact original runtime finished all work | Apply only reviewed additive migrations after every affected group drains. |
| `retain-original` | Pins changed, work remains and both schema digests match | Keep the original runtime for that work. Route only new work to the candidate. |

Before enabling any writer, check the installed ledger against the selected
image again. If recovery is needed, fence new selection and repeat the
comparison in the rollback direction, including work created since cutover.
An older or divergent ledger cannot match a forward prefix. After a schema
change use a compatible recovery build or isolated restoration. Never edit
the ledger, rewrite fingerprints, re-pin pending sessions or quarantine work
solely for a reader mismatch. Exact retry confirmation does not authorize
execution.

## Reproducing the digests

- `lock` hashes every byte of the platform `Cargo.lock`.
- `schema` hashes ASCII `fleetiq-ledger-v1`, one zero byte, then each
  migration in ascending numeric order as a signed 64-bit big-endian
  version followed by its 48 raw SQLx SHA-384 checksum bytes. The source
  must match a nonempty prefix of the target chain. A strict prefix needs
  a drain even when a prior image is available.
- The release fingerprint hashes ASCII `fleetiq-execution-v1`, one
  zero byte, the world bytes, one zero byte, then the fixed-width ASCII
  digests of image, artifact, lock, interpreter, policy, reader and schema
  in that order. This separate review identity leaves the
  [legacy policy tag and lock calculation](../../crates/protocol-sdk/src/replay_wire.rs)
  intact.

Run `cargo test --manifest-path harness/Cargo.toml --locked --test execution_preflight`
for disposable examples. Preserve the [legacy rollback exercise](protocol-replay.md#exercise-an-upgrade-and-rollback)
as a separate test of actual worker behavior.
