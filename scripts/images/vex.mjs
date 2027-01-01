/** One product-specific OpenVEX decision. No caller-supplied policy or ignore file. */
import { lstatSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { verifyLocaleAbsence } from "./locale-proof.mjs";
import { IMAGE, ensure, hash, validateDatabase, validateFindings } from "./policy.mjs";

const cve = "CVE-2026-146838";
const version = "2.41-12+deb13u6";
const purl = "pkg:deb/debian/libc6@2.41-12%2Bdeb13u6?arch=amd64&distro=debian-13.8";
const reviewed = "2026-12-22T00:00:00Z";
const expires = "2027-01-21T00:00:00Z";

export function eligibleFinding(scan, now) {
  const os = scan.Metadata?.OS;
  if (!(now >= Date.parse(reviewed) && now < Date.parse(expires)) ||
      os?.Family !== "debian" || os.Name !== "13.8") return;
  let candidate;
  for (const result of scan.Results) {
    if (result.Secrets?.length) return;
    for (const v of result.Vulnerabilities ?? []) {
      if (candidate || result.Class !== "os-pkgs" || result.Type !== "debian" ||
          v.VulnerabilityID !== cve || v.Severity !== "HIGH" ||
          v.Status !== "affected" || v.DataSource?.ID !== "debian" ||
          v.FixedVersion !== undefined || v.PkgName !== "libc6" ||
          v.InstalledVersion !== version || v.PkgID !== "libc6@" + version ||
          v.PkgIdentifier?.PURL !== purl) return;
      const packages = result.Packages?.filter((p) => p.Name === "libc6");
      if (packages?.length !== 1 || packages[0].ID !== v.PkgID ||
          packages[0].Arch !== "amd64" || packages[0].Identifier?.PURL !== purl) return;
      candidate = v;
    }
  }
  return candidate;
}

export function localeStatement(artifact) {
  return {
    "@context": "https://openvex.dev/ns/v0.2.0",
    "@id": "https://github.com/stanimirivanov/fleetiq-platform/vex/" + cve + "/" + artifact.manifest,
    author: "FleetIQ platform image qualification",
    timestamp: reviewed,
    version: 1,
    statements: [{
      vulnerability: { name: cve, "@id": "https://www.cve.org/CVERecord?id=" + cve },
      products: [{
        "@id": "pkg:oci/fleetiq-platform@" + artifact.manifest + "?repository_url=" + encodeURIComponent(IMAGE),
        subcomponents: [{ "@id": purl }],
      }],
      status: "not_affected",
      justification: "vulnerable_code_not_in_execute_path",
      impact_statement: "The reviewed linux/amd64 image lacks compiled CP1255 and CP1258 locales. " +
        "No external locale data, locale overrides or additional native code permitted. " +
        "Reassess before " + expires + ".",
    }],
  };
}

// Preserve the complete redacted scan. Only the exact object checked above
// can be excluded from the temporary view passed to the original validator.
export function assessScan(directory, artifact, scan, database, now) {
  const bytes = assessFindings(directory, artifact, scan, now);
  validateDatabase(database, now);
  return bytes;
}

export function assessFindings(directory, artifact, scan, now) {
  const candidate = eligibleFinding(scan, now);
  if (!candidate) {
    validateFindings(scan, artifact.config);
    return;
  }
  verifyLocaleAbsence(directory, artifact);
  const Results = scan.Results.map((result) => ({
    ...result,
    Vulnerabilities: result.Vulnerabilities?.filter((v) => v !== candidate),
  }));
  validateFindings({ ...scan, Results }, artifact.config);
  return JSON.stringify(localeStatement(artifact), null, 2) + "\n";
}

export function recordVex(reports, bytes) {
  if (!bytes) return {};
  writeFileSync(join(reports, "vex.json"), bytes, { flag: "wx" });
  return { vex: "sha256:" + hash(bytes) };
}

export function verifyVex(reports, bytes, digest) {
  if (!bytes) return ensure(digest === undefined, "Unexpected VEX exception.");
  const path = join(reports, "vex.json");
  const stat = lstatSync(path);
  ensure(digest === "sha256:" + hash(bytes) && stat.isFile() &&
    stat.size === Buffer.byteLength(bytes) && readFileSync(path, "utf8") === bytes,
    "Runtime VEX evidence differs.");
}
