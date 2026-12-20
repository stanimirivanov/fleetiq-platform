# Testing strict domain text with Hegel

## TL;DR

Choose one public behavior and a mistake that would break it. Generate one
small input or a related pair per trial. Compare the result with an expectation
you can explain without reading the validator.

## From contract to witness

A borrowed identifier parser must preserve interior spaces. A parser that
collapses runs would accept `"0  0"` but return `"0 0"`. Draw two nonempty
Unicode fragments and vary the space count independently. Check every exposed
representation against the original text, then parse the displayed identifier.
Comparing the constructor with the parser alone could miss a shared defect.

For rejection, construct the reason directly. For example, 128 ASCII scalars
plus one supplementary scalar must yield an identifier length error with
maximum 128 and actual 129. The same text fits a name. Keep the public limits
independent of production constants. Each [property](../../crates/domain/tests/strict_text_properties.rs)
explains its generator, expected behavior, failure mode and a worked example.

## Run, explore and replay

Run one law from the repository root. Omit the filter to run all five.

```bash
HEGEL_STATISTICS=1 cargo nextest run --locked -p fleetiq-domain --profile ci \
  --test strict_text_properties --success-output immediate \
  -E 'test(=valid_text_survives_construction_display_and_parsing)'
```

CI uses seed 652 and 128 trials per property with strict nondeterminism
checks, shrinking and no example database. Inspect the event percentages to
see which positions, widths or space runs actually occurred.

The strict-text and aggregate tests share [`settings()`](../../crates/domain/tests/property_support/mod.rs).
For a local exploration, prefix the command above with `FLEETIQ_HEGEL_SEED=664`.
That selects 256 generated cases per property and prints resolved settings.
Omit the variable to restore ordinary replay. The authoritative Nextest runner
clears this override. See [nightly models](verification.md#nightly-models)
for both suites and the PostgreSQL replay.

On failure, keep the minimized synthetic input and typed mismatch. Place
the printed `#[hegel::reproduce_failure("…")]` directly below the failing
property's `#[hegel::test(settings())]` and rerun it with the same generator
and locked dependencies. Remove the temporary attribute after confirming
the failure. Preserve a genuine defect as a focused regression and verify
the corrected implementation. Record seeds, scope and outcomes in the PR.

Keep concrete regressions and examples that explain domain behavior. Before
retiring any example, map every assertion and public entry point to its
replacement and show that the replacement alone detects a representative
fault. Restore the fault-free code and rerun the suite.

See the [dependency and replay review](model-based-testing-research.md#strict-domain-text-hegel-pilot-652)
before changing the Hegel pin or application lockfile.
