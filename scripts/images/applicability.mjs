/** Advisory evidence only. Never filter either scanner's findings. */
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { verifyLocaleAbsence } from "./locale-proof.mjs";
import { scanner } from "./grype.mjs";
import { DIGEST, ensure, hash, IMAGE, SOURCE, readJson } from "./policy.mjs";

const reviewed = "2027-01-01T00:00:00Z";
const expires = "2027-01-31T00:00:00Z";
const gcc = ["gcc-14-base", "libgcc-s1"];
const invalid = "Grype applicability requires reassessment.";

export function reviewedFindings(report, image, now) {
  const age = now - Date.parse(report.built);
  ensure(now >= Date.parse(reviewed) && now < Date.parse(expires) &&
    age >= 0 && age <= 86400000 && report.status === "observed" &&
    report.scanner === scanner && /^v6\.\d+\.\d+$/.test(report.schema) &&
    DIGEST.test(image.config) && DIGEST.test(image.manifest) &&
    report.config === image.config && report.manifest === image.manifest &&
    report.blocking === report.findings.filter(f => ["HIGH", "CRITICAL"].includes(f.severity)).length,
    invalid);
  const selected = [];
  for (const name of [...gcc, "libc6"]) {
    const libc = name === "libc6";
    const version = libc ? "2.41-12+deb13u6" : "14.2.0-19";
    const exact = p => p.version === version && p.architecture === "amd64" && p.type === "deb";
    const packages = report.packages.filter(p => p.name === name);
    ensure(packages.length === 1 && exact(packages[0]), invalid);
    for (const id of libc ? ["CVE-2026-146837"] : ["CVE-2026-95619", "CVE-2026-102010"]) {
      const matches = report.findings.filter(f => f.name === name && f.id === id);
      ensure(matches.length === 1 && exact(matches[0]) &&
        matches[0].severity === "HIGH" && matches[0].fix === "wont-fix", invalid);
      selected.push(matches[0]);
    }
  }
  return selected;
}

// Hash of newline-separated SHA-256 digests in Dockerfile order. This also covers
// static and inlined code that cannot be excluded from a symbol list alone.
const programs = "8e0379bbf92edb67ba688f82f7c3a4b4912ce5f377ca253a9de433c1f2545235";

export function applicability(report, image, binaries, now) {
  ensure(binaries.length === 5 && hash(binaries.join("\n")) === programs, invalid);
  const findings = reviewedFindings(report, image, now);
  const product = "pkg:oci/fleetiq-platform@" + image.manifest + "?repository_url=" + encodeURIComponent(IMAGE);
  return {
    "@context": "https://openvex.dev/ns/v0.2.0",
    "@id": SOURCE + "/vex/grype/" + image.manifest + "/" + reviewed,
    author: "FleetIQ platform image qualification",
    timestamp: reviewed,
    version: 1,
    statements: findings.map(({ name, version, id }) => {
      const libc = name === "libc6";
      const purl = "pkg:deb/debian/" + name + "@" + encodeURIComponent(version) +
        "?arch=amd64&distro=debian-13.8";
      return {
        vulnerability: { name: id, "@id": "https://www.cve.org/CVERecord?id=" + id },
        products: [{ "@id": product, subcomponents: [{ "@id": purl }] }],
        status: "not_affected",
        justification: libc ? "vulnerable_code_not_in_execute_path" : "vulnerable_code_not_present",
        impact_statement: (libc
          ? "Reviewed binaries have no catopen callers. Only valid with LANG=C, no locale overrides, external catalogs or additional native code."
          : "Reviewed libraries and programs exclude the affected libstdc++ implementation and templates.") +
          " Reassess before " + expires + ".",
      };
    }),
  };
}

export function recordApplicability(directory, artifact, now = Date.now()) {
  const reports = join(directory, "reports");
  const result = { advisoryOnly: true, status: "under_investigation", reviewed, expires,
    manifest: artifact.manifest, config: artifact.config };
  let bytes;
  try {
    const report = readJson(join(reports, "grype.json"));
    result.stage = "runtime";
    ensure(report.status === "observed", invalid);
    const binaries = verifyLocaleAbsence(directory, artifact);
    result.stage = "assessment";
    const document = applicability(report, artifact, binaries, now);
    bytes = JSON.stringify(document, null, 2) + "\n";
    Object.assign(result, { status: "assessed", stage: "complete", binaries,
      databaseBuilt: report.built, vex: "sha256:" + hash(bytes) });
  } catch {
    // No document for partial evidence. Keep raw tool errors out of reports.
    result.stage ??= "observation";
  }
  if (bytes) writeFileSync(join(reports, "grype-vex.json"), bytes, { flag: "wx" });
  writeFileSync(join(reports, "applicability.json"), JSON.stringify(result) + "\n", { flag: "wx" });
  console.log("Advisory Grype applicability=" + result.status);
}
