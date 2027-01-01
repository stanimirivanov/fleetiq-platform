import { applicability, reviewedFindings } from "./applicability.mjs";
import { compare } from "./comparison.mjs";
import { assertCoverage } from "./coverage.mjs";
import { scanner } from "./grype.mjs";
import { verifyLocaleAbsence } from "./locale-proof.mjs";
import { databaseFresh, ensure, hash } from "./policy.mjs";
import { assessFindings } from "./vex.mjs";

const invalid = "Incomplete or blocking Grype evidence.";

function enforceMatches(directory, image, report, locale, now) {
  const blocking = [];
  for (const f of report.findings) {
    ensure(["NEGLIGIBLE", "LOW", "MEDIUM", "HIGH", "CRITICAL"].includes(f.severity), invalid);
    if (f.type === "rust-crate") {
      ensure(report.cargo.includes("pkg:cargo/" + f.name + "@" + encodeURIComponent(f.version)), invalid);
    } else ensure(f.type === "deb", invalid);
    if (!["HIGH", "CRITICAL"].includes(f.severity)) continue;
    // The Trivy proof separately verifies this CVE, libc, image and expiry.
    if (locale && f.id === "CVE-2026-146838" && f.type === "deb" && f.name === "libc6" &&
        f.version === "2.41-12+deb13u6" && f.architecture === "amd64" &&
        f.severity === "HIGH" && f.fix === "wont-fix") continue;
    blocking.push(f);
  }
  if (!blocking.length) return;
  const reviewed = reviewedFindings(report, image, now);
  ensure(reviewed.length === blocking.length && blocking.every(f => reviewed.includes(f)), invalid);
  const proof = applicability(report, image, verifyLocaleAbsence(directory, image), now);
  return "sha256:" + hash(JSON.stringify(proof, null, 2) + "\n");
}

export function decide({ directory, image, trivy, database, grype, lock, development, now }) {
  // Always inspect the original results, even if the feed has expired.
  const locale = assessFindings(directory, image, trivy, now);
  ensure(trivy.Results.every(r =>
    (r.Secrets === undefined || Array.isArray(r.Secrets)) &&
    (r.Vulnerabilities ?? []).every(v => ["LOW", "MEDIUM", "HIGH", "CRITICAL"].includes(v.Severity))),
    "Invalid Trivy observations.");
  const fresh = databaseFresh(database, now);
  ensure(fresh || development === true, "Vulnerability database is stale or unavailable.");
  ensure(grype.scanner === scanner && grype.config === image.config &&
    grype.manifest === image.manifest, invalid);
  const evidence = { primary: fresh ? "trivy" : "grype", locale,
    grypeDigest: "sha256:" + hash(JSON.stringify(grype) + "\n") };
  if (grype.status === "unavailable") {
    ensure(fresh && grype.stage === "database" && !grype.findings && !grype.packages, invalid);
    return evidence;
  }
  ensure(/^v6\.\d+\.\d+$/.test(grype.schema), invalid);
  assertCoverage(image, grype, lock);
  const comparison = compare(trivy, grype, image, now);
  ensure(comparison.sharedPackages === grype.packages.length &&
    !comparison.differences.some(d => d.trivyOnlyPackage || d.grypeOnlyPackage), invalid);
  const grypeVex = enforceMatches(directory, image, grype, locale, now);
  return { ...evidence, grypeVex, grypeBuilt: grype.built };
}
