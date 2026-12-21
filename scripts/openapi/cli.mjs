import { lstatSync, mkdirSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { checkBundle, generateBundle } from './bundle.mjs';
import { assertRealSourcePath } from './layout.mjs';
import { repositoryRoot, runRedocly } from './tool.mjs';

function main(args) {
  const [purpose] = args;
  if (args.length !== 1 || !['lint', 'check', 'bundle'].includes(purpose)) {
    throw new Error('Usage: node scripts/openapi/cli.mjs <lint|check|bundle>');
  }

  const source = resolve(repositoryRoot, 'contracts/http/openapi/openapi.yaml');
  const config = resolve(repositoryRoot, 'contracts/http/redocly.yaml');
  assertRealSourcePath(source, repositoryRoot);
  assertRealSourcePath(config, repositoryRoot);
  if (purpose === 'lint') {
    return runRedocly(['lint', source, '--config', config, '--lint-config=error']);
  }

  const committed = resolve(repositoryRoot, 'contracts/http/dist/openapi.json');
  const dist = dirname(committed);
  const directory = lstatSync(dist, { throwIfNoEntry: false });
  if (directory?.isSymbolicLink()) {
    throw new Error(`OpenAPI bundle paths must not use symlinks or junctions: ${dist}`);
  }
  if (!directory && purpose === 'bundle') {
    mkdirSync(dist);
  } else if (!directory?.isDirectory()) {
    throw new Error(`Expected a real directory at ${dist}.`);
  }
  const artifact = lstatSync(committed, { throwIfNoEntry: false });
  if (artifact?.isSymbolicLink()) {
    throw new Error(`OpenAPI bundle paths must not use symlinks or junctions: ${committed}`);
  }
  if (artifact && !artifact.isFile()) {
    throw new Error(`Expected a regular file at ${committed}.`);
  }
  const options = { source, config, committed, run: runRedocly };
  if (purpose === 'check') return checkBundle(options);
  generateBundle(options);
}

try {
  main(process.argv.slice(2));
} catch (error) {
  console.error(error.message);
  process.exitCode = 1;
}
