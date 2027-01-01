import test from "node:test";
import assert from "node:assert/strict";
import { assertCoverage, scanSecrets } from "../coverage.mjs";

const image = { manifest: "sha256:" + "a".repeat(64), config: "sha256:" + "b".repeat(64) };
const clean = { SchemaVersion: 2, ArtifactType: "container_image", Metadata: { ImageID: image.config },
  Trivy: { Version: "0.76.0" }, Results: [{ Class: "os-pkgs", Type: "debian", Packages: [{}] }] };
const tools = { scanner: "fixture", platform: "linux/amd64" };
test("the independent offline secret gate checks the original image and fails closed", async () => {
  const run = report => scanSecrets("root", "view", image, tools, async args => {
    for (const [flag, expected] of [["--network", "none"], ["--scanners", "secret"],
      ["--input", "/scan@" + image.manifest], ["--ignorefile", "/dev/null"]])
      assert.equal(args[args.indexOf(flag) + 1], expected);
    return JSON.stringify(report);
  });
  assert.equal((await run(clean)).config, image.config);
  for (const change of [{ Metadata: {} }, { Trivy: {} }, { Results: [] },
    { Results: [...clean.Results, { Secrets: [{ Match: "synthetic" }] }] }])
    await assert.rejects(run({ ...clean, ...change }), /secret scan/);
  await assert.rejects(scanSecrets("root", "view", image, tools, async () => { throw Error("offline"); }));
});

const deb = "pkg:deb/debian/libc6@2.41?arch=amd64&distro=debian-13.8";
const crate = "pkg:cargo/serde@1.0.229";
const sbom = referenceLocator => ({ json: { predicate: { packages: [
  { externalRefs: [{ referenceType: "purl", referenceLocator }] },
] } } });
const target = { ...image, sbom: sbom(deb), builder: sbom(crate) };
const trivy = { Results: [{ Class: "os-pkgs", Type: "debian",
  Packages: [{ Name: "libc6", Version: "2.41", Arch: "amd64" }] }] };
const inventory = [{ name: "libc6", version: "2.41", architecture: "amd64", type: "deb" }];
const lock = '[[package]]\nname = "serde"\nversion = "1.0.229"\nsource = "registry+https://github.com/rust-lang/crates.io-index"\n';
test("runtime and application coverage require exact SBOM and Cargo.lock agreement", () => {
  const valid = { packages: inventory, cargo: [crate] };
  assertCoverage(target, valid, lock, trivy);
  for (const change of [{ packages: [] }, { packages: inventory.concat(inventory) },
    { packages: [{ ...inventory[0], architecture: "arm64" }] },
    { cargo: [] }, { cargo: [crate, crate] }, { cargo: [crate + "0"] }])
    assert.throws(() => assertCoverage(target, { ...valid, ...change }, lock, trivy));
  assert.throws(() => assertCoverage({ ...target, builder: sbom(crate + "0") }, valid, lock, trivy));
  assert.throws(() => assertCoverage(target, valid, lock + '[[package]]\nname = "extra"', trivy));
});
