// Local differential test only. No operational entrypoint, credentials or registry.
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { validateRequest, validateMaintainer, validateMergedCi, validateTestedTree } from "../authorization.mjs";
import { validateEvidence } from "../publication.mjs";
import { hash, readJson, validateTools } from "../policy.mjs";
import { evidenceFixture } from "./fixtures.mjs";

const tools = readJson("scripts/images/tools.json");
validateTools(tools);
const binary = resolve("harness/target/debug/examples/rehearsal");
const head = "b".repeat(40);
const tree = "c".repeat(40);
const tested = "d".repeat(40);
const success = { status: "completed", conclusion: "success" };

function recording({ source, now }) {
  const { repository, revision } = source;
  const checkout = "FleetIQ PR 304 from " + head + " to main at " + tested;
  return {
    source, now,
    request: {
      event: "workflow_dispatch", repository, revision, workflowRevision: revision,
      ref: "refs/heads/main", run: "123", attempt: "2",
      actor: "alice", triggeringActor: "bob",
    },
    main: { sha: revision, commit: { tree: { sha: tree } } },
    actor: { user: { login: "alice" }, permission: "admin", role_name: "admin" },
    rerun: { user: { login: "bob" }, permission: "write", role_name: "maintain" },
    pulls: [{
      number: 304, merged_at: "2026-10-18T12:00:00Z", merge_commit_sha: revision,
      base: { ref: "main" }, head: { sha: head, repo: { full_name: repository } },
    }],
    runs: { workflow_runs: [{
      id: 10, run_attempt: 2, head_sha: head, event: "pull_request",
      path: ".github/workflows/ci.yml", display_title: "PR #304", ...success,
    }] },
    page: { total_count: 1, jobs: [{
      name: "Rust application tests", run_id: 10, run_attempt: 2, ...success,
      steps: [{ name: checkout, ...success }],
    }] },
    tested: { sha: tested, tree: { sha: tree } },
  };
}

function current(directory, r) {
  validateRequest(r.request, r.main);
  validateMaintainer(r.actor, r.request.actor);
  validateMaintainer(r.rerun, r.request.triggeringActor);
  const ci = validateMergedCi(r.pulls, r.runs, r.request.revision, r.page);
  const tree = validateTestedTree(r.main, r.tested, ci.tested_revision);
  if (r.source.revision !== r.request.revision) throw new Error("Source changed.");
  const { record } = validateEvidence(directory, r.source, r.now, directory);
  return { ci, tree, image: record.image, inventory: record.inventory,
    scan: record.scan, sbom: record.sbom, provenance: record.provenance };
}

function run(command, args, cwd, input) {
  const result = spawnSync(command, args, {
    cwd, input, env: { PATH: "/usr/bin:/bin", HOME: cwd },
    timeout: 30000, maxBuffer: 1024 * 1024,
  });
  if (result.status !== 0) throw new Error("Offline tool failed: " +
    (command === binary ? "Rust verifier" : "cached Skopeo"));
  return result.stdout;
}

function inspect(f) {
  const bytes = run("docker", [
    "run", "--rm", "--pull=never", "--network=none", "--read-only",
    "--user", process.getuid() + ":" + process.getgid(), "--cap-drop=ALL",
    "--security-opt=no-new-privileges", "--env=HOME=/tmp",
    "--tmpfs=/tmp:rw,noexec,nosuid,size=32m",
    "--volume", f.layout + ":/layout:ro", tools.transport,
    "inspect", "--raw", "oci:/layout",
  ], f.directory);
  if ("sha256:" + hash(bytes) !== f.index.digest)
    throw new Error("Skopeo read back a different OCI index.");
}

function compare(name, expected, mutate = () => {}) {
  const f = evidenceFixture();
  try {
    const r = recording(f);
    mutate(r, f);
    f.save();
    const start = performance.now();
    let js;
    try {
      js = current(f.directory, r);
    } catch (error) {
      if (error.constructor !== Error || error.code) throw error;
      js = null;
    }
    const middle = performance.now();
    inspect(f);
    const rust = JSON.parse(run(binary, [], f.directory, JSON.stringify(r)));
    const end = performance.now();
    if (!isDeepStrictEqual(js, rust) || Boolean(js) !== expected)
      throw new Error("Unexpected decision or evidence: " + name);
    console.log(JSON.stringify({ name, current: Boolean(js), candidate: Boolean(rust),
      currentMs: middle - start, candidateMs: end - middle, evidence: js }));
  } finally {
    f.cleanup();
  }
}

