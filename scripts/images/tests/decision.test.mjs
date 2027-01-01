import test from "node:test";
import assert from "node:assert/strict";
import { scanner } from "../grype.mjs";
import { decide } from "../decision.mjs";

const now = Date.parse("2027-01-02T03:00:00Z");
const built = "2027-01-02T00:00:00Z";
const database = { Version: "0.76.0", VulnerabilityDB: { Version: 2, UpdatedAt: built,
  NextUpdate: "2027-01-03T00:00:00Z" } };
const stale = { ...database, VulnerabilityDB: { Version: 2, UpdatedAt: "2027-01-01T00:00:00Z", NextUpdate: built } };
const sbom = referenceLocator => ({ json: { predicate: { packages: [
  { externalRefs: [{ referenceType: "purl", referenceLocator }] },
] } } });
const cargo = ["pkg:cargo/serde@1.0.229"];
const lock = '[[package]]\nname = "serde"\nversion = "1.0.229"\nsource = "registry+https://github.com/rust-lang/crates.io-index"\n';
const image = { manifest: "sha256:" + "a".repeat(64), config: "sha256:" + "b".repeat(64),
  sbom: sbom("pkg:deb/debian/libc6@2.41?arch=amd64"), builder: sbom(cargo[0]) };
const trivy = { SchemaVersion: 2, Metadata: { ImageID: image.config, OS: { Family: "debian" } },
  Results: [{ Class: "os-pkgs", Type: "debian", Packages: [{ Name: "libc6", Arch: "amd64", Version: "2.41" }] }] };
const pkg = { name: "libc6", version: "2.41", architecture: "amd64", type: "deb" };
const grype = { scanner, status: "observed", config: image.config, manifest: image.manifest,
  built, schema: "v6.1.11", blocking: 0, packages: [pkg], cargo, findings: [] };
const offline = { status: "unavailable", stage: "database", reason: "updater-network", scanner, config: image.config, manifest: image.manifest };
const check = changes => decide({ directory: "absent", image, trivy, database, grype, lock,
  development: true, now, ...changes });

test("development can substitute Grype only for proven database expiry", () => {
  assert.equal(check({}).primary, "trivy");
  assert.equal(check({ database: stale }).primary, "grype");
  assert.equal(check({ grype: offline }).primary, "trivy");
  assert.throws(() => check({ database: stale, development: false }));
  assert.throws(() => check({ database: stale, grype: offline }));
  for (const change of [{ Version: 1 }, { UpdatedAt: "invalid" }, { UpdatedAt: "1" }, { NextUpdate: null },
    { UpdatedAt: "2030-01-01T00:00:00Z" }, { NextUpdate: stale.VulnerabilityDB.UpdatedAt }])
    assert.throws(() => check({ database: { ...stale, VulnerabilityDB: { ...stale.VulnerabilityDB, ...change } } }));
});

test("incomplete or conflicting observations fail even with a healthy peer", () => {
  for (const db of [database, stale]) {
    const run = changes => check({ database: db, ...changes });
    for (const change of [{ ...offline, stage: "scan" }, { ...offline, stage: "evidence" },
      { cargo: [] }, { packages: [] }, { built: "2026-01-01" }, { manifest: image.config },
      { scanner: "different" }, { blocking: 1 }, { schema: "" }])
      assert.throws(() => run({ grype: { ...grype, ...change } }));
    for (const severity of ["HIGH", "CRITICAL", "UNKNOWN"]) {
      const findings = [{ ...pkg, severity, id: "CVE-2026-99999", fix: "not-fixed" }];
      assert.throws(() => run({ grype: { ...grype, findings, blocking: severity === "UNKNOWN" ? 0 : 1 } }));
    }
    const rust = { type: "rust-crate", name: "serde", version: "1.0.229", id: "GHSA-1234", severity: "HIGH" };
    assert.throws(() => run({ grype: { ...grype, findings: [rust], blocking: 1 } }));
    for (const result of [{ Vulnerabilities: [{}] }, { Secrets: [{ RuleID: "test" }] }, { Vulnerabilities: [{ Severity: "HIGH" }] }])
      assert.throws(() => run({ trivy: { ...trivy, Results: [...trivy.Results, result] } }));
  }
});

test("fresh Trivy alone still requires complete runtime and builder inventories", () => {
  for (const development of [true, false]) {
    const run = changes => check({ development, grype: offline, ...changes });
    assert.equal(run({}).primary, "trivy");
    assert.throws(() => run({ grype: { ...offline, reason: undefined } }));
    const incomplete = structuredClone(image);
    incomplete.sbom.json.predicate.packages.push(...sbom("pkg:deb/debian/libgcc-s1@14?arch=amd64").json.predicate.packages);
    assert.throws(() => run({ image: incomplete }));
    assert.throws(() => run({ image: { ...image, builder: sbom("pkg:cargo/serde@0") } }));
    for (const change of [{ Epoch: 1 }, { Arch: "all" }, { Release: "1" }]) {
      const altered = structuredClone(trivy);
      Object.assign(altered.Results[0].Packages[0], change);
      assert.throws(() => run({ trivy: altered }));
    }
  }
});

test("calendar overflow cannot qualify a database or trigger fallback", () => {
  const invalid = "2027-02-30T00:00:00Z";
  const time = Date.parse("2027-03-02T03:00:00Z");
  const db = { Version: database.Version, VulnerabilityDB: { Version: 2,
    UpdatedAt: invalid, NextUpdate: "2027-03-03T00:00:00Z" } };
  assert.throws(() => check({ database: db, now: time, grype: offline }));
  assert.throws(() => check({ database: stale, now: time, grype: { ...grype, built: invalid } }));
});
