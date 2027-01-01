import { appendFileSync } from "node:fs";
import { monitor } from "./health.mjs";
import { readJson, validateTools } from "./policy.mjs";
import { containerUser, docker, run } from "./process.mjs";

async function download() {
  const tools = readJson(new URL("./tools.json", import.meta.url));
  validateTools(tools);
  // Fixed command, no bind mounts, no credentials and no retained database.
  const metadata = await docker([
    "run", "--rm", "--pull=always", "--read-only", "--cap-drop=ALL",
    "--user", containerUser(), "--security-opt=no-new-privileges",
    "--tmpfs", "/tmp:rw,noexec,nosuid,size=4g,mode=1777",
    "--entrypoint", "/bin/sh", tools.scanner, "-ec",
    "trivy --cache-dir /tmp/db image --download-db-only --no-progress && trivy --cache-dir /tmp/db version --format json",
  ], { timeout: 360000 });
  return JSON.parse(metadata);
}

const api = async path => JSON.parse(await run("gh", ["api", path], { timeout: 20000 }));
export const check = () => monitor(api, download);
if (import.meta.main) {
  const report = await check();
  console.log(JSON.stringify(report));
  if (!report.ready) process.exitCode = 1;
  else if (process.env.GITHUB_OUTPUT)
    appendFileSync(process.env.GITHUB_OUTPUT, "health=" + JSON.stringify(report) + "\n");
}
