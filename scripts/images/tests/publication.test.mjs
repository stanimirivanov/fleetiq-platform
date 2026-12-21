import test from "node:test";
import assert from "node:assert/strict";
import { writeFileSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { validateEvidence } from "../publication.mjs";
import { hash, CHECKS } from "../policy.mjs";
import { evidenceFixture } from "./fixtures.mjs";
test("publication consumes complete content-bound evidence from the identical clean source", () => {
  const fixture = evidenceFixture();
  try {
    assert.equal(
      validateEvidence(
        fixture.directory,
        fixture.source,
        fixture.now,
        fixture.directory,
      ).record.outcome,
      "passed",
    );
    assert.throws(() =>
      validateEvidence(
        fixture.directory,
        { ...fixture.source, dirty: true },
        fixture.now,
        fixture.directory,
      ),
    );
  } finally {
    fixture.cleanup();
  }
});
test("cross-artifact, tampered evidence, incomplete cleanup and wrong scan identities fail", () => {
  for (const change of [
    "artifact",
    "tamper",
    "incomplete",
    "scan-identity",
    "stale",
  ]) {
    const fixture = evidenceFixture();
    try {
      if (change === "artifact")
        fixture.receipt.image.digest = "sha256:" + "c".repeat(64);
      if (change === "tamper")
        writeFileSync(join(fixture.reports, "migrations.json"), "{}");
      if (change === "incomplete") fixture.receipt.checks = CHECKS.slice(0, -1);
      if (change === "scan-identity") {
        fixture.values.scan.Metadata.ImageID = "sha256:" + "d".repeat(64);
        writeFileSync(
          join(fixture.reports, "scan.json"),
          JSON.stringify(fixture.values.scan),
        );
        fixture.receipt.scan.digest =
          "sha256:" + hash(readFileSync(join(fixture.reports, "scan.json")));
      }
      fixture.save();
      assert.throws(() =>
        validateEvidence(
          fixture.directory,
          fixture.source,
          change === "stale" ? fixture.now + 86_400_000 : fixture.now,
          fixture.directory,
        ),
      );
    } finally {
      fixture.cleanup();
    }
  }
});
