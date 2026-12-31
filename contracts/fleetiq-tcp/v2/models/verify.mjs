// Offline verification. The caller supplies the official v1.8.0 tools jar.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

assert(process.argv[2], 'Supply the path to tla2tools.jar');
const jar = resolve(process.argv[2]);
assert.equal(createHash('sha256').update(readFileSync(jar)).digest('hex'),
  '31fe0a81bb10c68f42b1a3fbfb9b3134122e866bfe6191869291b4d41a55191c', 'Unexpected TLC jar');
const regression = JSON.parse(readFileSync(new URL('counterexample.json', import.meta.url)));
const work = mkdtempSync(join(tmpdir(), 'fleetiq-tlc-'));

function check(profile, status) {
  const result = spawnSync('java', [
    '-Xmx512m', '-XX:+UseParallelGC', '-cp', jar, 'tlc2.TLC',
    '-workers', '1', '-fp', '0', '-seed', '42', '-noGenerateSpecTE',
    '-metadir', join(work, profile), '-dumpTrace', 'json', join(work, profile + '.json'),
    '-dump', join(work, profile), '-config', profile + '.cfg', 'Custody',
  ], { cwd: import.meta.dirname, encoding: 'utf8', timeout: 120_000 });
  if (result.error) throw result.error;
  assert.equal(result.status, status, result.stdout + result.stderr);
  console.log(profile, result.stdout.match(/\d+ states generated, .+/)?.[0]);
  return result.stdout;
}

try {
  const small = check('Small', 0);
  assert.match(small, /Model checking completed\. No error has been found\./);
  assert.match(small, /7 distinct states generated/);
  assert.match(small, /, 0 states left on queue\./);

  // Check that the normal model actually reaches the safety-critical paths.
  const states = readFileSync(join(work, 'Small.dump'), 'utf8').split(/^State \d+:/m);
  function witness(scenario, ...facts) {
    const required = ['scenario = "' + scenario + '"', ...facts];
    assert(states.some(state => required.every(fact => state.includes('/\\ ' + fact))),
      'Unreachable: ' + required.join(', '));
  }
  witness('mixed', 'accepted = {"t800"}', 'quarantined = {"bad801"}', 'cursor = 802');
  witness('changed', 'accepted = {"t800"}', 'quarantined = {"changed"}');
  witness('priorBoot', 'accepted = {"t800"}', 'quarantined = {"otherBoot"}');
  witness('joint', 'disputed = "joint"', 'quarantined = {"t800", "otherBoot"}', 'cursor = 801');
  witness('batch', 'released = {"t801"}', 'cursor = 800');
  witness('batch', 'uncertain = {"t800"}', 'accepted = {"t800"}', 'proof = {}');
  witness('batch', 'uncertain = {"t800"}', 'accepted = {}', 'proof = {}');
  witness('batch', 'accepted = {"t800"}', 'flight = {}', 'released = {}');
  witness('batch', 'flight = {"t800"}', 'proof = {"t800"}', 'released = {}');

  const broken = check('Broken', 12);
  assert(broken.includes('Invariant ' + regression.invariant + ' is violated.'));
  const { action } = JSON.parse(readFileSync(join(work, 'Broken.json'))).counterexample;
  action.sort(([a], [b]) => a[0] - b[0]);
  assert.deepEqual(action.map(([, step]) => [step.name, step.context ?? {}]), regression.actions);
  const [, , [, last]] = action.at(-1);
  assert.equal(last.scenario, 'batch');
  assert.deepEqual(last.released, ['t801']);
  assert.deepEqual(last.flight, ['t800']);
  assert.equal(last.cursor, regression.mutant);
  console.log('Reproduced', regression.invariant, 'after', action.length, 'actions');
} finally {
  rmSync(work, { recursive: true, force: true });
}
