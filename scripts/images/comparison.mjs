/** Debian HIGH/CRITICAL diagnostics, never qualification or release evidence. */
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { databaseTime, DIGEST, ensure, readJson, validateDatabase } from "./policy.mjs";
import { scanner } from "./grype.mjs";

const invalid = "Incomplete scanner comparison.";
function field(value) {
  ensure(typeof value === "string" && /^[a-z0-9][a-z0-9.+~_:@-]{0,191}$/i.test(value), invalid);
  return value;
}
const key = (name, version, arch) => [name, version, arch].map(field).join("/");
function inventory(rows) {
  const keys = new Set(rows);
  ensure(keys.size && keys.size === rows.length, invalid);
  return keys;
}
export function debian(p) {
  const epoch = p.Epoch ?? 0;
  ensure(Number.isSafeInteger(epoch) && epoch >= 0, invalid);
  const version = (epoch ? epoch + ":" : "") + field(p.Version) +
    (p.Release ? "-" + field(p.Release) : "");
  return key(p.Name, version, p.Arch);
}
function findings(rows, packages) {
  const result = new Map();
  for (const { pkg, id, severity, fixed } of rows) {
    const identity = pkg + "/" + field(id);
    ensure(["UNKNOWN", "NEGLIGIBLE", "LOW", "MEDIUM", "HIGH", "CRITICAL"].includes(severity), invalid);
    ensure(packages.has(pkg) && !result.has(identity), invalid);
    result.set(identity, { severity: field(severity), fixed });
  }
  return result;
}

export function compare(trivy, grype, image, now = Date.now()) {
  const age = now - databaseTime(grype.built);
  ensure(DIGEST.test(image.config) && DIGEST.test(image.manifest) &&
    grype.status === "observed" && grype.scanner === scanner &&
    grype.config === image.config && grype.manifest === image.manifest &&
    age >= 0 && age <= 86400000 && trivy.SchemaVersion === 2 &&
    trivy.Metadata?.ImageID === image.config && trivy.Metadata.OS?.Family === "debian", invalid);
  ensure(grype.blocking === grype.findings.filter(
    f => ["HIGH", "CRITICAL"].includes(f.severity)).length, invalid);
  const os = trivy.Results.filter(r => r.Class === "os-pkgs");
  ensure(os.length === 1 && os[0].Type === "debian", invalid);
  const left = inventory(os[0].Packages.map(debian));
  const right = inventory(grype.packages.map(p => {
    ensure(p.type === "deb", invalid);
    return key(p.name, p.version, p.architecture);
  }));
  const a = findings((os[0].Vulnerabilities ?? []).map(v => {
    const prefix = field(v.PkgName) + "/" + field(v.InstalledVersion) + "/";
    const arch = new URLSearchParams(v.PkgIdentifier?.PURL?.split("?")[1]).get("arch");
    const keys = [...left].filter(k => k.startsWith(prefix) && (!arch || k === prefix + arch));
    ensure(keys.length === 1, invalid);
    return { pkg: keys[0], id: v.VulnerabilityID, severity: v.Severity, fixed: Boolean(v.FixedVersion) };
  }), left);
  const b = findings(grype.findings.filter(f => f.type === "deb").map(f => ({
    pkg: key(f.name, f.version, f.architecture), id: f.id,
    severity: f.severity, fixed: f.fix === "fixed",
  })), right);
  const differences = [];
  for (const pkg of left) if (!right.has(pkg)) differences.push({ trivyOnlyPackage: pkg });
  for (const pkg of right) if (!left.has(pkg)) differences.push({ grypeOnlyPackage: pkg });
  let sharedFindings = 0;
  for (const id of new Set([...a.keys(), ...b.keys()])) {
    const trivyFinding = a.get(id);
    const grypeFinding = b.get(id);
    if (![trivyFinding, grypeFinding].some(f => ["HIGH", "CRITICAL"].includes(f?.severity))) continue;
    if (trivyFinding && grypeFinding) sharedFindings++;
    if (trivyFinding?.severity !== grypeFinding?.severity || trivyFinding?.fixed !== grypeFinding?.fixed)
      differences.push({ id, trivy: trivyFinding ?? null, grype: grypeFinding ?? null });
  }
  return { advisoryOnly: true, config: image.config, manifest: image.manifest,
    sharedPackages: [...left].filter(k => right.has(k)).length, sharedFindings, differences };
}

export function recordComparison(reports, artifact, now = Date.now()) {
  const result = { advisoryOnly: true, status: "incomplete" };
  try {
    Object.assign(result, compare(readJson(join(reports, "scan.json")),
      readJson(join(reports, "grype.json")), artifact, now));
    validateDatabase(readJson(join(reports, "scanner.json")), now);
    result.status = result.differences.length ? "differences" : "observed";
  } catch {
    // Preserve useful diagnostic counts when Trivy rejected its database.
    // Never copy raw scanner errors, paths, or credentials into the artifact.
  }
  writeFileSync(join(reports, "comparison.json"), JSON.stringify(result) + "\n", { flag: "wx" });
  console.log("Advisory Debian comparison=" + result.status);
}
