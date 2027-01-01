import { REPOSITORY, SHA } from "./policy.mjs";

const approved = new Map([[906, 812], [910, 813], [917, 913]]);
const stale = [
  "Image qualification failed at stage=scan. See qualification.json.",
  "Vulnerability database is stale or unavailable.",
  "##[error]Process completed with exit code 1.",
];

function recovered(health, now) {
  const updated = Date.parse(health?.updatedAt);
  return health?.ready === true && health.problems?.length === 0 &&
    updated <= now && now - updated <= 86400000 && now < Date.parse(health.nextUpdate);
}

async function current(number, api) {
  const pr = await api("pulls/" + number);
  if (pr.number !== number || pr.state !== "open" || pr.draft !== false ||
      pr.head?.repo?.full_name !== REPOSITORY || pr.base?.repo?.full_name !== REPOSITORY ||
      pr.base.ref !== "main" || pr.head.ref !== "feature/issue-" + approved.get(number) ||
      !SHA.test(pr.head.sha)) return;
  if (number === 910 && (await api("pulls/906")).merged !== true) return;
  const query = "actions/workflows/ci.yml/runs?event=pull_request&per_page=1&head_sha=";
  const run = (await api(query + pr.head.sha)).workflow_runs[0];
  if (run?.status === "completed" && run.conclusion === "failure" &&
      run.path === ".github/workflows/ci.yml" && run.event === "pull_request" &&
      run.head_sha === pr.head.sha && run.pull_requests.length === 1 &&
      run.pull_requests[0].number === number && Number.isSafeInteger(run.id) &&
      Number.isSafeInteger(run.run_attempt)) return run;
}

function onlyStale(log) {
  const lines = log.split(/\r?\n/).map(line => line.replace(/^\d{4}-\d\d-\d\dT[\d:.]+Z /, ""));
  const start = lines.indexOf(stale[0]);
  return start !== -1 && stale.every((line, i) => line === lines[start + i]) &&
    lines.filter(line => line.startsWith("##[error]")).length === 1;
}

// The API owns concurrency between requests. Never automatically repeat a POST
// after an ambiguous response. Re-read the run on the next scheduled check.
export async function retry(number, health, io, apply = false) {
  if (!approved.has(number) || !recovered(health, io.now())) return "blocked";
  const run = await current(number, io.api);
  if (!run) return "blocked";
  const { jobs, total_count } = await io.api("actions/runs/" + run.id + "/jobs?per_page=100");
  const failures = jobs.filter(j => j.status !== "completed" ||
    !["success", "skipped"].includes(j.conclusion));
  const [job] = failures;
  if (jobs.length !== total_count || failures.length !== 1 || job.status !== "completed" ||
      job.conclusion !== "failure" || job.name !== "Local Compose smoke test" ||
      !Number.isSafeInteger(job.id) || !(Date.parse(job.completed_at) < Date.parse(health.updatedAt)))
    return "blocked";
  const steps = job.steps.filter(s => s.conclusion === "failure");
  if (steps.length !== 1 || steps[0].name !== "Qualify production bytes and development Compose" ||
      !onlyStale(await io.log(job.id))) return "blocked";
  const latest = await current(number, io.api);
  if (latest?.id !== run.id || latest.run_attempt !== run.run_attempt ||
      latest.head_sha !== run.head_sha || !recovered(health, io.now())) return "blocked";
  if (apply !== true) return "eligible";
  await io.rerun(job.id);
  return "requested";
}
