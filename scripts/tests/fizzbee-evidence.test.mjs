import { rejects } from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { verifyCheckerOutput } from '../fizzbee-evidence.mjs';

const expected = ['StaleARejectedBeforeBCommits', 'StaleARejectedAfterBCommits'];
const completed = {
  code: 0,
  signal: null,
  stdout: 'PASSED: Model checker completed successfully\n',
  stderr: '',
};
const invariants = [
  { name: 'StaleCompletionPreservesState', temporalOperators: ['always'] },
  { name: 'StaleARejectedAfterBCommits', temporalOperators: ['exists'] },
  { name: 'StaleARejectedBeforeBCommits', temporalOperators: ['exists'] },
];

async function statesFixture(t, declarations, records = []) {
  const states = await mkdtemp(join(tmpdir(), 'fleetiq-fizzbee-fixture-'));
  t.after(() => rm(states, { recursive: true, force: true }));
  await writeFile(join(states, 'spec_ast.json'), JSON.stringify({ invariants: declarations }));
  if (records.length > 0) {
    // Each compact fixture record fits a one-byte protobuf length.
    const wire = records.flatMap((record) => [
      Buffer.from([0x0a, Buffer.byteLength(record)]),
      Buffer.from(record),
    ]);
    await writeFile(join(states, 'nodes_000000_of_000000.pb'), Buffer.concat(wire));
  }
  return states;
}

test('accepts explicit checker success and both witnesses across yield nodes', async (t) => {
  const states = await statesFixture(t, invariants, [
    '{"name":"yield","witness":[[false,true,false]]}',
    '{"name":"yield","witness":[[false,false,true]]}',
  ]);
  await verifyCheckerOutput(completed, states, expected);
});

test('rejects a missing witness declaration after successful checker output', async (t) => {
  const states = await statesFixture(t, invariants.slice(0, 2));
  await rejects(verifyCheckerOutput(completed, states, expected), {
    message: 'Missing witness declaration: StaleARejectedBeforeBCommits.',
  });
});

test('rejects the checker zero exit and reports the unreachable witness', async () => {
  const output = {
    ...completed,
    stdout: 'FAILED: Expected states never reached\n',
    stderr: 'Invariant 0: StaleARejectedAfterBCommits\n',
  };
  await rejects(verifyCheckerOutput(output, '', expected), {
    message: 'Checker exit 0: FAILED: Expected states never reached, Invariant 0: StaleARejectedAfterBCommits.',
  });
});

test('rejects a witness seen only outside a yield node even after explicit success', async (t) => {
  const states = await statesFixture(t, invariants, [
    '{"name":"yield","witness":[[false,false,true]]}',
    '{"name":"action","witness":[[false,true,false]]}',
  ]);
  await rejects(verifyCheckerOutput(completed, states, expected), {
    message: 'Missing reachability evidence for: StaleARejectedAfterBCommits.',
  });
});

test('rejects absent reachability files even after explicit success', async (t) => {
  const states = await statesFixture(t, invariants);
  await rejects(verifyCheckerOutput(completed, states, expected), {
    message: 'Missing reachability evidence for: StaleARejectedBeforeBCommits, StaleARejectedAfterBCommits.',
  });
});

test('rejects zero exit without explicit checker success', async () => {
  await rejects(verifyCheckerOutput({ ...completed, stdout: '' }, '', expected), {
    message: 'Checker exit 0: missing exhaustive checker success.',
  });
});
