// Local differential test only. No operational entrypoint, credentials or registry.
import { throws } from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync, unlinkSync, writeFileSync } from "node:fs";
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
  if (result.error || result.signal || result.status !== 0) {
    const tool = command === binary ? "Rust verifier" : "cached Skopeo";
    const failure = result.error?.code === "ETIMEDOUT" ? "timeout"
      : result.error ? "spawn or output failure"
      : result.signal ? "signal " + result.signal : "exit " + result.status;
    throw new Error(tool + " failed: " + failure);
  }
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

function baseline(name, f, r, reason) {
  try {
    return current(f.directory, r);
  } catch (error) {
    if (reason && error.constructor === Error && !error.code && error.message === reason)
      return null;
    throw new Error(name + ": unexpected JavaScript validation failure");
  }
}

function candidate(name, f, r) {
  let bytes;
  try {
    inspect(f);
    bytes = run(binary, [], f.directory, JSON.stringify(r));
  } catch (error) {
    throw new Error(name + ": " + error.message);
  }
  try {
    return JSON.parse(bytes);
  } catch {
    throw new Error(name + ": invalid Rust verifier output");
  }
}

function compare(name, expected, mutate = () => {}) {
  const f = evidenceFixture();
  try {
    const r = recording(f);
    mutate(r, f);
    f.save();
    const start = performance.now();
    const js = baseline(name, f, r, expected.reason);
    const middle = performance.now();
    const rust = candidate(name, f, r);
    const end = performance.now();
    const allowed = expected === true;
    if (Boolean(js) !== allowed)
      throw new Error(name + ": unexpected JavaScript decision");
    if (allowed) {
      for (const field of Object.keys(js)) {
        if (!isDeepStrictEqual(js[field], rust?.[field]))
          throw new Error(name + ": Rust evidence differs for " + field);
      }
      if (!isDeepStrictEqual(js, rust))
        throw new Error(name + ": unexpected Rust evidence fields");
    } else if (!isDeepStrictEqual(rust, { denied: expected.category })) {
      throw new Error(name + ": expected Rust denial for " + expected.category);
    }
    console.log(JSON.stringify({ name, current: Boolean(js), candidate: !rust.denied,
      currentMs: middle - start, candidateMs: end - middle, evidence: js }));
  } finally {
    f.cleanup();
  }
}

// A broken fixture must fail the rehearsal, even in a negative case.
function checkOperationalFailures() {
  const f = evidenceFixture();
  try {
    const r = recording(f);
    unlinkSync(join(f.layout, "blobs/sha256", f.config.digest.slice(7)));
    throws(() => candidate("missing config", f, r),
      { message: "missing config: Rust verifier failed: exit 1" });
    writeFileSync(join(f.reports, "qualification.json"), "{");
    throws(() => baseline("broken receipt", f, r, "Image qualification is incomplete."),
      { message: "broken receipt: unexpected JavaScript validation failure" });
  } finally {
    f.cleanup();
  }
}
checkOperationalFailures();

compare("qualified", true);
compare("legacy checkout", true, (r) => {
  const step = r.page.jobs[0].steps[0];
  r.runs.workflow_runs[0].display_title = step.name;
  step.name = "Check out source";
});
compare("stale main", {
  category: "authorization", reason: "Publication requires the exact current main revision.",
}, (r) => { r.main.sha = head; });
compare("dirty source", {
  category: "qualification", reason: "Only the identical clean qualified source can publish.",
}, (r) => { r.source.dirty = true; });
compare("foreign PR", {
  category: "authorization", reason: "Source must be a merged repository PR targeting main.",
}, (r) => { r.pulls[0].head.repo.full_name = "other/repo"; });
compare("unauthorized actor", {
  category: "authorization", reason: "Only a current repository administrator/maintainer may publish.",
}, (r) => {
  r.actor.permission = r.actor.role_name = "write";
});
compare("substituted rerunner", {
  category: "authorization", reason: "Only a current repository administrator/maintainer may publish.",
}, (r) => { r.rerun.user.login = "alice"; });
compare("stale CI", {
  category: "authorization", reason: "The latest PR CI run must have passed.",
}, (r) => {
  const runs = r.runs.workflow_runs;
  runs.push({ ...runs[0], run_attempt: 3, conclusion: "failure" });
  r.page.jobs[0].run_attempt = 3;
});
compare("stale checkout", {
  category: "authorization", reason: "The latest PR CI run must have passed.",
}, (r) => { r.page.jobs[0].run_attempt = 1; });
compare("different tested tree", {
  category: "authorization", reason: "Merged source tree differs from the exact passing CI checkout.",
}, (r) => { r.tested.tree.sha = head; });
compare("missing jobs", {
  category: "authorization", reason: "Incomplete CI jobs.",
}, (r) => { r.page.total_count++; });
compare("wrong image", {
  category: "artifact", reason: "Qualification names another OCI artifact.",
}, (_, f) => { f.receipt.image.digest = f.image.digest; });
compare("corrupt config", {
  category: "artifact", reason: "OCI metadata digest differs.",
}, (_, f) => {
  const path = join(f.layout, "blobs/sha256", f.config.digest.slice(7));
  writeFileSync(path, readFileSync(path, "utf8").replace("10001", "10002"));
});

