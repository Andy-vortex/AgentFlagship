import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import {
  LICENSES_DIR,
  NOTICES_COPY,
  checkPackagedLicenses,
} from '../../../scripts/npm-licenses.mjs';
import { prepareLicenseBundle } from '../scripts/prepare-bundle.mjs';

const repoRoot = path.resolve(import.meta.dirname, '..', '..', '..');

test('prepareLicenseBundle writes the npm licences, their NOTICE files and THIRD-PARTY-NOTICES.md for the installer', (t) => {
  const res = fs.mkdtempSync(path.join(os.tmpdir(), 'ao-license-bundle-'));
  t.after(() => fs.rmSync(res, { recursive: true, force: true }));

  const outDir = path.join(res, LICENSES_DIR);
  const result = prepareLicenseBundle({ repoRoot, outDir });
  assert.ok(result.count >= 150, `expected >= 150 packages, got ${result.count}`);
  assert.deepEqual(checkPackagedLicenses(res, repoRoot), []);

  const bundledNotices = fs.readFileSync(path.join(outDir, NOTICES_COPY));
  const repoNotices = fs.readFileSync(path.join(repoRoot, NOTICES_COPY));
  assert.deepEqual(bundledNotices, repoNotices);
});

test('the installer takes bundle/licenses as resources/licenses', () => {
  const desktopPkg = JSON.parse(
    fs.readFileSync(path.join(repoRoot, 'packages', 'desktop', 'package.json'), 'utf8'),
  );
  const extraResources = desktopPkg.build?.extraResources ?? [];
  const licenseEntries = extraResources.filter(
    (entry) => entry.from === 'bundle/licenses' && entry.to === 'licenses',
  );
  assert.equal(licenseEntries.length, 1);
  assert.deepEqual(licenseEntries[0], { from: 'bundle/licenses', to: 'licenses' });

  const ownLicenseEntries = extraResources.filter(
    (entry) => entry.to === 'AgentFlagship-LICENSE.txt',
  );
  assert.equal(ownLicenseEntries.length, 1);
});
