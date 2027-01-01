import { debian as trivyKey } from "./comparison.mjs";
import { join } from "node:path";
import { containerUser, docker } from "./process.mjs";
import { DIGEST, ensure } from "./policy.mjs";

// Secret detection must remain available when the vulnerability feed is down.
export async function scanSecrets(directory, view, artifact, tools, execute = docker) {
  const raw = await execute([
    "run", "--rm", "--network", "none", "--read-only", "--cap-drop=ALL",
    "--user", containerUser(), "--security-opt=no-new-privileges",
    "--tmpfs", "/tmp:rw,noexec,nosuid,size=512m",
    "-v", view + ":/scan:ro", "-v", join(directory, "layout", "blobs") + ":/scan/blobs:ro",
    tools.scanner, "--cache-dir", "/tmp/cache", "image", "--input", "/scan@" + artifact.manifest,
    "--platform", tools.platform, "--scanners", "secret", "--offline-scan",
    "--skip-version-check", "--ignorefile", "/dev/null", "--exit-code", "42",
    "--format", "json", "--no-progress",
  ], { timeout: 660000 });
  const scan = JSON.parse(raw);
  ensure(DIGEST.test(artifact.manifest) && DIGEST.test(artifact.config) &&
    scan.SchemaVersion === 2 && scan.ArtifactType === "container_image" &&
    scan.Trivy?.Version === "0.76.0" && scan.Metadata?.ImageID === artifact.config &&
    scan.Results?.some(r => r.Class === "os-pkgs" && r.Type === "debian" && r.Packages?.length) &&
    scan.Results.every(r => r.Secrets === undefined || (Array.isArray(r.Secrets) && !r.Secrets.length)),
    "Incomplete or blocking secret scan.");
  return { manifest: artifact.manifest, config: artifact.config, tool: tools.scanner, outcome: "passed" };
}

function purls(statement, prefix) {
  return statement.json.predicate.packages.flatMap(p => p.externalRefs ?? [])
    .filter(r => r.referenceType === "purl" && r.referenceLocator.startsWith(prefix))
    .map(r => r.referenceLocator);
}

function identical(actual, expected) {
  ensure(actual.length > 0 && new Set(actual).size === actual.length &&
    JSON.stringify([...actual].sort()) === JSON.stringify([...expected].sort()),
    "Incomplete scanner package coverage.");
}

export function assertCoverage(image, report, lock, trivy) {
  const debian = purls(image.sbom, "pkg:deb/debian/").map(purl => {
    const url = new URL(purl);
    return decodeURIComponent(url.pathname.slice("deb/debian/".length)) + "/" + url.searchParams.get("arch");
  });
  const os = trivy.Results.filter(r => r.Class === "os-pkgs");
  ensure(os.length === 1 && os[0].Type === "debian", "Incomplete Trivy inventory.");
  identical(os[0].Packages.map(p => trivyKey(p).replace("/", "@")), debian);
  if (report) identical(report.packages.map(p => {
    ensure(p.type === "deb", "Unexpected package type.");
    return p.name + "@" + p.version + "/" + p.architecture;
  }), debian);
  // Only external crates have package URLs. Workspace crates are checked by CI.
  const expected = [];
  for (const block of lock.split(/^\[\[package\]\]$/m).slice(1)) {
    const name = block.match(/^name = "([\w-]+)"$/m)?.[1];
    const version = block.match(/^version = "([\w.+-]+)"$/m)?.[1];
    ensure(name && version, "Invalid Cargo.lock entry.");
    if (!/^source = /m.test(block)) continue;
    ensure(/^source = "registry\+https:\/\/github\.com\/rust-lang\/crates\.io-index"$/m.test(block),
      "Unreviewed Cargo source.");
    expected.push("pkg:cargo/" + name + "@" + encodeURIComponent(version));
  }
  if (report) identical(report.cargo, expected);
  identical(purls(image.builder, "pkg:cargo/"), expected);
}
