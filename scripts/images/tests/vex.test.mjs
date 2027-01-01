import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync, mkdirSync, symlinkSync, unlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { ImageToolFailure } from "../failure.mjs";
import { scanRuntime } from "../scan.mjs";
import { validateEvidence } from "../publication.mjs";
import { evidenceFixture, layoutFixture } from "./fixtures.mjs";
import { hash } from "../policy.mjs";
import { verifyApplicationLayer } from "../locale-proof.mjs";
import { localeStatement, eligibleFinding, assessScan, recordVex, verifyVex } from "../vex.mjs";

const now = Date.parse("2026-12-23T00:00:00Z");
const pkg = {
  ID: "libc6@2.41-12+deb13u6", Arch: "amd64", Name: "libc6",
  Identifier: { PURL: "pkg:deb/debian/libc6@2.41-12%2Bdeb13u6?arch=amd64&distro=debian-13.8" },
};
const finding = {
  VulnerabilityID: "CVE-2026-146838", Severity: "HIGH", Status: "affected",
  PkgName: pkg.Name, InstalledVersion: "2.41-12+deb13u6", PkgID: pkg.ID,
  PkgIdentifier: pkg.Identifier, DataSource: { ID: "debian" },
};
const scan = {
  Metadata: { OS: { Family: "debian", Name: "13.8" } },
  Results: [{ Class: "os-pkgs", Type: "debian", Packages: [pkg], Vulnerabilities: [finding] }],
};

test("only the reviewed unfixed Debian package finding is eligible during review", () => {
  assert.equal(eligibleFinding(scan, now), finding);
  for (const change of [
    { Severity: "CRITICAL" }, { Status: "fixed" }, { FixedVersion: "2.41-12+deb13u7" },
    { InstalledVersion: "2.41-12+deb13u7" }, { DataSource: { ID: "other" } },
    { PkgName: "libc-bin" }, { PkgIdentifier: {} }, { VulnerabilityID: "CVE-2026-1234" },
  ]) {
    const changed = structuredClone(scan);
    Object.assign(changed.Results[0].Vulnerabilities[0], change);
    assert.equal(eligibleFinding(changed, now), undefined);
  }
  for (const mutate of [
    (s) => (s.Metadata.OS.Name = "12"),
    (s) => (s.Results[0].Class = "lang-pkgs"),
    (s) => (s.Results[0].Packages = []),
    (s) => (s.Results[0].Packages[0].Arch = "arm64"),
    (s) => s.Results[0].Vulnerabilities.push(finding),
    (s) => s.Results.push({ Secrets: [{ RuleID: "token" }] }),
    (s) => s.Results.push({ Vulnerabilities: [{ Severity: "HIGH" }] }),
  ]) {
    const changed = structuredClone(scan);
    mutate(changed);
    assert.equal(eligibleFinding(changed, now), undefined);
  }
  for (const time of [NaN, 0, Date.parse("2027-01-21T00:00:00Z")])
    assert.equal(eligibleFinding(scan, time), undefined);
});

test("the receipt binds exact VEX bytes and cannot survive evidence loss", () => {
  const f = layoutFixture();
  try {
    const document = localeStatement({ manifest: f.image.digest });
    assert.equal(document.statements.length, 1);
    const [decision] = document.statements;
    assert.equal(decision.vulnerability.name, finding.VulnerabilityID);
    assert.equal(decision.status, "not_affected");
    assert.equal(decision.justification, "vulnerable_code_not_in_execute_path");
    assert.equal(decision.products.length, 1);
    assert.ok(decision.products[0]["@id"].includes("@" + f.image.digest + "?"));
    assert.deepEqual(decision.products[0].subcomponents, [{ "@id": pkg.Identifier.PURL }]);
    const bytes = JSON.stringify(document, null, 2) + "\n";
    const { vex } = recordVex(f.directory, bytes);
    verifyVex(f.directory, bytes, vex);
    assert.throws(() => verifyVex(f.directory, undefined, vex));
    assert.throws(() => verifyVex(f.directory, bytes, undefined));
    assert.throws(() => verifyVex(f.directory, "changed", vex));
    const file = join(f.directory, "vex.json");
    writeFileSync(file, "changed");
    assert.throws(() => verifyVex(f.directory, bytes, vex));
    unlinkSync(file);
    assert.throws(() => verifyVex(f.directory, bytes, vex));
  } finally {
    f.cleanup();
  }
});

test("even the exact CVE cannot qualify an unverified OCI layout", () => {
  const f = layoutFixture();
  try {
    const candidate = { manifest: f.image.digest, runtime: f.image, config: f.config.digest };
    assert.throws(() => assessScan(f.directory, candidate, scan, {}, now), /Unreviewed runtime/);
    assert.throws(() => assessScan(f.directory, { ...candidate, runtime: f.config }, scan, {}, now));
  } finally {
    f.cleanup();
  }
});

