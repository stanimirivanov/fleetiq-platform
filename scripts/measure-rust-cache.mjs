import { prCheckout } from './ci-checkout.mjs';
import { execFileSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';
import { stripVTControlCharacters } from 'node:util';

const testJob = 'Rust application tests';
const staticJob = 'Rust static checks';
const seconds = (start, end) => (Date.parse(end) - Date.parse(start)) / 1000;
const duration = (item) => seconds(item.started_at, item.completed_at);

function read(path) {
  return execFileSync('gh', ['api', `repos/stanimirivanov/fleetiq-platform/actions/${path}`], {
    encoding: 'utf8',
    maxBuffer: 64 * 1024 * 1024,
  });
}

function measureJob(job, origin, log) {
  const step = (name) => job.steps.find((s) => s.name === name && s.conclusion === 'success');
  const restore = step('Restore reviewed Rust dependency cache');
  const verify = step('Run authoritative Rust verification');
  const post = step('Post Restore reviewed Rust dependency cache');
  if (!restore) throw new Error(`Missing cache step for ${job.name}`);
  // Actions timestamps have whole-second precision. Restrict parsing to the relevant step.
  const lines = stripVTControlCharacters(log).split(/\r?\n/);
  const output = (s) => lines.filter((line) => {
    const time = Date.parse(line.split(' ', 1)[0]);
    return time >= Date.parse(s.started_at) && time < Date.parse(s.completed_at) + 1000;
  }).join('\n');
  const cache = output(restore);
  const match = cache.match(/Restored from cache key ".*" full match: (true|false)\./);
  const result = match ? (match[1] === 'true' ? 'exact' : 'fallback')
    : cache.includes('No cache found.') ? 'miss' : 'unknown';
  if (!verify) throw new Error(`Missing verification for ${job.name}`);
  const verification = output(verify);
  const builds = [...verification.matchAll(/Finished `(test|dev)` profile .*?target\(s\) in (?:(\d+)m )?([\d.]+)s/g)];
  const summary = verification.match(/Summary\s+\[\s*([\d.]+)s\] (\d+) tests run: (\d+) passed, (\d+) skipped/);
  return {
    name: job.name, result, queueSeconds: seconds(origin, job.started_at),
    restoreSeconds: duration(restore), postSeconds: post ? duration(post) : null,
    verificationSeconds: duration(verify),
    cargoProfiles: builds.map(([, profile, minutes, value]) => ({
      profile, seconds: Number(minutes ?? 0) * 60 + Number(value),
    })),
    nextest: summary ? {
      seconds: Number(summary[1]), tests: Number(summary[2]),
      passed: Number(summary[3]), skipped: Number(summary[4]),
    } : null,
  };
}

export function measure(attempt, api = read) {
  if (!/^\d+\/\d+$/.test(attempt)) throw new Error('Expected RUN_ID/ATTEMPT');
  const path = `runs/${attempt.replace('/', '/attempts/')}`;
  const run = JSON.parse(api(path));
  const { jobs, total_count } = JSON.parse(api(`${path}/jobs?per_page=100`));
  if (run.conclusion !== 'success' || total_count !== jobs.length) {
    throw new Error('Require a successful attempt with complete job metadata');
  }
  const testedSha = run.event === 'pull_request'
    ? prCheckout(run, jobs)?.sha
    : run.head_sha;
  if (!testedSha) throw new Error(`Missing tested SHA for ${attempt}`);
  const active = jobs.filter((job) => job.conclusion !== 'skipped');
  const origin = run.run_attempt === 1 ? run.created_at : run.run_started_at;
  const measured = [testJob, staticJob].map((name) => {
    const job = active.find((j) => j.name === name);
    if (!job) throw new Error(`Missing ${name} in ${attempt}`);
    return measureJob(job, origin, api(`jobs/${job.id}/logs`));
  });
  return {
    attempt, event: run.event, headSha: run.head_sha, testedSha,
    elapsedSeconds: Math.max(...active.map((j) => seconds(origin, j.completed_at))),
    runnerSeconds: active.reduce((sum, j) => sum + duration(j), 0),
    measured,
  };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  if (process.argv.length < 3) throw new Error('Supply one or more RUN_ID/ATTEMPT arguments');
  const runs = process.argv.slice(2).map((id) => measure(id));
  const runnerMinutes = runs.reduce((sum, r) => sum + r.runnerSeconds, 0) / 60;
  console.log(JSON.stringify({ runs, runnerMinutes }, null, 2));
}
