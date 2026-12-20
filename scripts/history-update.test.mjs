import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { historyWindow } from '../packages/ui/src/utils/historyWindow.ts';
import { checkForAppUpdate } from '../packages/ui/src/utils/update.ts';
import { buildChannel, verifyVersion } from './verify-version.mjs';

const messages = n => Array.from({ length: n }, (_, i) => ({ id: String(i), type: 'USER_TEXT' }));

test('empty and short conversations do not page', () => {
  for (const n of [0, 1, 100]) {
    const all = messages(n);
    const page = historyWindow(all);
    assert.equal(page.visible, all);
    assert.equal(page.older, undefined);
    assert.equal(page.newer, undefined);
  }
});

test('a partial first page and all full pages cover the timeline once in both directions', () => {
  for (const n of [101, 199, 200, 201, 5001]) {
    const all = messages(n);
    let page = historyWindow(all);
    const ids = [];
    for (;;) {
      ids.unshift(...page.visible);
      if (!page.older) break;
      page = historyWindow(all, page.older);
    }
    assert.deepEqual(ids, all);
    const forward = [];
    for (;;) {
      forward.push(...page.visible);
      if (page.end === n) break;
      page = historyWindow(all, page.newer);
    }
    assert.deepEqual(forward, all);
  }
});

test('old approval and stream stay actionable without duplicate cards', () => {
  const all = messages(210);
  all[0].planPayload = { status: 'PENDING' };
  all[3].streaming = true;
  all[4].type = 'SUPERVISOR_PLAN';
  all[200].planPayload = { status: 'PENDING' };
  const page = historyWindow(all);
  assert.equal(page.pending, 2);
  assert.deepEqual(page.visible, [all[0], all[3], all[4], ...all.slice(-100)]);
  all[0].planPayload.status = 'APPROVED';
  all[3].streaming = false;
  assert.deepEqual(historyWindow(all).visible, [all[4], ...all.slice(-100)]);
});

test('snapshot additions preserve the reading anchor; missing anchor returns to live tail', () => {
  const all = messages(250);
  const anchor = historyWindow(all).older;
  const resumed = messages(252);
  assert.deepEqual(historyWindow(resumed, anchor).visible, all.slice(50, 150));
  assert.deepEqual(historyWindow(resumed, 'gone').visible, resumed.slice(-100));
});

const release = { tag_name: 'v1.5.0', assets: ['src.zip', 'app.exe', 'app-x64.dmg', 'app-universal.dmg', 'app-arm64.dmg']
  .map(name => ({ name, browser_download_url: 'https://example.invalid/' + name })) };
const check = (overrides = {}, data = {}) => checkForAppUpdate({
  currentVersion: '1.5.0-rc.1', platform: 'macos', arch: 'arm64', ...overrides,
  fetchImpl: async () => ({ ok: true, json: async () => ({ ...release, ...data }) }),
});

test('macos and darwin prefer native DMG, then universal, never another CPU or a source ZIP', async () => {
  for (const platform of ['darwin', 'macos']) {
    for (const arch of ['arm64', 'x64']) {
      const result = await check({ platform, arch });
      assert.equal(result.status, 'update-available');
      assert.equal(result.latest.downloadUrl, 'https://example.invalid/app-' + arch + '.dmg');
    }
  }
  assert.equal((await check({ arch: undefined })).latest.downloadUrl, 'https://example.invalid/app-universal.dmg');
  assert.equal((await check({}, { assets: release.assets.slice(0, 3) })).latest.downloadUrl, null);
  for (const platform of ['web', 'windows', 'linux']) {
    assert.equal((await check({ platform })).latest.downloadUrl, null);
  }
});

test('same build, ahead of public release, invalid tags and prereleases are distinct', async () => {
  assert.equal((await check({ currentVersion: '1.5.0' })).status, 'up-to-date');
  assert.equal((await check({}, { tag_name: 'v1.2.0' })).status, 'ahead');
  for (const data of [{ draft: true }, { prerelease: true }, { tag_name: 'v2.0.0-rc.1' },
    { tag_name: 'latest' }, { tag_name: 'v2.00.0' }, { tag_name: '' }]) {
    const result = await check({}, data);
    assert.equal(result.status, 'error');
    assert.equal(result.latest, null);
  }
});

test('package channels follow release version, not the build machine', () => {
  assert.equal(buildChannel('1.5.0'), 'stable');
  for (const pre of ['alpha.1', 'beta.2', 'rc.10']) assert.equal(buildChannel('1.5.0-' + pre), 'dev');
  for (const bad of ['1.5', 'v1.5.0', '1.5.0-rc', '01.5.0']) assert.throws(() => buildChannel(bad));
});

test('desktop packaging guard rejects package and release-note drift', t => {
  const root = mkdtempSync(join(tmpdir(), 'af-versions-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const write = (file, value) => writeFileSync(join(root, file), value);
  const pkg = JSON.stringify({ version: '1.5.0' });
  write('package.json', pkg);
  for (const name of ['desktop', 'kernel', 'shared', 'ui']) {
    mkdirSync(join(root, 'packages', name), { recursive: true });
    write('packages/' + name + '/package.json', pkg);
  }
  mkdirSync(join(root, 'crates/kernel'), { recursive: true });
  write('crates/kernel/Cargo.toml', '[package]\nname = "agentflagship-kernel"\nversion = "0.1.0"\n');
  assert.throws(() => verifyVersion(root), /Cargo\.toml.*版本/);
  write('crates/kernel/Cargo.toml', '[package]\nname = "agentflagship-kernel"\nversion = "1.5.0"\n');
  write('packages/ui/package.json', '{"version":"1.4.0"}');
  assert.throws(() => verifyVersion(root), /ui.*版本/);
  write('packages/ui/package.json', pkg);
  const link = '[notes](./docs/releases/v1.5.0.md)';
  write('README.md', '# AgentFlagship · v1.5.0 stable ' + link);
  write('CHANGELOG.md', '## [1.5.0] missing link\n## [1.4.0] ' + link);
  assert.throws(() => verifyVersion(root), /缺少版本说明/);
  write('CHANGELOG.md', '## [1.5.0] ' + link);
  mkdirSync(join(root, 'docs/releases'), { recursive: true });
  write('docs/releases/v1.5.0.md', '# AgentFlagship v1.5.0-rc.1 build');
  assert.throws(() => verifyVersion(root), /版本说明标题/);
  write('docs/releases/v1.5.0.md', '# AgentFlagship v1.5.0 stable');
  assert.deepEqual(verifyVersion(root), { version: '1.5.0', channel: 'stable' });
  // After D1 removes packages/kernel, version verification still passes against desktop/shared/ui + Cargo.toml.
  rmSync(join(root, 'packages/kernel'), { recursive: true, force: true });
  assert.deepEqual(verifyVersion(root), { version: '1.5.0', channel: 'stable' });
});
