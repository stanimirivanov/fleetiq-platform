import assert from "node:assert/strict";
import test from "node:test";
import { compare } from "../comparison.mjs";
import { summarize } from "../grype.mjs";

const image = { config: "sha256:" + "1".repeat(64), manifest: "sha256:" + "2".repeat(64) };
const ids = ["CVE-2023-5363", "CVE-2024-6119"];
const now = Date.parse("2027-01-01T10:00:00Z");
function sample() {
  const pkg = { name: "openssl", version: "3.0.9-1", type: "deb", architecture: "amd64" };
  const clean = { ...pkg, name: "synthetic-test-package", version: "1.0-1" };
  const report = {
    descriptor: { name: "grype", version: "0.124.0",
      db: { status: { valid: true, schemaVersion: "v6.1.11", built: "2027-01-01T06:21:09Z" } } },
    distro: { name: "debian" },
    source: { type: "image", target: { imageID: image.config, manifestDigest: image.manifest, architecture: "amd64" } },
    matches: ids.map(id => ({ artifact: pkg, vulnerability: { id, severity: "High", fix: { state: "fixed" } } })),
  };
  const grype = summarize(report, { bomFormat: "CycloneDX", components: [pkg, clean].map(p => ({
    ...p, purl: "pkg:deb/debian/" + p.name + "@" + p.version + "?arch=amd64",
  })) }, image, now);
  const trivy = { SchemaVersion: 2, Metadata: { ImageID: image.config, OS: { Family: "debian" } },
    Results: [{ Class: "os-pkgs", Type: "debian", Packages: [
      { Name: "openssl", Version: "3.0.9", Release: "1", Arch: "amd64" },
      { Name: clean.name, Version: "1.0", Release: "1", Arch: "amd64" },
    ], Vulnerabilities: ids.map(VulnerabilityID => ({
      PkgName: "openssl", InstalledVersion: "3.0.9-1", Severity: "HIGH", VulnerabilityID,
      Status: "fixed", FixedVersion: "3.0.18-1", Description: "synthetic private diagnostic",
    })) }] };
  return { trivy, grype };
}

test("synthetic Debian inventory includes the unaffected control and both OpenSSL findings", () => {
  const { trivy, grype } = sample();
  const result = compare(trivy, grype, image, now);
  assert.equal(result.sharedPackages, 2);
  assert.equal(result.sharedFindings, 2);
  assert.equal(result.differences.length, 0);
  assert.ok(!JSON.stringify(result).includes("private diagnostic"));
  assert.equal(result.advisoryOnly, true);
});

test("package gaps, epochs, release and architecture drift cannot look identical", () => {
  for (const change of [
    (os, g) => g.packages.pop(),
    os => { os.Packages[1].Epoch = 1; },
    os => { os.Packages[1].Arch = "arm64"; },
    os => { os.Packages[1].Release = "2"; },
  ]) {
    const { trivy, grype } = sample();
    change(trivy.Results[0], grype);
    const result = compare(trivy, grype, image, now);
    assert.equal(result.sharedPackages, 1);
    assert.ok(result.differences.some(d => d.grypeOnlyPackage === "synthetic-test-package/1.0-1/amd64" ||
      d.trivyOnlyPackage === "synthetic-test-package/1.0-1/amd64"));
  }
});

test("reveal severity, unfixed status and missing vulnerability on the exact package", () => {
  const { trivy, grype } = sample();
  grype.findings[0].severity = "MEDIUM";
  grype.findings[0].fix = "not-fixed";
  grype.findings.pop();
  grype.blocking = 0;
  const result = compare(trivy, grype, image, now);
  assert.equal(result.sharedFindings, 1);
  assert.deepEqual(result.differences[0].grype, { severity: "MEDIUM", fixed: false });
  assert.equal(result.differences[1].grype, null);
  assert.ok(result.differences[1].id.endsWith(ids[1]));
});

test("reject incomplete, ambiguous or cross-image evidence", () => {
  for (const change of [
    (t, g) => { g.manifest = image.config; },
    t => { t.Metadata.ImageID = image.manifest; },
    (t, g) => { g.scanner = "unknown"; },
    (t, g) => { g.blocking = 0; },
    (t, g) => { g.status = "unavailable"; },
    (t, g) => { g.built = "2001-01-01"; },
    (t, g) => { g.packages = []; },
    (t, g) => { g.findings[0].severity = "INVENTED"; },
    t => t.Results[0].Packages.push({ ...t.Results[0].Packages[0], Arch: "i386" }),
  ]) {
    const { trivy, grype } = sample();
    change(trivy, grype);
    assert.throws(() => compare(trivy, grype, image, now));
  }
});

test("incomplete qualification never produces a positive database signal", async t => {
  const { layoutFixture } = await import("./fixtures.mjs");
  const { mkdirSync, writeFileSync, readFileSync } = await import("node:fs");
  const { join } = await import("node:path");
  const { recordComparison } = await import("../comparison.mjs");
  const f = layoutFixture();
  t.after(f.cleanup);
  const path = join(f.directory, "reports");
  mkdirSync(path);
  const { trivy, grype } = sample();
  writeFileSync(join(path, "scan.json"), JSON.stringify(trivy));
  writeFileSync(join(path, "grype.json"), JSON.stringify(grype));
  recordComparison(path, image, now);
  const result = JSON.parse(readFileSync(join(path, "comparison.json")));
  assert.equal(result.advisoryOnly, true);
  assert.equal(result.status, "incomplete");
  assert.equal(result.sharedPackages, 2);
});
