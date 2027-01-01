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

function check(profile, status, module = 'Custody') {
  const result = spawnSync('java', [
    '-Xmx512m', '-XX:+UseParallelGC', '-cp', jar, 'tlc2.TLC',
    '-workers', '1', '-fp', '0', '-seed', '42', '-noGenerateSpecTE',
    '-metadir', join(work, profile), '-dumpTrace', 'json', join(work, profile + '.json'),
    '-dump', join(work, profile), '-config', profile + '.cfg', module,
  ], { cwd: import.meta.dirname, encoding: 'utf8', timeout: 120_000 });
  if (result.error) throw result.error;
  assert.equal(result.status, status, result.stdout + result.stderr);
  console.log(profile, result.stdout.match(/^\d+ states generated, .+/m)?.[0]);
  return result.stdout;
}

try {
  const small = check('Small', 0);
  assert.match(small, /Model checking completed\. No error has been found\./);
  assert.match(small, /7 distinct states generated/);
  assert.match(small, /, 0 states left on queue\./);

  // Check that the normal model actually reaches the safety-critical paths.
  const states = readFileSync(join(work, 'Small.dump'), 'utf8').split(/^State \d+:/m);
  function reachable(graph, ...required) {
    assert(graph.some(state => required.every(fact => state.includes('/\\ ' + fact))),
      'Unreachable: ' + required.join(', '));
  }
  const witness = (scenario, ...facts) => reachable(states, 'scenario = "' + scenario + '"', ...facts);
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

  const safety = check('Safety', 0, 'Continuity');
  const progress = check('Progress', 0, 'Continuity');
  for (const result of [safety, progress]) {
    assert.match(result, /Model checking completed\. No error has been found\./);
    assert.match(result, /initial states: 2 distinct states generated/);
    assert.match(result, /, 0 states left on queue\./);
  }
  assert.match(progress, /Checking temporal properties for the complete state space/);

  const graph = readFileSync(join(work, 'Safety.dump'), 'utf8').split(/^State \d+:/m);
  const seen = (...facts) => reachable(graph, ...facts);
  seen('handover = "refused"', 'owner = 1', 'attempt = 1', 'stage = 1');
  seen('handover = "accepted"', 'owner = 2', 'attempt = 0', 'stage = 0',
    'work = [item |-> "event", epoch |-> 1, phase |-> "prepared"]');
  seen('declaration = 2', 'confirmed = FALSE', 'ack = [epoch |-> 1, boot |-> 1]');
  seen('owner = 2', 'confirmed = FALSE', 'ack = [epoch |-> 1, boot |-> 1]');
  seen('profile = "reset"', 'confirmed = FALSE', 'released = {"t801"}');
  seen('handover = "known"', 'turn = "t800"', 'wait = 1');
  seen('handover = "unknown"', 'turn = "t800"', 'wait = 2', 'released = {"t801"}');
  seen('route = "fixed"', 'owner = 2', 'released = {}',
    'stored = [event |-> "tcp", t800 |-> "none", t801 |-> "none", new |-> "none"]',
    'work = [item |-> "event", epoch |-> 2, phase |-> "prepared"]');
  seen('replay = "prior"', 'route = "mqtt"');
  seen('replay = "conflict"', 'route = "mqtt"');
  for (const profile of ['reset', 'rotation']) {
    seen('profile = "' + profile + '"', 'route = "mqtt"',
      'stored = [event |-> "tcp", t800 |-> "tcp", t801 |-> "tcp", new |-> "mqtt"]');
  }

  const stale = JSON.parse(readFileSync(new URL('stale-generation.json', import.meta.url)));
  const weakened = check('Stale', 13, 'Continuity');
  assert(weakened.includes('Action property ' + stale.property + ' is violated.'));
  const steps = JSON.parse(readFileSync(join(work, 'Stale.json'))).counterexample.action;
  steps.sort(([a], [b]) => a[0] - b[0]);
  assert.deepEqual(steps.map(([, step]) => [step.name, step.context ?? {}]), stale.actions);
  assert.deepEqual(steps.map(([, , [, state]]) => {
    assert.equal(state.profile, stale.profile);
    return { owner: state.owner, worker: state.work.epoch, event: state.stored.event };
  }), stale.observed);
  console.log('Reproduced', stale.property, 'after', steps.length, 'actions');

  const unfair = check('Unfair', 13, 'Continuity');
  assert.match(unfair, /Temporal property Progress was violated\./);
  console.log('Reproduced missing progress without fairness');
} finally {
  rmSync(work, { recursive: true, force: true });
}
