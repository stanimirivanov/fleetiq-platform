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

test("development CI cannot produce release evidence", () => {
  for (const path of [".github/workflows/ci.yml", ".github/ci.yml.template"]) {
    const ci = readFileSync(path, "utf8");
    assert.match(ci, /run: node scripts\/images\/qualify\.mjs --development\r?$/m);
  }
  const release = readFileSync(".github/workflows/publish-image.yml", "utf8");
  assert.match(release, /run: node scripts\/images\/qualify\.mjs\r?$/m);
  const f = evidenceFixture();
  try {
    f.receipt.format = "fleetiq-image-development.v1";
    f.save();
    assert.throws(() => validateEvidence(f.directory, f.source, f.now, f.directory), /incomplete/);
    f.receipt.format = "fleetiq-image-qualification.v1";
    f.receipt.checks = CHECKS.filter(c => c !== "registry-roundtrip");
    f.save();
    assert.throws(() => validateEvidence(f.directory, f.source, f.now, f.directory), /checks/);
  } finally {
    f.cleanup();
  }
});

test("publication replays the release decision and requires independent secrets evidence", () => {
  for (const change of ["primary", "secret", "grype"]) {
    const f = evidenceFixture();
    try {
      if (change === "primary") f.receipt.scan.decision.primary = "grype";
      if (change === "secret") delete f.receipt.secrets;
      if (change === "grype") writeFileSync(join(f.reports, "grype.json"), "{}");
      f.save();
      assert.throws(() => validateEvidence(f.directory, f.source, f.now, f.directory));
    } finally {
      f.cleanup();
    }
  }
});

test("replay rejects changed database metadata and substituted secret scanner identity", () => {
  for (const change of ["database", "tool"]) {
    const f = evidenceFixture();
    try {
      if (change === "database") {
        f.values.scanner.VulnerabilityDB.UpdatedAt = "2026-10-18T11:00:00Z";
        writeFileSync(join(f.reports, "scanner.json"), JSON.stringify(f.values.scanner));
      } else f.receipt.secrets.tool = f.receipt.scan.tool = "replacement";
      f.save();
      assert.throws(() => validateEvidence(f.directory, f.source, f.now, f.directory));
    } finally {
      f.cleanup();
    }
  }
});
