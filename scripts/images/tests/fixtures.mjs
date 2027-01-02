import { mkdtempSync, readFileSync, mkdirSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve, sep } from "node:path";
import { scanner } from "../grype.mjs";
import { inspectLayout } from "../oci.mjs";
import { hash, CHECKS } from "../policy.mjs";
export function layoutFixture(overrides = {}) {
  const directory = mkdtempSync(join(tmpdir(), "fleetiq-image-oci-"));
  const root = resolve(directory);
  const parent = resolve(tmpdir());
  if (!root.startsWith(parent + sep))
    throw new Error("Fixture escaped its temporary parent.");
  const layout = join(root, "layout");
  mkdirSync(join(layout, "blobs", "sha256"), { recursive: true });
  writeFileSync(join(layout, "oci-layout"), JSON.stringify({ imageLayoutVersion: "1.0.0" }));
  const revision = "a".repeat(40);
  const blob = (object) => {
    const bytes = Buffer.from(JSON.stringify(object));
    const digest = "sha256:" + hash(bytes);
    writeFileSync(join(layout, "blobs", "sha256", digest.slice(7)), bytes);
    return {
      mediaType: object.manifests ? "application/vnd.oci.image.index.v1+json"
        : object.predicateType ? "application/vnd.in-toto+json"
        : object.architecture ? "application/vnd.oci.image.config.v1+json"
        : "application/vnd.oci.image.manifest.v1+json",
      digest,
      size: bytes.length,
    };
  };
  const config = blob({
    os: "linux",
    architecture: "amd64",
    config: {
      User: "10001:10001",
      Env: ["PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
        "SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt", "FLEETIQ_BIND_ADDRESS=0.0.0.0:8080", "LANG=C"],
      ...overrides,
      Entrypoint: ["/usr/local/bin/fleetiq-server"],
      Cmd: ["serve", "--check-schema"],
      Labels: {
        "org.opencontainers.image.revision": revision,
        "org.opencontainers.image.source":
          "https://github.com/stanimirivanov/fleetiq-platform",
      },
    },
  });
  const image = {
    ...blob({ schemaVersion: 2, config, layers: [] }),
    platform: { os: "linux", architecture: "amd64" },
  };
  const statement = (predicateType, predicate) => ({
    _type: "https://in-toto.io/Statement/v0.1",
    subject: [{ name: "image", digest: { sha256: image.digest.slice(7) } }],
    predicateType,
    predicate,
  });
  const sbom = blob(
    statement("https://spdx.dev/Document", {
      name: "sbom",
      packages: [
        {
          name: "libc6",
          externalRefs: [
            {
              referenceType: "purl",
              referenceLocator: "pkg:deb/debian/libc6@2.41?arch=amd64",
            },
          ],
        },
      ],
    }),
  );
  const buildSbom = blob(
    statement("https://spdx.dev/Document", {
      name: "sbom-builder",
      packages: [
        {
          name: "serde",
          externalRefs: [
            {
              referenceType: "purl",
              referenceLocator: "pkg:cargo/serde@1.0.229",
            },
          ],
        },
      ],
    }),
  );
  const provenance = blob(
    statement("https://slsa.dev/provenance/v1", {
      runDetails: {
        metadata: {
          buildkit_metadata: {
            vcs: {
              revision,
              source: "https://github.com/stanimirivanov/fleetiq-platform.git",
            },
          },
        },
      },
    }),
  );
  const attestation = {
    ...blob({ schemaVersion: 2, layers: [sbom, buildSbom, provenance] }),
    platform: { os: "unknown", architecture: "unknown" },
    annotations: {
      "vnd.docker.reference.type": "attestation-manifest",
      "vnd.docker.reference.digest": image.digest,
    },
  };
  const index = blob({ schemaVersion: 2, manifests: [image, attestation] });
  writeFileSync(
    join(layout, "index.json"),
    JSON.stringify({ schemaVersion: 2, manifests: [index] }),
  );
  return {
    directory,
    layout,
    revision,
    index,
    image,
    config,
    sbom,
    buildSbom,
    provenance,
    attestation,
    blob,
    cleanup: () => rmSync(root, { recursive: true }),
  };
}

export function evidenceFixture() {
  const fixture = layoutFixture();
  const artifact = inspectLayout(fixture.layout, fixture.revision);
  const reports = join(fixture.directory, "reports");
  mkdirSync(reports);
  mkdirSync(join(fixture.directory, "migrations"));
  const sql = "CREATE SCHEMA example;\n";
  writeFileSync(
    join(fixture.directory, "migrations", "0001_create_example.sql"),
    sql,
  );
  const source = {
    repository: "stanimirivanov/fleetiq-platform",
    revision: fixture.revision,
    dirty: false,
    fingerprint: "sha256:" + "f".repeat(64),
  };
  const now = Date.parse("2026-10-18T12:00:00Z");
  writeFileSync(join(fixture.directory, "Cargo.lock"), '[[package]]\nname = "serde"\nversion = "1.0.229"\nsource = "registry+https://github.com/rust-lang/crates.io-index"\n');
  const values = {
    grype: { status: "unavailable", stage: "database", reason: "updater-network", scanner,
      manifest: artifact.manifest, config: artifact.config },
    migrations: {
      format: "fleetiq-migrations.v1",
      checksum_algorithm: "sha384",
      migrations: [
        {
          version: "1",
          description: "create example",
          checksum: hash(sql, "sha384"),
        },
      ],
    },
    scan: {
      SchemaVersion: 2,
      Metadata: { ImageID: artifact.config, OS: { Family: "debian" } },
      Results: [{ Class: "os-pkgs", Type: "debian", Packages: [{ Name: "libc6", Version: "2.41", Arch: "amd64" }] }],
    },
    scanner: {
      Version: "0.76.0",
      VulnerabilityDB: {
        Version: 2,
        UpdatedAt: "2026-10-18T10:00:00Z",
        NextUpdate: "2026-10-18T16:00:00Z",
      },
    },
  };
  for (const [name, value] of Object.entries(values))
    writeFileSync(join(reports, name + ".json"), JSON.stringify(value));
  for (const name of ["sbom", "provenance"])
    writeFileSync(join(reports, name + ".json"), artifact[name].bytes);
  const digest = (name) =>
    "sha256:" + hash(readFileSync(join(reports, name + ".json")));
  const tool = JSON.parse(readFileSync("scripts/images/tools.json")).scanner;
  const receipt = {
    format: "fleetiq-image-qualification.v1",
    outcome: "passed",
    source,
    platform: "linux/amd64",
    image: {
      digest: artifact.digest,
      config: artifact.config,
      manifest: artifact.manifest,
    },
    checks: CHECKS,
    secrets: { outcome: "passed", tool, manifest: artifact.manifest, config: artifact.config },
    scan: { outcome: "passed", tool, digest: digest("scan"),
      decision: { primary: "trivy", trivyDatabaseDigest: "sha256:" + hash(JSON.stringify(values.scanner)),
        grypeDigest: "sha256:" + hash(JSON.stringify(values.grype) + "\n") } },
    inventory: { count: 1, digest: digest("migrations") },
    sbom: { digest: digest("sbom") },
    provenance: { digest: digest("provenance") },
  };
  const save = () =>
    writeFileSync(join(reports, "qualification.json"), JSON.stringify(receipt));
  save();
  return { ...fixture, source, reports, receipt, values, now, save };
}
