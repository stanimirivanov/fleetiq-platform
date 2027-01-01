/** Scan the original OCI runtime manifest without Docker export or registry credentials. */
import {
  mkdirSync,
  writeFileSync,
  readFileSync,
  rmSync,
  existsSync,
} from "node:fs";
import { join } from "node:path";
import { decide } from "./decision.mjs";
import { assessScan, eligibleFinding, recordVex } from "./vex.mjs";
import { ImageToolFailure } from "./failure.mjs";
import { docker, containerUser } from "./process.mjs";
import { validateScan, readJson, hash, ensure, DIGEST } from "./policy.mjs";
export function redactScan(scan) {
  // Keep every finding and severity; never upload matched credential bytes/code.
  for (const result of scan.Results ?? [])
    if (result.Secrets)
      result.Secrets = result.Secrets.map(({ RuleID, Severity, Category }) => ({
        RuleID,
        Severity,
        Category,
      }));
  return scan;
}
// Trivy exits nonzero for both findings and operational errors. Never infer
// findings from the exit code or print scanner output, paths or secret fields.
function scanSummary(report) {
  const examples = [];
  let vulnerabilities = 0;
  let secrets = 0;
  const field = (value, pattern) =>
    typeof value === "string" && pattern.test(value) ? value : "redacted";
  const version = (value) => field(value, /^[0-9][A-Za-z0-9.+~_-]{0,63}$/u);
  for (const result of report.Results ?? []) {
    if (Array.isArray(result.Secrets)) secrets += result.Secrets.length;
    if (!Array.isArray(result.Vulnerabilities)) continue;
    for (const finding of result.Vulnerabilities) {
      if (!["HIGH", "CRITICAL"].includes(finding?.Severity)) continue;
      vulnerabilities++;
      if (examples.length >= 5) continue;
      const id = field(finding.VulnerabilityID, /^CVE-[0-9]{4}-[0-9]{4,12}$/u);
      const name = field(finding.PkgName, /^[a-z0-9][a-z0-9.+-]{0,63}$/u);
      const fix = finding.FixedVersion ? version(finding.FixedVersion) : "unavailable";
      examples.push(
        `${finding.Severity} ${id} ${name} ${version(finding.InstalledVersion)} fix=${fix}`,
      );
    }
  }
  if (!vulnerabilities && !secrets) return "";
  return [
    `Blocking vulnerabilities=${vulnerabilities}, secret findings=${secrets}. See scan.json.`,
    ...examples,
  ].join("\n");
}

