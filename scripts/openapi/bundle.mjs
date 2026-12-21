import { mkdtempSync, readFileSync, renameSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';

function withBundle({ source, config, run }, temporaryParent, consume) {
  const temporaryDirectory = mkdtempSync(join(temporaryParent, 'fleetiq-openapi-'));
  const generated = join(temporaryDirectory, 'openapi.json');
  try {
    run([
      'bundle', source,
      '--config', config,
      '--output', generated,
      '--component-renaming-conflicts-severity=error',
    ]);
    consume(generated);
  } finally {
    // Throwing instead of process.exit lets finally clean up failed launches,
    // nonzero exits, missing output, and stale artifacts as well as successful runs.
    rmSync(temporaryDirectory, { recursive: true, force: true });
  }
}

/** Compare bytes without changing the committed contract, including on failure. */
export function checkBundle(options) {
  withBundle(options, options.temporaryParent ?? tmpdir(), (generated) => {
    if (!readFileSync(generated).equals(readFileSync(options.committed))) {
      throw new Error('OpenAPI bundle is stale; run pnpm bundle:openapi and commit contracts/http/dist/openapi.json.');
    }
  });
}

/** Stage beside the destination so a successful rename publishes the entire file. */
export function generateBundle(options) {
  withBundle(options, dirname(options.committed), (generated) => renameSync(generated, options.committed));
}