test("application layers cannot introduce locale data, links or conversion imports", () => {
  const f = layoutFixture();
  try {
    const bin = join(f.directory, "usr/local/bin");
    mkdirSync(bin, { recursive: true });
    const path = join(bin, "fleetiq-server");
    const elf = "\x7fELF\0libc.so.6\0";
    const layer = () => execFileSync("tar", ["-cf", "-", "usr"], { cwd: f.directory });
    writeFileSync(path, elf);
    assert.equal(verifyApplicationLayer(layer(), 0), hash(Buffer.from(elf)));
    assert.throws(() => verifyApplicationLayer(layer(), 1));
    for (const name of ["setlocale", "newlocale", "uselocale", "wcrtomb", "wcsrtombs", "iconv_open"]) {
      writeFileSync(path, elf + name + "\0");
      assert.throws(() => verifyApplicationLayer(layer(), 0), /reassessment/);
    }
    writeFileSync(path, elf);
    writeFileSync(join(bin, "locale-archive"), "unexpected");
    assert.throws(() => verifyApplicationLayer(layer(), 0), /layer entry/);
    unlinkSync(join(bin, "locale-archive"));
    unlinkSync(path);
    symlinkSync("other", path);
    assert.throws(() => verifyApplicationLayer(layer(), 0), /layer entry/);
  } finally {
    f.cleanup();
  }
});

test("the findings exit cannot hide scanner errors or unrelated reports", async (t) => {
  t.mock.timers.enable({ apis: ["Date"], now });
  for (const [code, bounded, variant] of [
    [1, false, "operational"], [42, true, "timeout"], [42, false, "missing"],
    [42, false, "wrong target"], [42, false, "extra"], [42, false, "unverified"],
  ]) {
    const f = layoutFixture();
    try {
      mkdirSync(join(f.directory, "reports"));
      const artifact = { manifest: f.image.digest, runtime: f.image, config: f.config.digest };
      const failure = new ImageToolFailure("exec", code, bounded, "command-failed");
      const execute = async (args) => {
        if (args.includes("version")) return "{}";
        assert.equal(args[args.indexOf("--exit-code") + 1], "42");
        assert.ok(args.includes("HIGH,CRITICAL"));
        assert.ok(args.includes("/dev/null"));
        assert.ok(!args.includes("--ignore-unfixed"));
        const report = structuredClone(scan);
        report.Metadata.ImageID = variant === "wrong target" ? f.image.digest : artifact.config;
        if (variant === "extra") report.Results.push({ Secrets: [{ RuleID: "token" }] });
        if (variant !== "missing")
          writeFileSync(join(f.directory, "private-scan/raw.json"), JSON.stringify(report));
        throw failure;
      };
      await assert.rejects(
        scanRuntime(f.directory, { scanner: "fixture" }, artifact,
          { container: async () => "scanner" }, execute, { reviewLocaleFinding: true }),
        variant === "unverified" ? /Unreviewed runtime/ : (error) => error === failure,
      );
    } finally {
      f.cleanup();
    }
  }
});

test("publication rejects an exception attached to a clean scan", () => {
  const f = evidenceFixture();
  try {
    f.receipt.scan.vex = "sha256:" + "a".repeat(64);
    f.save();
    assert.throws(() => validateEvidence(f.directory, f.source, f.now, f.directory),
      /Unexpected VEX/);
  } finally {
    f.cleanup();
  }
});

test("locale proof checks each Dockerfile application layer in copy order", () => {
  const dockerfile = readFileSync("Dockerfile", "utf8");
  const paths = [...dockerfile.matchAll(/^COPY --from=builder \/tmp\/\S+ \/(usr\/\S+)/gmu)]
    .map((match) => match[1]);
  assert.equal(paths.at(-1), "usr/share/fleetiq/migrations.json");
  for (const [index, path] of paths.entries()) {
    const f = layoutFixture();
    try {
      const file = join(f.directory, path);
      mkdirSync(join(file, ".."), { recursive: true });
      const layer = () => execFileSync("tar", ["-cf", "-", "usr"], { cwd: f.directory });
      const elf = "\x7fELF\0libc.so.6\0";
      const executable = index < paths.length - 1;
      writeFileSync(file, executable ? elf : "{}");
      verifyApplicationLayer(layer(), index);
      assert.throws(() => verifyApplicationLayer(layer(), index + 1));
      if (executable) {
        writeFileSync(file, elf + "setlocale\0");
        assert.throws(() => verifyApplicationLayer(layer(), index), /reassessment/);
      }
    } finally {
      f.cleanup();
    }
  }
});