// Rebind the detached bytes so the inner checks must reject each report.
function replace(f, name, value) {
  const bytes = JSON.stringify(value);
  writeFileSync(join(f.reports, name + ".json"), bytes);
  f.receipt[name === "migrations" ? "inventory" : name].digest = "sha256:" + hash(bytes);
}
compare("inventory checksum", {
  category: "inventory", reason: "Migration checksum or description differs.",
}, (_, f) => {
  f.values.migrations.migrations[0].checksum = "0".repeat(96);
  replace(f, "migrations", f.values.migrations);
});
function wrongProvenance(f) {
  const statement = readJson(join(f.reports, "provenance.json"));
  statement.predicate.runDetails.metadata.buildkit_metadata.vcs.revision = head;
  return statement;
}
compare("detached provenance", {
  category: "detached", reason: "Detached attestations differ from the actual image.",
}, (_, f) => {
  replace(f, "provenance", wrongProvenance(f));
});
compare("detached SBOM", {
  category: "detached", reason: "Detached attestations differ from the actual image.",
}, (_, f) => { replace(f, "sbom", {}); });
function attach(f, layers) {
  const attestation = { ...f.attestation, ...f.blob({ schemaVersion: 2, layers }) };
  f.index = f.blob({ schemaVersion: 2, manifests: [f.image, attestation] });
  writeFileSync(join(f.layout, "index.json"),
    JSON.stringify({ schemaVersion: 2, manifests: [f.index] }));
  f.receipt.image.digest = f.index.digest;
}
compare("wrong attached revision", {
  category: "provenance", reason: "Build provenance source revision differs.",
}, (_, f) => {
  const statement = wrongProvenance(f);
  replace(f, "provenance", statement);
  attach(f, [f.sbom, f.buildSbom, f.blob(statement)]);
});
compare("wrong first provenance", {
  category: "provenance", reason: "Build provenance source revision differs.",
}, (_, f) => {
  attach(f, [f.sbom, f.buildSbom, f.blob(wrongProvenance(f)), f.provenance]);
});
compare("wrong first runtime SBOM", {
  category: "sbom", reason: "Missing runtime Debian SBOM coverage.",
}, (_, f) => {
  const statement = readJson(join(f.reports, "sbom.json"));
  statement.predicate.packages = [];
  attach(f, [f.blob(statement), f.sbom, f.buildSbom, f.provenance]);
});
compare("invalid later subject", {
  category: "subject", reason: "Attestation subject differs.",
}, (_, f) => {
  const statement = wrongProvenance(f);
  statement.subject = [];
  attach(f, [f.sbom, f.buildSbom, f.provenance, f.blob(statement)]);
});
compare("scanner error", {
  category: "qualification", reason: "Image qualification is incomplete.",
}, (_, f) => {
  f.receipt.outcome = "incomplete";
  f.receipt.stage = "scan";
  f.receipt.failure = { kind: "process" };
  delete f.receipt.scan;
  f.receipt.checks = [];
});
compare("nonpassing scan", {
  category: "qualification", reason: "Required artifact checks are missing.",
}, (_, f) => { f.receipt.scan.outcome = "failed"; });
compare("tampered report bytes", {
  category: "report", reason: "Evidence bytes differ from their qualification receipt.",
}, (_, f) => {
  writeFileSync(join(f.reports, "scan.json"), JSON.stringify(f.values.scan, null, 2));
});
compare("expired database", {
  category: "scan", reason: "Vulnerability database is stale or unavailable.",
}, (r) => { r.now += 86_400_000; });
compare("wrong scan identity", {
  category: "scan", reason: "Scan names a different runtime image.",
}, (_, f) => {
  f.values.scan.Metadata.ImageID = f.image.digest;
  replace(f, "scan", f.values.scan);
});
compare("blocking finding", {
  category: "scan", reason: "High/critical runtime vulnerability.",
}, (_, f) => {
  f.values.scan.Results[0].Vulnerabilities = [{ Severity: "HIGH" }];
  replace(f, "scan", f.values.scan);
});
compare("secret finding", {
  category: "scan", reason: "Secret finding in runtime image.",
}, (_, f) => {
  f.values.scan.Results[0].Secrets = [{ Match: "private-marker" }];
  replace(f, "scan", f.values.scan);
});
compare("missing cleanup", {
  category: "qualification", reason: "Required artifact checks are missing.",
}, (_, f) => {
  f.receipt.checks = f.receipt.checks.slice(0, -1);
});
compare("failed cleanup", {
  category: "qualification", reason: "Image qualification is incomplete.",
}, (_, f) => {
  f.receipt.outcome = "incomplete";
  f.receipt.stage = "cleanup";
  f.receipt.cleanupFailure = { kind: "process" };
  f.receipt.checks = f.receipt.checks.slice(0, -1);
});
