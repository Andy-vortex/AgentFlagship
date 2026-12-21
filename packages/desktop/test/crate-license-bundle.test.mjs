import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { checkPackagedCrateLicenses } from '../../../scripts/crate-licenses.mjs';
import { LICENSES_DIR } from '../../../scripts/npm-licenses.mjs';
import { prepareCrateLicenseBundle } from '../scripts/prepare-bundle.mjs';

const repoRoot = path.resolve(import.meta.dirname, '..', '..', '..');

test('prepareCrateLicenseBundle fetches the crates, then writes the crate licences and the Rust standard library copyright for the installer', (t) => {
  const res = fs.mkdtempSync(path.join(os.tmpdir(), 'ao-crate-bundle-'));
  t.after(() => fs.rmSync(res, { recursive: true, force: true }));

  const calls = [];
  const result = prepareCrateLicenseBundle({
    repoRoot,
    outDir: path.join(res, LICENSES_DIR),
    runCmd: (cmd, args, cwd) => calls.push([cmd, args, cwd]),
  });

  assert.ok(result.count >= 200, `expected >= 200 crates, got ${result.count}`);
  assert.deepEqual(result.files, ['THIRD-PARTY-CRATE-LICENSES.txt', 'RUST-STD-COPYRIGHT.html']);
  assert.deepEqual(calls, [['cargo', ['fetch', '--locked'], repoRoot]]);
  assert.deepEqual(checkPackagedCrateLicenses(res, repoRoot), []);
});
