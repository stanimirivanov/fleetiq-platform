import test from "node:test";
import assert from "node:assert/strict";
import { monitor } from "../health.mjs";

const now = Date.parse("2027-01-02T00:00:00Z");
const iso = (hours) => new Date(now + hours * 3600000).toISOString();
const db = (age = -1, next = 23) => ({
  Version: "0.76.0",
  VulnerabilityDB: { Version: 2, UpdatedAt: iso(age), NextUpdate: iso(next) },
});
const active = async (path) => path.includes("/runs?")
  ? { workflow_runs: [{ conclusion: "success", status: "completed", updated_at: iso(-2) }] }
  : { state: "active" };
const probe = (value, api = active) => monitor(api, async () => value, () => now);

test("only current official database and current collection can signal readiness", async () => {
  assert.equal((await probe(db())).ready, true);
  for (const invalid of [null, {}, db(-25, 1), db(1), db(-1, 0), { ...db(), Version: "unknown" }])
    assert.equal((await probe(invalid)).ready, false);
});

test("every required publisher and collector must be active and recent", async () => {
  for (const workflow of ["cron", "debian", "nvd", "update"]) {
    for (const bad of [{ state: "disabled_manually" }, { workflow_runs: [] },
      { workflow_runs: [{ status: "completed", conclusion: "success", updated_at: iso(-25) }] }]) {
      const result = await probe(db(), path => path.includes("/" + workflow + ".yml") &&
        path.includes("runs?") === Boolean(bad.workflow_runs) ? bad : active(path));
      assert.equal(result.ready, false);
      assert.equal(result.problems.length, 1);
    }
  }
});

test("operational errors stay private and cannot produce a readiness signal", async () => {
  const fail = () => { throw Error("synthetic private diagnostic"); };
  const report = await monitor(fail, fail);
  assert.equal(report.ready, false);
  assert.equal(report.problems.length, 5);
  assert.ok(!JSON.stringify(report).includes("private"));
});

test("report canonical stale timestamps without providing a ready signal", async () => {
  const report = await probe(db(-25, -1));
  assert.equal(report.updatedAt, iso(-25));
  assert.equal(report.nextUpdate, iso(-1));
  assert.equal(report.ready, false);
});
