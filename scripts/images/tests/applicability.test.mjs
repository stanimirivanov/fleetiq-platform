import test from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, readFileSync, writeFileSync, existsSync } from "node:fs";
import { join } from "node:path";
import { scanner } from "../grype.mjs";
import { layoutFixture } from "./fixtures.mjs";
import { inspectLayout } from "../oci.mjs";
import { applicability, recordApplicability, reviewedFindings } from "../applicability.mjs";

const image = { manifest: "sha256:" + "a".repeat(64), config: "sha256:" + "b".repeat(64) };
const built = "2027-01-01T06:00:00Z";
const now = Date.parse(built) + 3600000;
const packages = ["gcc-14-base", "libgcc-s1", "libc6"].map(name => ({
  name, architecture: "amd64", type: "deb",
  version: name === "libc6" ? "2.41-12+deb13u6" : "14.2.0-19",
}));
const findings = packages.flatMap(pkg =>
  (pkg.name === "libc6" ? [146837, 146838] : [95619, 102010]).map(number => ({
    ...pkg, severity: "HIGH", fix: "wont-fix", id: "CVE-2026-" + number,
  })));
const report = { ...image, status: "observed", scanner, built, schema: "v6.1.11",
  packages, findings, blocking: 6 };

test("only the five additional package matches qualify for runtime review", () => {
  const selected = reviewedFindings(report, image, now);
  assert.deepEqual(selected, findings.slice(0, 5));
  assert.equal(report.findings.length, 6);
  for (const change of [
    { status: "unavailable" }, { built: new Date(now + 1).toISOString() },
    { scanner: "other" }, { config: image.manifest }, { manifest: image.config },
    { packages: [] }, { packages: packages.concat(packages[0]) }, { blocking: 0 },
    { findings: findings.concat(findings[0]), blocking: 7 },
  ]) assert.throws(() => reviewedFindings({ ...report, ...change }, image, now));
  const expired = Date.parse("2027-01-31T00:00:00Z");
  const fresh = { ...report, built: "2027-01-30T23:00:00Z" };
  assert.equal(reviewedFindings(fresh, image, expired - 1).length, 5);
  assert.throws(() => reviewedFindings(fresh, image, expired));
  assert.throws(() => reviewedFindings(report, image, NaN));
  assert.throws(() => reviewedFindings(report, image, Date.parse(built) + 86400001));
  for (const change of [
    { fix: "fixed" }, { severity: "CRITICAL" }, { version: "other" },
    { architecture: "arm64" }, { type: "rpm" }, { name: "libstdc++6" },
  ]) {
    const changed = structuredClone(report);
    Object.assign(changed.findings[0], change);
    assert.throws(() => reviewedFindings(changed, image, now));
  }
});

test("the OCI runtime excludes locale overrides and injected volumes", () => {
  for (const change of [{ Env: ["LANG=C", "NLSPATH=/tmp"] }, { Env: [] },
    { Volumes: { "/usr/share/locale": {} } }]) {
    const f = layoutFixture(change);
    try {
      assert.throws(() => inspectLayout(f.layout, f.revision), /environment/);
    } finally {
      f.cleanup();
    }
  }
});

// Digests from the independently inspected January 2 release build, in OCI copy order.
const binaries = [
  "f1fdc5699b2191a0898a847246181b748aa1b6faae1a4a6b90a9e0464790f077",
  "098dd06cf99754f5a20281f6954d99008552b75ffb835c642e29818280c8699a",
  "77bf1d8a510270b6b4b7d6029bfe67a4ef9492835056d23e78f4722b02e09d48",
  "ae05d34675a6a454da14d4b61c8edb98f194df27184750985715fb0fe56706a8",
  "ee8f180c1f5d95325c965d7dd923495cc67d8b4fc3c867695063ecac5ea77bc4",
];

test("the advisory document binds the reviewed executables, package and manifest", () => {
  const document = applicability(report, image, binaries, now);
  assert.equal(document.statements.length, 5);
  for (const [i, s] of document.statements.entries()) {
    assert.equal(s.status, "not_affected");
    assert.equal(s.vulnerability.name, findings[i].id);
    assert.ok(s.products[0]["@id"].includes(image.manifest));
    assert.equal(s.products[0].subcomponents[0]["@id"], "pkg:deb/debian/" +
      findings[i].name + "@" + encodeURIComponent(findings[i].version) + "?arch=amd64&distro=debian-13.8");
    assert.equal(s.justification, i === 4 ? "vulnerable_code_not_in_execute_path" : "vulnerable_code_not_present");
  }
  for (const changed of [[], binaries.slice(1), binaries.toReversed(), binaries.with(2, "f".repeat(64))])
    assert.throws(() => applicability(report, image, changed, now));
});

test("missing evidence or an unreviewed OCI layout leaves the matches under investigation", () => {
  for (const input of [undefined, report]) {
    const f = layoutFixture();
    try {
      const dir = join(f.directory, "reports");
      mkdirSync(dir);
      const target = { runtime: f.image, manifest: f.image.digest, config: f.config.digest };
      const path = join(dir, "grype.json");
      const original = JSON.stringify({ ...input, manifest: target.manifest, config: target.config });
      if (input) writeFileSync(path, original);
      recordApplicability(f.directory, target, now);
      const result = JSON.parse(readFileSync(join(dir, "applicability.json")));
      assert.equal(result.status, "under_investigation");
      assert.equal(result.advisoryOnly, true);
      assert.equal(existsSync(join(dir, "grype-vex.json")), false);
      if (input) assert.equal(readFileSync(path, "utf8"), original);
    } finally {
      f.cleanup();
    }
  }
});
