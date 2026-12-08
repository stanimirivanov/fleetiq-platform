import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { createReadStream, createWriteStream } from 'node:fs';
import { copyFile, mkdir, mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, dirname, join } from 'node:path';
import { Readable } from 'node:stream';
import { pipeline } from 'node:stream/promises';
import { fileURLToPath } from 'node:url';
import { verifyCheckerOutput } from './fizzbee-evidence.mjs';

// Release pin qualified by the two model pilots.
const version = 'v0.5.4';
const release = `fizzbee-${version}-linux_x86`;
const checksum = '8a1d0900f9ad920002151922337912e11f9e588a2f1196249fe40bf75370f782';
const models = {
  'alert-acknowledgement/alert_acknowledgement.fizz': [
    'PendingReceiptVisibleOnlyInHistoryWhenFiring',
    'OriginalAuthorRetriesPendingWhileFiring',
    'LaterVersionHasItsOwnReceipt',
    'OriginalAuthorRetriesAfterResolution',
    'OriginalAuthorDeniedAfterRevocation',
    'CompetingAuthorConflicts',
    'TenantReceiptsAreIndependent',
    'CrossTenantWithoutGrantDenied',
    'UnobservedConflicts',
    'ResolvedVersionConflicts',
  ],
  'durable-replay-lease-fencing/durable_replay_lease_fencing.fizz': [
    'StaleARejectedBeforeBCommits',
    'StaleARejectedAfterBCommits',
  ],
};

async function installChecker(scratch) {
  const archive = join(scratch, `${release}.tar.gz`);
  if (process.env.FIZZBEE_ARCHIVE) {
    await copyFile(process.env.FIZZBEE_ARCHIVE, archive);
  } else {
    const response = await fetch(`https://github.com/fizzbee-io/fizzbee/releases/download/${version}/${release}.tar.gz`, {
      signal: AbortSignal.timeout(180_000),
    });
    if (!response.ok) throw new Error(`Official checker download failed (HTTP ${response.status}).`);
    await pipeline(Readable.fromWeb(response.body), createWriteStream(archive));
  }
  const hash = createHash('sha256');
  for await (const chunk of createReadStream(archive)) hash.update(chunk);
  const actual = hash.digest('hex');
  if (actual !== checksum) throw new Error(`Archive SHA-256 mismatch (expected ${checksum}, got ${actual}).`);
  console.log(`FizzBee ${version} (Linux x86-64), verified archive SHA-256 ${actual}`);

  const unpack = spawnSync('tar', ['-xzf', archive, '--no-same-owner', '--no-same-permissions', '-C', scratch], {
    stdio: 'inherit',
  });
  if (unpack.error) throw unpack.error;
  if (unpack.status !== 0) throw new Error('Checker archive extraction failed.');
  return join(scratch, release, 'fizz');
}

async function checkModel(checker, scratch, model, expected) {
  const name = dirname(model);
  const directory = join(scratch, name);
  const file = basename(model);
  await mkdir(directory);
  const source = fileURLToPath(new URL(`../examples/model-based-testing/${model}`, import.meta.url));
  await copyFile(source, join(directory, file));
  console.log(`Checking ${name}`);
  const child = spawn(checker, ['--output-dir', 'states', file], {
    cwd: directory,
    env: { ...process.env, TMPDIR: scratch },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let stdout = '';
  let stderr = '';
  child.stdout.setEncoding('utf8').on('data', (chunk) => {
    stdout += chunk;
    process.stdout.write(chunk);
  });
  child.stderr.setEncoding('utf8').on('data', (chunk) => {
    stderr += chunk;
    process.stderr.write(chunk);
  });
  const [code, signal] = await once(child, 'close');
  await verifyCheckerOutput({ code, signal, stdout, stderr }, join(directory, 'states'), expected);
  console.log(`${name}: PASS (${expected.length} reachable witnesses)`);
}

async function main() {
  if (process.platform !== 'linux' || process.arch !== 'x64') {
    throw new Error(`FizzBee ${version} verification requires Linux x86-64.`);
  }
  const scratch = await mkdtemp(join(tmpdir(), 'fleetiq-fizzbee-'));
  try {
    const checker = await installChecker(scratch);
    for (const [model, expected] of Object.entries(models)) {
      try {
        await checkModel(checker, scratch, model, expected);
      } catch (error) {
        console.error(`${dirname(model)}: FAIL — ${error.message}`);
        process.exitCode = 1;
      }
    }
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
}

try {
  await main();
} catch (error) {
  console.error(`FizzBee ${version}: FAIL — ${error.message}`);
  process.exitCode = 1;
}
