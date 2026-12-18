import assert from 'node:assert/strict';
import { test } from 'node:test';
import { measure } from '../measure-rust-cache.mjs';

const at = (second) => `2026-12-18T05:10:${String(second).padStart(2, '0')}Z`;
const interval = (name, start, end) => ({
  name, started_at: at(start), completed_at: at(end), conclusion: 'success',
});
const jobs = ['Rust application tests', 'Rust static checks'].map((name, id) => ({
  ...interval(name, 3, 29), id, run_id: 1, run_attempt: 1, status: 'completed',
  steps: [
    { ...interval('Check out source', 3, 4), status: 'completed' },
    interval('Restore reviewed Rust dependency cache', 4, 6),
    interval('Run authoritative Rust verification', 8, 24),
    interval('Post Restore reviewed Rust dependency cache', 26, 28),
  ],
}));
jobs.push(interval('Other', 5, 30), { conclusion: 'skipped' });

const prTitle = `FleetIQ PR 1 from ${'a'.repeat(40)} to main at ${'b'.repeat(40)}`;

function fixture(cache, event = 'pull_request', skipped = false, title = prTitle) {
  return (path) => {
    if (path === 'runs/1/attempts/1') return JSON.stringify({
      conclusion: 'success', created_at: at(0), id: 1, run_attempt: 1, event,
      head_sha: 'a'.repeat(40),
      display_title: title,
    });
    if (path.endsWith('/jobs?per_page=100')) {
      const sample = structuredClone(jobs);
      if (skipped) sample[0].steps[2].conclusion = 'skipped';
      return JSON.stringify({ jobs: sample, total_count: jobs.length });
    }
    return [
      `${at(5)} ${cache}`,
      `${at(7)} Finished \`debug\` profile [debug] target(s) in 4s`,
      `${at(12)} \x1b[32mFinished\x1b[0m \`test\` profile [debug] target(s) in 2m 3s`,
      `${at(18)} Summary [ 4.12s] 12 tests run: 12 passed, 7 skipped`,
      `${at(22)} No cache found.`,
    ].join('\n');
  };
}

test('counts concurrent jobs separately and excludes skipped jobs and installer logs', () => {
  const run = measure('1/1', fixture('No cache found.'));
  assert.equal(run.runnerSeconds, 77);
  assert.equal(run.elapsedSeconds, 30);
  const [job] = run.measured;
  assert.equal(job.queueSeconds, 3);
  assert.equal(job.restoreSeconds, 2);
  assert.equal(job.postSeconds, 2);
  assert.equal(job.result, 'miss');
  assert.deepEqual(job.cargoProfiles, [{ profile: 'test', seconds: 123 }]);
  assert.deepEqual(job.nextest, { seconds: 4.12, tests: 12, passed: 12, skipped: 7 });
});

test('distinguishes exact hits, fallback restores and absent evidence', () => {
  const result = (line) => measure('1/1', fixture(line)).measured[0].result;
  assert.equal(result('Restored from cache key "x" full match: true.'), 'exact');
  assert.equal(result('Restored from cache key "x" full match: false.'), 'fallback');
  assert.equal(result(''), 'unknown');
});

test('rejects skipped verification on both PR and producer hits', () => {
  for (const event of ['pull_request', 'push']) {
    for (const line of ['Restored from cache key "x" full match: true.', 'Found cache key "x" full match: true.']) {
      assert.throws(() => measure('1/1', fixture(line, event, true)), /Missing verification/);
    }
  }
});

test('reports the tested merge SHA separately from the PR head and uses the push head directly', () => {
  const pr = measure('1/1', fixture('No cache found.'));
  assert.equal(pr.headSha, 'a'.repeat(40));
  assert.equal(pr.testedSha, 'b'.repeat(40));
  const push = measure('1/1', fixture('No cache found.', 'push'));
  assert.equal(push.testedSha, push.headSha);
  assert.equal(push.testedSha, 'a'.repeat(40));
});

test('rejects PR attempts without a full tested SHA in the run title', () => {
  const api = fixture('No cache found.', 'pull_request', false, 'FleetIQ PR 1 at abc123');
  assert.throws(() => measure('1/1', api), /Missing tested SHA/);
});

test('uses the successful checkout for this PR attempt even when the title ends with a SHA', () => {
  const title = `PR #1 · sample at ${'c'.repeat(40)}`;
  const read = fixture('No cache found.', 'pull_request', false, title);
  const api = (path) => {
    if (!path.endsWith('/jobs?per_page=100')) return read(path);
    const page = JSON.parse(read(path));
    page.jobs[0].steps[0].name = prTitle;
    return JSON.stringify(page);
  };
  assert.equal(measure('1/1', api).testedSha, 'b'.repeat(40));
  assert.throws(() => measure('1/1', read), /Missing tested SHA/);
});
