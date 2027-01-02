/** Independent observations only. Never return a qualification decision. */
import { copyFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { ImageToolFailure } from "./failure.mjs";
import { databaseTime, DIGEST, ensure, readJson } from "./policy.mjs";
import { containerUser, docker } from "./process.mjs";

export const scanner = "anchore/grype:v0.124.0@sha256:4a04a5aa499cf7b31034a7a64adc098d642ab35b76535db878503dfacf8e9a77";
const invalid = "Incomplete Grype evidence.";

function field(value) {
  ensure(typeof value === "string" && /^[a-z0-9][a-z0-9.+~_:@-]{0,191}$/i.test(value), invalid);
  return value;
}

function identity({ name, version, type, architecture }) {
  return { name: field(name), version: field(version), type: field(type),
    architecture: field(architecture || "unknown") };
}

export function summarize(report, catalog, artifact, now = Date.now()) {
  const { descriptor, source, matches } = report;
  const status = descriptor?.db?.status;
  ensure(descriptor?.name === "grype" && descriptor.version === "0.124.0" &&
    status?.valid === true && /^v6\.\d+\.\d+$/.test(status.schemaVersion), invalid);
  const age = now - databaseTime(status.built);
  ensure(age >= 0 && age <= 86400000, invalid);
  ensure(DIGEST.test(artifact.manifest) && DIGEST.test(artifact.config) &&
    source?.type === "image" && source.target?.manifestDigest === artifact.manifest &&
    source.target.imageID === artifact.config && source.target.architecture === "amd64" &&
    report.distro?.name === "debian" && Array.isArray(matches) &&
    !report.ignoredMatches?.length && catalog.bomFormat === "CycloneDX", invalid);
  // Matches alone omit packages with no known vulnerabilities.
  ensure(catalog.components.every(c => ["file", "operating-system"].includes(c.type) ||
    c.purl?.startsWith("pkg:deb/debian/")), invalid);
  const packages = catalog.components.filter(c => c.purl?.startsWith("pkg:deb/debian/"))
    .map(c => {
      const arch = new URL(c.purl).searchParams.get("arch");
      ensure(arch, invalid);
      return identity({ ...c, type: "deb", architecture: arch });
    });
  ensure(packages.length > 0, invalid);
  const findings = sanitize(matches);
  return {
    status: "observed", scanner, manifest: artifact.manifest, config: artifact.config,
    built: new Date(status.built).toISOString(), schema: status.schemaVersion,
    packages, findings,
    blocking: findings.filter(f => ["HIGH", "CRITICAL"].includes(f.severity)).length,
  };
}

function sanitize(matches) {
  return matches.map(({ artifact: pkg, vulnerability: v }) => ({
    ...identity(pkg), id: field(v.id), severity: field(v.severity).toUpperCase(),
    fix: field(v.fix?.state ?? "unknown"),
  }));
}

export function combine(runtime, rust, catalog) {
  const db = rust.descriptor?.db?.status;
  ensure(rust.descriptor?.name === "grype" && rust.descriptor.version === "0.124.0" &&
    db?.valid === true && db.schemaVersion === runtime.schema &&
    new Date(databaseTime(db.built)).toISOString() === runtime.built && !rust.ignoredMatches?.length &&
    rust.source?.type === "directory" && rust.source.target === "/src" &&
    catalog.bomFormat === "CycloneDX", invalid);
  const cargo = catalog.components.filter(c => c.purl?.startsWith("pkg:cargo/")).map(c => {
    ensure(/^pkg:cargo\/[\w-]+@[\w.+%-]+$/.test(c.purl), invalid);
    return c.purl;
  });
  const findings = [...runtime.findings, ...sanitize(rust.matches)];
  return { ...runtime, cargo, findings,
    blocking: findings.filter(f => ["HIGH", "CRITICAL"].includes(f.severity)).length };
}

// Match only the pinned updater's complete listing error. Docker diagnostics
// and mixed or truncated failures cannot establish an advisory outage.
export function updaterFailure(stderr) {
  const lines = stderr.split("\n");
  const prefix = 'unable to update vulnerability database: check for vulnerability database update failed: ' +
    'unable to download listing: Get "https://grype.anchore.io/databases/v6/latest.json": ';
  if (lines.length !== 3 || lines[2] ||
      !/^\[\d+\]  WARN unable to check for vulnerability database update$/.test(lines[0]))
    return "command-failed";
  const error = lines[1].replace(/^\[\d+\] ERROR /, "");
  if (error === lines[1] || !error.startsWith(prefix)) return "command-failed";
  const cause = error.slice(prefix.length);
  const dns = /^dial tcp: lookup grype\.anchore\.io on [\d.]+:53: (?:dial udp [\d.]+:53: connect: network is unreachable|no such host)$/;
  const connection = /^dial tcp [\d.]+:443: (?:i\/o timeout|connect: (?:connection refused|network is unreachable))$/;
  return dns.test(cause) || connection.test(cause) || cause === "net/http: TLS handshake timeout"
    ? "updater-network" : "command-failed";
}

export async function advisory(directory, view, artifact, execute = docker) {
  const options = [
    "run", "--rm", "--read-only", "--cap-drop=ALL", "--security-opt=no-new-privileges",
    "--user", containerUser(), "--tmpfs", "/tmp:rw,noexec,nosuid,size=1g,mode=1777",
    "-e", "GRYPE_CHECK_FOR_APP_UPDATE=false", "-e", "GRYPE_DB_CACHE_DIR=/db",
    "-e", "GRYPE_DB_MAX_ALLOWED_BUILT_AGE=24h",
  ];
  let scratch;
  let stage = "setup";
  let result;
  try {
    scratch = mkdtempSync(join(directory, "grype-"));
    const db = join(scratch, "db");
    const out = join(scratch, "out");
    mkdirSync(db);
    mkdirSync(out);
    await execute(["pull", scanner], { timeout: 360000 });
    stage = "database";
    // Only the updater gets network access. It cannot see the runtime or reports.
    await execute([...options, "--pull=never", "-v", db + ":/db", scanner, "db", "update"],
      { timeout: 360000, classifyFailure: updaterFailure });
    stage = "scan";
    const raw = await execute([
      ...options, "--pull=never", "--network", "none", "-e", "GRYPE_DB_AUTO_UPDATE=false",
      "-v", db + ":/db:ro", "-v", view + ":/scan:ro",
      "-v", join(directory, "layout", "blobs") + ":/scan/blobs:ro",
      "-v", out + ":/out", scanner, "oci-dir:/scan",
      "-o", "json", "-o", "cyclonedx-json=/out/catalog.json",
    ], { timeout: 300000 });
    stage = "evidence";
    const runtime = summarize(JSON.parse(raw), readJson(join(out, "catalog.json")), artifact);
    const src = join(scratch, "src");
    mkdirSync(src);
    copyFileSync("Cargo.lock", join(src, "Cargo.lock"));
    const rust = await execute([
      ...options, "--pull=never", "--network", "none", "-e", "GRYPE_DB_AUTO_UPDATE=false",
      "-v", db + ":/db:ro", "-v", src + ":/src:ro", "-v", out + ":/out",
      scanner, "dir:/src", "-o", "json", "-o", "cyclonedx-json=/out/rust.json",
    ], { timeout: 300000 });
    result = combine(runtime, JSON.parse(rust), readJson(join(out, "rust.json")));
  } catch (error) {
    const outage = stage === "database" && error instanceof ImageToolFailure &&
      error.details.operation === "run" && error.details.exitCode === 1 &&
      error.details.bounded === false && error.details.category === "updater-network";
    result = { status: "unavailable", stage, scanner,
      ...(outage ? { reason: "updater-network" } : {}),
      manifest: artifact.manifest, config: artifact.config };
  } finally {
    if (scratch) rmSync(scratch, { recursive: true });
  }
  writeFileSync(join(directory, "reports", "grype.json"),
    JSON.stringify(result) + "\n", { flag: "wx" });
  console.log(result.status === "observed"
    ? "Advisory Grype HIGH/CRITICAL matches=" + result.blocking
    : "Advisory Grype unavailable at " + result.stage);
}
