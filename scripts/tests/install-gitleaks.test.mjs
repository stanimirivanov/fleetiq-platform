import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

const installer = readFileSync(new URL('../install-gitleaks.mjs', import.meta.url), 'utf8');
const pins = {
  x64: '551f6fc83ea457d62a0d98237cbad105af8d557003051f41f3e7ca7b3f2470eb',
  arm64: 'e4a487ee7ccd7d3a7f7ec08657610aa3606637dab924210b3aee62570fb4b080',
};

function install(t, { arch = 'x64', version = '8.30.1', corrupt, missingTar, tamper } = {}) {
  const root = mkdtempSync(join(tmpdir(), 'gitleaks-test-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const scratch = join(root, 'scratch');
  const destination = join(root, 'target/tools/gitleaks');
  mkdirSync(scratch);
  mkdirSync(destination, { recursive: true });
  mkdirSync(join(root, 'scripts'));
  writeFileSync(join(destination, 'gitleaks'), 'previous install');
  const binary = `#!/bin/sh\n[ "$1" = version ] || exit 1\necho ${version}\n`;
  writeFileSync(join(root, 'gitleaks'), binary);
  const bytes = corrupt ? Buffer.from('invalid archive')
    : execFileSync('tar', ['-czf', '-', 'gitleaks'], { cwd: root });

  // Change only a reviewed digest in the disposable copy. The tamper case
  // runs the unmodified installer against the same synthetic release.
  const digest = createHash('sha256').update(bytes).digest('hex');
  const script = tamper || !pins[arch] ? installer : installer.replace(pins[arch], digest);
  writeFileSync(join(root, 'scripts/install-gitleaks.mjs'), script);
  writeFileSync(join(root, 'archive'), bytes);
  const child = spawnSync(process.execPath, ['--input-type=module', '--eval', `
    import assert from 'node:assert/strict';
    import { readFileSync } from 'node:fs';
    Object.defineProperty(process, 'arch', { value: '${arch}' });
    globalThis.fetch = async url => {
      assert.equal(url, 'https://github.com/gitleaks/gitleaks/releases/download/v8.30.1/gitleaks_8.30.1_linux_${arch}.tar.gz');
      return new Response(readFileSync('archive'));
    };
    await import('./scripts/install-gitleaks.mjs');
  `], {
    cwd: root, encoding: 'utf8',
    env: { TMPDIR: scratch, PATH: missingTar ? scratch : process.env.PATH },
  });
  assert.ifError(child.error);
  assert.deepEqual(readdirSync(scratch), []);
  assert.deepEqual(readdirSync(destination), ['gitleaks']);
  const executable = join(destination, 'gitleaks');
  const installed = readFileSync(executable, 'utf8');
  assert.equal(installed, child.status === 0 ? binary : 'previous install');
  if (child.status === 0) {
    assert.equal(execFileSync(executable, ['version'], { encoding: 'utf8' }), '8.30.1\n');
  }
  return child;
}

for (const arch of Object.keys(pins)) {
  test(`Linux ${arch} release selection and verified publication`, t => {
    const child = install(t, { arch });
    assert.equal(child.status, 0, child.stderr);
  });
}

for (const [name, options, diagnostic] of [
  ['unsupported architecture', { arch: 'ia32' }, 'Pinned Gitleaks installation supports Linux x64/arm64.'],
  ['tampered archive before tar', { tamper: true, missingTar: true }, 'Gitleaks archive checksum mismatch'],
  ['invalid archive', { corrupt: true }, 'Gitleaks archive extraction failed'],
  ['missing tar', { missingTar: true }, 'Gitleaks archive extraction failed'],
  ['version suffix', { version: '8.30.1-dev' }, 'Extracted Gitleaks version does not match'],
]) {
  test(`rejects ${name} and preserves the previous installation`, t => {
    const child = install(t, options);
    assert.equal(child.status, 1, child.stderr);
    assert.ok(child.stderr.includes(`\nError: ${diagnostic}`), child.stderr);
  });
}