export function prepareScanLayout(directory, artifact) {
  ensure(
    DIGEST.test(artifact?.manifest) &&
      DIGEST.test(artifact?.config) &&
      artifact.runtime?.digest === artifact.manifest,
    "Scan requires the verified runtime manifest and config digests.",
  );
  // Trivy 0.76 cannot select a digest inside BuildKit's nested index. A standard
  // single-image entrypoint selects the verified descriptor without copying or
  // rewriting any blob. The published BuildKit layout remains untouched.
  const view = join(directory, "scan-layout");
  mkdirSync(join(view, "blobs"), { recursive: true });
  writeFileSync(
    join(view, "oci-layout"),
    JSON.stringify({ imageLayoutVersion: "1.0.0" }),
    { flag: "wx" },
  );
  writeFileSync(
    join(view, "index.json"),
    JSON.stringify({ schemaVersion: 2, manifests: [artifact.runtime] }),
    { flag: "wx" },
  );
  return view;
}
export async function scanRuntime(
  directory,
  tools,
  artifact,
  resources,
  execute = docker,
  { reviewLocaleFinding = false, observe, development } = {},
) {
  const view = prepareScanLayout(directory, artifact);
  if (observe) await observe(directory, view, artifact);
  const reports = join(directory, "reports");
  const privateOutput = join(directory, "private-scan");
  mkdirSync(privateOutput, { recursive: true, mode: 0o700 });
  // Match bind-mount ownership and keep raw secret-bearing output private.
  // Keep the large database on Linux scratch; only redacted JSON is retained.
  const scanner = await resources.container("scanner", [
    "--user",
    containerUser(),
    "--read-only",
    "--cap-drop",
    "ALL",
    "--security-opt",
    "no-new-privileges:true",
    "--tmpfs",
    "/tmp:rw,noexec,nosuid,size=512m",
    "--tmpfs",
    "/cache:rw,noexec,nosuid,size=4g,mode=1777",
    "--volume",
    view + ":/scan:ro",
    "--volume",
    join(directory, "layout", "blobs") + ":/scan/blobs:ro",
    "--volume",
    privateOutput + ":/private",
    "--entrypoint",
    "/bin/sleep",
    tools.scanner,
    "infinity",
  ]);
  const base = ["exec", scanner, "trivy", "--cache-dir", "/cache"];
  let failure;
  try {
    await execute(
      [
        ...base,
        "image",
        "--input",
        "/scan@" + artifact.manifest,
        "--platform",
        tools.platform,
        "--scanners",
        "vuln,secret",
        "--severity",
        "HIGH,CRITICAL",
        "--exit-code",
        reviewLocaleFinding ? "42" : "1",
        "--ignorefile",
        "/dev/null",
        "--list-all-pkgs",
        "--format",
        "json",
        "--output",
        "/private/raw.json",
        "--timeout",
        "10m",
        "--skip-version-check",
        "--no-progress",
      ],
      { timeout: 660_000 },
    );
  } catch (error) {
    failure = error;
  } finally {
    const raw = join(privateOutput, "raw.json");
    if (existsSync(raw)) {
      try {
        const report = redactScan(readJson(raw));
        writeFileSync(
          join(reports, "scan.json"),
          JSON.stringify(report, null, 2) + "\n",
        );
        if (failure instanceof ImageToolFailure && report.Metadata?.ImageID === artifact.config) {
          const summary = scanSummary(report);
          if (summary) failure.message += "\n" + summary;
        }
      } finally {
        rmSync(raw);
      }
    }
  }
  // Reserve 42 for findings. Never waive an operational exit, timeout,
  // truncated report, secret, second finding or mismatched scanner target.
  if (failure && !(reviewLocaleFinding && failure instanceof ImageToolFailure &&
      failure.details.operation === "exec" && failure.details.exitCode === 42 &&
      !failure.details.bounded && failure.details.category === "command-failed" &&
      existsSync(join(reports, "scan.json")))) throw failure;
  const scan = readJson(join(reports, "scan.json"));
  if (failure && (scan.Metadata?.ImageID !== artifact.config ||
      !eligibleFinding(scan, Date.now()))) throw failure;
  const database = JSON.parse(
    await execute([...base, "version", "--format", "json"]),
  );
  writeFileSync(join(reports, "scanner.json"), JSON.stringify(database, null, 2) + "\n", { flag: "wx" });
  let vex;
  let decision;
  if (typeof development === "boolean") {
    const { locale, ...receipt } = decide({
      directory, image: artifact, trivy: scan, database, development, now: Date.now(),
      grype: readJson(join(reports, "grype.json")), lock: readFileSync("Cargo.lock", "utf8"),
    });
    ensure(Boolean(locale) === Boolean(failure), "Scanner exit differs from runtime evidence.");
    decision = receipt;
    vex = recordVex(reports, locale);
    console.log("Primary vulnerability scanner=" + decision.primary);
  } else if (failure) {
    const bytes = assessScan(directory, artifact, scan, database, Date.now());
    ensure(bytes, "Missing runtime VEX decision.");
    vex = recordVex(reports, bytes);
    console.log("CVE-2026-146838 assessed not affected for this runtime. See vex.json and scan.json.");
  } else {
    validateScan(scan, database, Date.now(), artifact.config);
  }
  return {
    outcome: "passed",
    ...(decision && { decision }),
    ...vex,
    digest: "sha256:" + hash(readFileSync(join(reports, "scan.json"))),
    tool: tools.scanner,
    database_updated_at: database.VulnerabilityDB.UpdatedAt,
  };
}
