import assert from "node:assert/strict";
import test from "node:test";
import { retry } from "../recovery.mjs";
import { REPOSITORY } from "../policy.mjs";

const now = Date.parse("2027-01-02T00:00:00Z");
const iso = hours => new Date(now + hours * 3600000).toISOString();
const health = { ready: true, updatedAt: iso(-1), nextUpdate: iso(23), problems: [] };
const log = [
  "Image qualification failed at stage=scan. See qualification.json.",
  "Vulnerability database is stale or unavailable.",
  "##[error]Process completed with exit code 1.",
].map(line => iso(-3) + " " + line).join("\n");

function fixture() {
  const sha = "a".repeat(40);
  const repo = { full_name: REPOSITORY };
  const pr = { number: 906, state: "open", draft: false, head: { sha, repo, ref: "feature/issue-812" }, base: { ref: "main", repo } };
  const run = { id: 21, run_attempt: 4, path: ".github/workflows/ci.yml", event: "pull_request",
    status: "completed", conclusion: "failure", head_sha: sha, pull_requests: [{ number: 906 }] };
  const job = { id: 34, name: "Local Compose smoke test", completed_at: iso(-3),
    status: "completed", conclusion: "failure", steps: [
      { name: "Qualify production bytes and development Compose", conclusion: "failure" },
    ] };
  const calls = [];
  const jobs = [job];
  const api = async path => {
    if (path === "pulls/906") return structuredClone(pr);
    if (path.startsWith("actions/workflows/ci.yml/runs?")) return { workflow_runs: [structuredClone(run)] };
    if (path === "actions/runs/21/jobs?per_page=100") return { total_count: jobs.length, jobs };
    throw Error("unexpected request");
  };
  return { pr, job, jobs, run, calls, io: { api, log: async () => log,
    rerun: async id => calls.push(id), now: () => now } };
}

test("recovered DB permits one targeted retry, dry run is the default", async () => {
  const { io, calls, job } = fixture();
  assert.equal(await retry(906, health, io), "eligible");
  assert.deepEqual(calls, []);
  assert.equal(await retry(906, health, io, true), "requested");
  assert.deepEqual(calls, [34]);
  job.completed_at = iso(-0.2);
  assert.equal(await retry(906, health, io, true), "blocked");
  assert.deepEqual(calls, [34]);
});

test("uncertain evidence, unrelated failures and untrusted PRs never rerun", async () => {
  for (const change of [
    f => { f.pr.head.repo = { full_name: "fork/other" }; },
    f => { f.pr.base.ref = "other"; },
    f => { f.pr.state = "closed"; },
    f => { f.run.status = "in_progress"; },
    f => { f.run.head_sha = "b".repeat(40); },
    f => { f.run.path = "other"; },
    f => { f.jobs.push({ conclusion: "failure" }); },
    f => { f.job.steps[0].name = "other"; },
    f => { f.io.log = async () => log + "\n##[error]also failed"; },
    f => { f.io.log = async () => { f.pr.head.sha = "b".repeat(40); return log; }; },
    f => { f.io.log = async () => { f.run.run_attempt++; return log; }; },
    f => { f.io.log = async () => { f.io.now = () => now + 86400000; return log; }; },
  ]) {
    const f = fixture();
    change(f);
    assert.equal(await retry(906, health, f.io, true), "blocked");
    assert.deepEqual(f.calls, []);
  }
  for (const signal of [null, { ...health, ready: false }, { ...health, updatedAt: iso(-25) }]) {
    const { io } = fixture();
    io.api = assert.fail;
    assert.equal(await retry(906, signal, io, true), "blocked");
  }
});

test("do not touch the stacked reader before its dependency merges", async () => {
  const { pr, io, calls } = fixture();
  pr.number = 910;
  pr.head.ref = "feature/issue-813";
  io.api = async path => {
    if (path === "pulls/910") return pr;
    assert.equal(path, "pulls/906");
    return { merged: false };
  };
  assert.equal(await retry(910, health, io, true), "blocked");
  assert.deepEqual(calls, []);
});

test("only a successful probe in this workflow may enable the write job", async () => {
  const { readFileSync } = await import("node:fs");
  const yaml = readFileSync(".github/workflows/trivy-health.yml", "utf8");
  assert.match(yaml, /needs: health/);
  assert.match(yaml, /github.event_name == 'schedule'/);
  assert.equal(yaml.match(/actions: write/g)?.length, 1);
  assert.doesNotMatch(yaml, /pull_request|contents: write/);
});