compare("qualified", true);
compare("legacy checkout", true, (r) => {
  const step = r.page.jobs[0].steps[0];
  r.runs.workflow_runs[0].display_title = step.name;
  step.name = "Check out source";
});
compare("stale main", false, (r) => { r.main.sha = head; });
compare("dirty source", false, (r) => { r.source.dirty = true; });
compare("foreign PR", false, (r) => { r.pulls[0].head.repo.full_name = "other/repo"; });
compare("unauthorized actor", false, (r) => {
  r.actor.permission = r.actor.role_name = "write";
});
compare("substituted rerunner", false, (r) => { r.rerun.user.login = "alice"; });
compare("stale CI", false, (r) => {
  const runs = r.runs.workflow_runs;
  runs.push({ ...runs[0], run_attempt: 3, conclusion: "failure" });
  r.page.jobs[0].run_attempt = 3;
});
compare("stale checkout", false, (r) => { r.page.jobs[0].run_attempt = 1; });
compare("different tested tree", false, (r) => { r.tested.tree.sha = head; });
compare("missing jobs", false, (r) => { r.page.total_count++; });
compare("wrong image", false, (_, f) => { f.receipt.image.digest = f.image.digest; });
compare("corrupt config", false, (_, f) => {
  const path = join(f.layout, "blobs/sha256", f.config.digest.slice(7));
  writeFileSync(path, readFileSync(path, "utf8").replace("10001", "10002"));
});

// Rebind the detached bytes so the inner checks must reject each report.
function replace(f, name, value) {
  const bytes = JSON.stringify(value);
  writeFileSync(join(f.reports, name + ".json"), bytes);
  f.receipt[name === "migrations" ? "inventory" : name].digest = "sha256:" + hash(bytes);
}
compare("inventory checksum", false, (_, f) => {
  f.values.migrations.migrations[0].checksum = "0".repeat(96);
  replace(f, "migrations", f.values.migrations);
});
compare("detached provenance", false, (_, f) => {
  const statement = readJson(join(f.reports, "provenance.json"));
  statement.predicate.runDetails.metadata.buildkit_metadata.vcs.revision = head;
  replace(f, "provenance", statement);
});
compare("detached SBOM", false, (_, f) => { replace(f, "sbom", {}); });
compare("wrong attached revision", false, (_, f) => {
  const statement = readJson(join(f.reports, "provenance.json"));
  statement.predicate.runDetails.metadata.buildkit_metadata.vcs.revision = head;
  replace(f, "provenance", statement);
  const layers = [f.sbom, f.buildSbom, f.blob(statement)];
  const attestation = { ...f.attestation, ...f.blob({ schemaVersion: 2, layers }) };
  f.index = f.blob({ schemaVersion: 2, manifests: [f.image, attestation] });
  writeFileSync(join(f.layout, "index.json"),
    JSON.stringify({ schemaVersion: 2, manifests: [f.index] }));
  f.receipt.image.digest = f.index.digest;
});
compare("scanner error", false, (_, f) => {
  f.receipt.outcome = "incomplete";
  f.receipt.stage = "scan";
  f.receipt.failure = { kind: "process" };
  delete f.receipt.scan;
  f.receipt.checks = [];
});
compare("nonpassing scan", false, (_, f) => { f.receipt.scan.outcome = "failed"; });
compare("tampered report bytes", false, (_, f) => {
  writeFileSync(join(f.reports, "scan.json"), JSON.stringify(f.values.scan, null, 2));
});
compare("expired database", false, (r) => { r.now += 86_400_000; });
compare("wrong scan identity", false, (_, f) => {
  f.values.scan.Metadata.ImageID = f.image.digest;
  replace(f, "scan", f.values.scan);
});
compare("blocking finding", false, (_, f) => {
  f.values.scan.Results[0].Vulnerabilities = [{ Severity: "HIGH" }];
  replace(f, "scan", f.values.scan);
});
compare("secret finding", false, (_, f) => {
  f.values.scan.Results[0].Secrets = [{ Match: "private-marker" }];
  replace(f, "scan", f.values.scan);
});
compare("missing cleanup", false, (_, f) => {
  f.receipt.checks = f.receipt.checks.slice(0, -1);
});
compare("failed cleanup", false, (_, f) => {
  f.receipt.outcome = "incomplete";
  f.receipt.stage = "cleanup";
  f.receipt.cleanupFailure = { kind: "process" };
  f.receipt.checks = f.receipt.checks.slice(0, -1);
});
