import { readdir, readFile } from 'node:fs/promises';
import { join } from 'node:path';

// v0.5.4 graph.proto encodes Nodes as repeated field 1, each a JSON string.
function* nodeRecords(bytes) {
  for (let offset = 0; offset < bytes.length;) {
    if (bytes[offset++] !== 0x0a) throw new Error('Unexpected field in checker node evidence.');
    let length = 0;
    for (let shift = 0; ; shift += 7) {
      if (shift >= 35 || offset >= bytes.length) throw new Error('Invalid checker node record length.');
      const byte = bytes[offset++];
      length += (byte & 0x7f) * 2 ** shift;
      if (byte < 0x80) break;
    }
    if (length === 0 || offset + length > bytes.length) throw new Error('Truncated checker node record.');
    yield JSON.parse(bytes.toString('utf8', offset, offset + length));
    offset += length;
  }
}

async function verifyWitnesses(states, expected) {
  const { invariants } = JSON.parse(await readFile(join(states, 'spec_ast.json'), 'utf8'));
  const declared = new Map();
  for (const [index, { name, temporalOperators }] of invariants.entries()) {
    if (!temporalOperators.includes('exists')) continue;
    if (declared.has(name)) throw new Error(`Duplicate witness declaration ${name}.`);
    declared.set(name, index);
  }
  const missing = expected.filter((name) => !declared.has(name));
  if (missing.length > 0) throw new Error(`Missing witness declaration: ${missing.join(', ')}.`);
  const unexpected = [...declared.keys()].filter((name) => !expected.includes(name));
  if (unexpected.length > 0) throw new Error(`Unexpected witness declaration: ${unexpected.join(', ')}.`);

  const remaining = new Set(expected);
  const shards = (await readdir(states)).filter((file) => /^nodes_\d+_of_\d+\.pb$/.test(file));
  for (const shard of shards) {
    for (const { name: nodeType, witness } of nodeRecords(await readFile(join(states, shard)))) {
      // The checker evaluates these exists assertions at yield nodes. Both models use one AST.
      if (nodeType !== 'yield') continue;
      if (witness?.length !== 1 || witness[0]?.length !== invariants.length) {
        throw new Error('Invalid witness matrix in checker node evidence.');
      }
      for (const [name, index] of declared) {
        if (witness[0][index] === true) remaining.delete(name);
      }
    }
  }
  if (remaining.size > 0) throw new Error(`Missing reachability evidence for: ${[...remaining].join(', ')}.`);
}

export async function verifyCheckerOutput({ code, signal, stdout, stderr }, states, expected) {
  const lines = `${stdout}\n${stderr}`.split(/\r?\n/);
  const failures = lines.filter((line) => /^(?:FAILED:|DEADLOCK|Invariant \d+:)/.test(line));
  const success = stdout.split(/\r?\n/).includes('PASSED: Model checker completed successfully');
  if (code !== 0 || !success || failures.length > 0) {
    const status = signal ? `signal ${signal}` : `exit ${code}`;
    const detail = failures.join(', ') || 'missing exhaustive checker success';
    throw new Error(`Checker ${status}: ${detail}.`);
  }
  await verifyWitnesses(states, expected);
}
