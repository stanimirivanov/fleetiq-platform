import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { cpSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { repositoryRoot } from '../tool.mjs';

function invoke(root, args, env = process.env) {
  const result = spawnSync(process.execPath, ['scripts/openapi/cli.mjs', ...args], {
    cwd: root, encoding: 'utf8', env, timeout: 30_000,
  });
  assert.ifError(result.error);
  return result;
}

test('the OpenAPI CLI requires exactly one known purpose and accepts no overrides', (context) => {
  const { root, committed } = fixture(context);
  for (const args of [[], ['unknown'], ['lint', '--skip-rule'], ['check', 'bundle'], ['bundle', '--output']]) {
    const result = invoke(root, args);
    assert.equal(result.status, 1);
    assert.match(result.stderr, /Usage: .*lint\|check\|bundle/u);
    assert.equal(readFileSync(committed, 'utf8'), 'stale');
  }
});

function fixture(context) {
  const root = mkdtempSync(join(tmpdir(), 'fleetiq-openapi-cli-'));
  context.after(() => rmSync(root, { recursive: true, force: true }));
  cpSync(join(repositoryRoot, 'scripts/openapi'), join(root, 'scripts/openapi'), { recursive: true });
  cpSync(join(repositoryRoot, 'package.json'), join(root, 'package.json'));
  symlinkSync(join(repositoryRoot, 'node_modules'), join(root, 'node_modules'), 'junction');
  const http = join(root, 'contracts/http');
  const source = join(http, 'openapi/openapi.yaml');
  mkdirSync(join(http, 'openapi'), { recursive: true });
  writeFileSync(source, 'openapi: 3.1.1\ninfo: { title: Fixture, version: "1" }\npaths: {}\n');
  writeFileSync(join(http, 'redocly.yaml'), 'extends: [minimal]\n');
  const dist = join(http, 'dist');
  mkdirSync(dist);
  const committed = join(dist, 'openapi.json');
  writeFileSync(committed, 'stale');
  return { root, source, dist, committed };
}

test('only explicit generation replaces stale bytes, even with ambient output overrides', (context) => {
  const { root, committed, dist, source } = fixture(context);
  const env = { ...process.env, REDOCLY_CLI_BUNDLE_OUTPUT: join(root, 'diverted.json'), REDOCLY_CLI_BUNDLE_CONFIG: 'missing.yaml' };
  const stale = invoke(root, ['check'], env);
  assert.equal(stale.status, 1);
  assert.match(stale.stderr, /bundle is stale/u);
  assert.equal(readFileSync(committed, 'utf8'), 'stale');

  const generation = invoke(root, ['bundle'], env);
  assert.equal(generation.status, 0, generation.stderr);
  const bytes = readFileSync(committed);
  assert.equal(JSON.parse(bytes).info.title, 'Fixture');
  const fresh = invoke(root, ['check'], env);
  assert.equal(fresh.status, 0, fresh.stderr);
  assert.deepEqual(readFileSync(committed), bytes);

  writeFileSync(source, 'openapi: [');
  const failed = invoke(root, ['bundle']);
  assert.equal(failed.status, 1);
  assert.match(failed.stderr, /Redocly did not complete successfully/u);
  assert.deepEqual(readFileSync(committed), bytes);
  assert.deepEqual(readdirSync(dist), ['openapi.json']);
});

test('all purposes refuse a mismatched Redocly installation', (context) => {
  const { root, committed } = fixture(context);
  writeFileSync(join(root, 'package.json'), JSON.stringify({ devDependencies: { '@redocly/cli': '0.0.0' } }));
  for (const purpose of ['lint', 'check', 'bundle']) {
    const result = invoke(root, [purpose]);
    assert.equal(result.status, 1);
    assert.match(result.stderr, /does not match the reviewed package.json pin/u);
  }
  assert.equal(readFileSync(committed, 'utf8'), 'stale');
});

test('bundle operations refuse a redirected distribution directory', (context) => {
  const { root, dist, committed } = fixture(context);
  const target = join(root, 'redirected');
  mkdirSync(target);
  rmSync(dist, { recursive: true });
  symlinkSync(target, dist, 'junction');
  writeFileSync(committed, 'stale');
  for (const purpose of ['check', 'bundle']) {
    const result = invoke(root, [purpose]);
    assert.equal(result.status, 1);
    assert.match(result.stderr, /symlinks/u);
    assert.equal(readFileSync(committed, 'utf8'), 'stale');
  }
});

test('bundle operations require a real directory at the distribution path', (context) => {
  const { root, dist } = fixture(context);
  rmSync(dist, { recursive: true });
  writeFileSync(dist, 'keep');
  for (const purpose of ['check', 'bundle']) {
    const result = invoke(root, [purpose]);
    assert.equal(result.status, 1);
    assert.match(result.stderr, /real directory/u);
    assert.ok(result.stderr.includes(dist));
    assert.equal(readFileSync(dist, 'utf8'), 'keep');
  }
});

test('bundle operations refuse a directory in place of the published file', (context) => {
  const { root, committed } = fixture(context);
  rmSync(committed);
  mkdirSync(committed);
  for (const purpose of ['check', 'bundle']) {
    const result = invoke(root, [purpose]);
    assert.equal(result.status, 1);
    assert.match(result.stderr, /regular file/u);
    assert.ok(result.stderr.includes(committed));
    assert.deepEqual(readdirSync(committed), []);
  }
});

test('bundle operations refuse a FIFO without reading or replacing it', { skip: process.platform === 'win32' }, (context) => {
  const { root, committed } = fixture(context);
  rmSync(committed);
  const fifo = spawnSync('mkfifo', [committed], { encoding: 'utf8' });
  assert.ifError(fifo.error);
  assert.equal(fifo.status, 0, fifo.stderr);
  for (const purpose of ['check', 'bundle']) {
    const result = invoke(root, [purpose]);
    assert.equal(result.status, 1);
    assert.match(result.stderr, /regular file/u);
    assert.ok(result.stderr.includes(committed));
    assert.ok(lstatSync(committed).isFIFO());
  }
});
