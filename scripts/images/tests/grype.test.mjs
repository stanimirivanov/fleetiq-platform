import test from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { ImageToolFailure } from "../failure.mjs";
import { layoutFixture } from "./fixtures.mjs";
import { summarize, advisory, combine } from "../grype.mjs";

const image = { manifest: "sha256:" + "a".repeat(64), config: "sha256:" + "b".repeat(64) };
const built = "2027-01-01T06:00:00Z";
const now = Date.parse(built) + 3600000;
const pkg = { name: "openssl", version: "3.0.9-1", type: "deb", architecture: "amd64" };
function sample() {
  const descriptor = { name: "grype", version: "0.124.0",
    db: { status: { valid: true, schemaVersion: "v6.1.11", built } } };
  const report = {
    descriptor, distro: { name: "debian" },
    source: { type: "image", target: { imageID: image.config, manifestDigest: image.manifest,
      architecture: "amd64", config: "private diagnostic" } },
    matches: [{ artifact: pkg, vulnerability: { id: "CVE-2026-1234", severity: "High",
      fix: { state: "not-fixed" }, description: "private diagnostic" } }],
  };
  const catalog = { bomFormat: "CycloneDX", components: [
    { ...pkg, purl: "pkg:deb/debian/openssl@3.0.9-1?arch=amd64&distro=debian-12" },
  ] };
  return { report, catalog };
}

test("independent findings and inventory are bound to both runtime digests and redacted", () => {
  const { report, catalog } = sample();
  const result = summarize(report, catalog, image, now);
  assert.equal(result.status, "observed");
  assert.equal(result.blocking, 1);
  assert.equal(result.manifest, image.manifest);
  assert.deepEqual(result.packages, [pkg]);
  assert.equal(result.findings[0].fix, "not-fixed");
  assert.ok(!JSON.stringify(result).includes("private diagnostic"));
});

test("reject incomplete, expired, wrong-tool and wrong-image reports", () => {
  for (const change of [
    r => { r.source.target.imageID = image.manifest; },
    r => { r.source.target.manifestDigest = image.config; },
    r => { r.descriptor.version = "changed"; },
    r => { r.descriptor.db.status.valid = false; },
    r => { r.descriptor.db.status.built = "2000-01-01"; },
    r => { r.descriptor.db.status.built = "2030-01-01"; },
    r => { delete r.matches; },
    r => { r.ignoredMatches = [{}]; },
    (_, c) => { c.components = []; },
    (_, c) => { c.components.push({ type: "library", purl: "pkg:npm/unexpected@1" }); },
  ]) {
    const { report, catalog } = sample();
    change(report, catalog);
    assert.throws(() => summarize(report, catalog, image, now));
  }
});

test("database failure is visible, private and separate from qualification", async t => {
  const f = layoutFixture();
  t.after(f.cleanup);
  const reports = join(f.directory, "reports");
  mkdirSync(reports);
  await advisory(f.directory, "unused", image, async args => {
    if (args[0] === "pull") return;
    assert.ok(args.includes("update"));
    assert.ok(!args.some(a => a.includes("/scan")));
    throw Error("synthetic private diagnostic");
  });
  const result = JSON.parse(readFileSync(join(reports, "grype.json")));
  assert.equal(result.status, "unavailable");
  assert.equal(result.stage, "database");
  assert.equal(result.reason, undefined);
  assert.ok(!JSON.stringify(result).includes("private"));
  assert.deepEqual(readdirSync(reports), ["grype.json"]);
  assert.ok(!readdirSync(f.directory).some(name => name.startsWith("grype-")));
});

test("Cargo observations must use the identical verified database and cannot hide findings", () => {
  const { report, catalog } = sample();
  const result = summarize(report, catalog, image, now);
  const rust = { ...report, source: { type: "directory", target: "/src" }, matches: [{
    artifact: { name: "serde", version: "1.0.229", type: "rust-crate" },
    vulnerability: { id: "GHSA-1234", severity: "Critical", fix: { state: "fixed" } },
  }] };
  const cargo = { bomFormat: "CycloneDX", components: [{ purl: "pkg:cargo/serde@1.0.229" }] };
  const combined = combine(result, rust, cargo);
  assert.equal(combined.blocking, 2);
  assert.equal(combined.findings.at(-1).id, "GHSA-1234");
  for (const change of [{ source: {} }, { ignoredMatches: [{}] }, { descriptor: {} }])
    assert.throws(() => combine(result, { ...rust, ...change }, cargo));
  assert.throws(() => combine({ ...result, built: "2027-01-01T04:00:00Z" }, rust, cargo));
});

test("only an updater network failure can permit independent Trivy qualification", async t => {
  const message = "[0000]  WARN unable to check for vulnerability database update\n" +
    "[0000] ERROR unable to update vulnerability database: check for vulnerability database update failed: " +
    'unable to download listing: Get "https://grype.anchore.io/databases/v6/latest.json": ' +
    "dial tcp: lookup grype.anchore.io on 192.0.2.1:53: dial udp 192.0.2.1:53: connect: network is unreachable\n";
  for (const [code, bounded, diagnostic, expected] of [
    [1, false, message, "updater-network"], [125, false, message],
    [1, false, message + "permission denied"], [1, false, "TLS handshake timeout\npermission denied"],
    [1, false, message.trimEnd() + "; database checksum mismatch\n"],
    [1, false, "connection refused; database checksum mismatch"],
    [1, true, message], [1, false, "storage-exhausted"], [1, false, "command-failed"],
  ]) {
    const f = layoutFixture();
    t.after(f.cleanup);
    const reports = join(f.directory, "reports");
    mkdirSync(reports);
    await advisory(f.directory, "unused", image, async (args, options) => {
      if (args[0] === "pull") return;
      throw new ImageToolFailure("run", code, bounded, options.classifyFailure(diagnostic));
    });
    assert.equal(JSON.parse(readFileSync(join(reports, "grype.json"))).reason, expected);
  }
});

test("Grype cannot normalize calendar overflow into a fresh date", () => {
  const { report, catalog } = sample();
  report.descriptor.db.status.built = "2027-02-30T06:00:00Z";
  assert.throws(() => summarize(report, catalog, image, Date.parse("2027-03-02T07:00:00Z")));
});
