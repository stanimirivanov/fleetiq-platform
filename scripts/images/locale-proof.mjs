/** Verify the exact OCI filesystem without starting the image or unpacking paths. */
import { spawnSync } from "node:child_process";
import { readFileSync, lstatSync } from "node:fs";
import { join } from "node:path";
import { gunzipSync } from "node:zlib";
import { DIGEST, ensure, hash } from "./policy.mjs";

// Ordered uncompressed layer identities of the reviewed amd64 base-nossl
// (no locale archive, LC_CTYPE data or i18n sources). See image-publication.md.
const base = "6d8461851bf6c740d954b2ca16b58ff199abd434e3f4d21e3ac11b8e40540da1";
const libraries = "f38993a2f17233bb9b3a44712239bc0862cb69918f789af21bd322d07e781b22";
const programs = ["server", "protocol-admission", "protocol-decode", "protocol-record", "protocol-live"];
const applicationStart = 23; // 14 base layers and nine reviewed library overlays.
const layerCount = applicationStart + programs.length + 1; // Final migration inventory.
const limit = 64 * 1024 * 1024;

function tar(input, ...args) {
  const result = spawnSync("tar", args, {
    input, timeout: 10000, maxBuffer: limit,
    env: { PATH: "/usr/bin:/bin", LC_ALL: "C", TZ: "UTC" },
  });
  ensure(result.status === 0 && !result.error && !result.stderr.length,
    "Cannot verify runtime layer inventory.");
  return result.stdout;
}

export function verifyApplicationLayer(bytes, index) {
  ensure(Number.isInteger(index) && index >= 0 && index <= programs.length, "Unexpected application layer.");
  const executable = index < programs.length;
  const path = executable ? "usr/local/bin/fleetiq-" + programs[index] : "usr/share/fleetiq/migrations.json";
  const names = tar(bytes, "-itvf", "-", "--numeric-owner", "--quoting-style=escape")
    .toString().split("\n").slice(0, -1);
  const parts = path.split("/");
  ensure(names.length === parts.length && names.every((line, i) => {
    const file = i === parts.length - 1;
    const name = file ? path : parts.slice(0, i + 1).join("/") + "/";
    return line.startsWith(file ? "-" : "d") && line.replace(/^\S+ +\d+\/\d+ +\d+ \d{4}-\d{2}-\d{2} \d{2}:\d{2} /u, "") === name;
  }), "Unexpected runtime layer entry.");
  if (!executable) return;
  const binary = tar(bytes, "-ixOf", "-");
  // Dynamic symbol names are NUL-terminated and may share string-table suffixes.
  ensure(binary.subarray(0, 4).equals(Buffer.from([127, 69, 76, 70])) &&
    binary.includes("libc.so.6\0") &&
    !["setlocale", "newlocale", "uselocale", "wcrtomb", "wcsrtombs",
      "wcsnrtombs", "wctomb", "iconv_open"].some((name) => binary.includes(name + "\0")),
    "Runtime locale reassessment required.");
}

export function verifyLocaleAbsence(directory, artifact) {
  function blob(descriptor) {
    ensure(DIGEST.test(descriptor.digest), "Invalid layer digest.");
    const path = join(directory, "layout", "blobs", "sha256", descriptor.digest.slice(7));
    const stat = lstatSync(path);
    ensure(stat.isFile() && stat.size === descriptor.size && stat.size <= limit,
      "Invalid runtime blob.");
    const data = readFileSync(path);
    ensure("sha256:" + hash(data) === descriptor.digest, "Runtime blob changed.");
    return data;
  }
  const manifest = JSON.parse(blob(artifact.runtime));
  const config = JSON.parse(blob(manifest.config));
  const ids = config.rootfs?.diff_ids;
  ensure(artifact.runtime.digest === artifact.manifest && manifest.config.digest === artifact.config &&
    config.os === "linux" && config.architecture === "amd64" &&
    JSON.stringify(config.config.Env) === JSON.stringify([
      "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
      "SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt", "FLEETIQ_BIND_ADDRESS=0.0.0.0:8080",
    ]) && !config.config.Volumes &&
    manifest.layers.length === layerCount && ids?.length === layerCount &&
    hash(ids.slice(0, 14).join("\n")) === base, "Unreviewed runtime for locale assessment.");
  const overlays = [];
  for (const [i, layer] of manifest.layers.entries()) {
    ensure(layer.mediaType === "application/vnd.oci.image.layer.v1.tar+gzip", "Unexpected layer format.");
    const bytes = gunzipSync(blob(layer), { maxOutputLength: limit });
    ensure("sha256:" + hash(bytes) === ids[i], "Layer content differs from config.");
    if (i < 14) continue;
    if (i >= applicationStart) {
      verifyApplicationLayer(bytes, i - applicationStart);
      continue;
    }
    // Pin the Debian overlay and donor files including paths, types, sizes
    // and contents. Only the BuildKit copy timestamps vary between builds.
    const listing = tar(bytes, "-itvf", "-", "--numeric-owner", "--quoting-style=escape")
      .toString().replace(/^(\S+ +\d+\/\d+ +\d+ )\d{4}-\d\d-\d\d \d\d:\d\d /gmu, "$1 ");
    overlays.push(hash(Buffer.concat([Buffer.from(listing), tar(bytes, "-ixOf", "-")])));
  }
  ensure(hash(overlays.join("\n")) === libraries, "Unreviewed runtime libraries.");
}
