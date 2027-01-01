import { validateDatabase } from "./policy.mjs";

const workflows = {
  publisher: "trivy-db/actions/workflows/cron.yml",
  debian: "vuln-list-update/actions/workflows/debian.yml",
  nvd: "vuln-list-update/actions/workflows/nvd.yml",
  common: "vuln-list-update/actions/workflows/update.yml",
};

async function inspect(api, workflow) {
  const path = "repos/aquasecurity/" + workflow;
  try {
    const info = await api(path);
    if (info.state !== "active") return { reason: "inactive" };
    const runs = await api(path + "/runs?branch=main&per_page=1");
    const run = runs.workflow_runs[0];
    if (run.status !== "completed" || run.conclusion !== "success")
      return { reason: "no-success" };
    return { time: Date.parse(run.updated_at) };
  } catch {
    return { reason: "unavailable" };
  }
}

export async function monitor(api, download, clock = Date.now) {
  const observations = await Promise.all(Object.entries(workflows).map(
    async ([name, path]) => [name, await inspect(api, path)],
  ));
  const problems = [];
  let database;
  try {
    database = await download();
  } catch {
    problems.push("database-unavailable");
  }
  const now = clock();
  for (const [name, { reason, time }] of observations) {
    if (reason) problems.push(name + "-" + reason);
    else if (!(time <= now && now - time <= 86400000)) problems.push(name + "-stale");
  }
  let updatedAt = null;
  let nextUpdate = null;
  if (!problems.includes("database-unavailable")) {
    try {
      updatedAt = new Date(database.VulnerabilityDB.UpdatedAt).toISOString();
      nextUpdate = new Date(database.VulnerabilityDB.NextUpdate).toISOString();
      validateDatabase(database, now);
    } catch {
      problems.push("database-invalid-or-stale");
    }
  }
  return { ready: problems.length === 0, updatedAt, nextUpdate, problems };
}
