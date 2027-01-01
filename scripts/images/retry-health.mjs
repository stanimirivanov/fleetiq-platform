import { check } from "./check-health.mjs";
import { REPOSITORY } from "./policy.mjs";
import { run } from "./process.mjs";
import { retry } from "./recovery.mjs";

const gh = (path, ...args) =>
  run("gh", ["api", "repos/" + REPOSITORY + "/" + path, ...args], { timeout: 30000 });
const io = {
  api: async path => JSON.parse(await gh(path)),
  log: id => gh("actions/jobs/" + id + "/logs"),
  rerun: id => gh("actions/jobs/" + id + "/rerun", "--method", "POST"),
  now: Date.now,
};

const apply = process.argv[2] === "--apply";
if (apply && !(process.env.GITHUB_EVENT_NAME === "schedule" &&
    process.env.GITHUB_REF === "refs/heads/main" && process.env.GITHUB_REPOSITORY === REPOSITORY))
  throw Error("Only scheduled main runs can request retries.");
const health = apply ? JSON.parse(process.env.PROBE_RESULT) : await check();
for (const number of [906, 910, 917]) {
  try {
    console.log("PR", number, await retry(number, health, io, apply));
  } catch {
    console.log("PR", number, "unconfirmed");
    process.exitCode = 1;
  }
}
if (!health.ready) process.exitCode = 1;
