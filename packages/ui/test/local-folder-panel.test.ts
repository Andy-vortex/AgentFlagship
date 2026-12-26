// The panel for a local folder, drawn for real on the small page of fixtures/miniPage.ts; in a browser:
// scripts/verify-local-folder-browser.py.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { LocalFolderInspection, LocalProject, LocalProjectReport } from '@agent-office/shared';
import { GIT_MIN_VERSION, gitInstallGuide } from '../src/components/gitGuideText.ts';
import { User, openMiniPage, settle, type PageElement } from './fixtures/miniPage.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true, writable: true, value: { getItem: () => null, setItem() {}, removeItem() {}, clear() {} },
});
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
const { useOfficeStore } = await vite.ssrLoadModule('/src/store/useOfficeStore.ts');
const { document } = openMiniPage();
Object.assign(globalThis, { MutationObserver: class { observe() {} disconnect() {} } });
Object.defineProperty(Element.prototype, 'parentElement', { configurable: true, get(this: Element) { return this.parentNode instanceof Element ? this.parentNode : null; } });
const { createRoot } = await import('react-dom/client');
const { LocalFolderDialog } = await vite.ssrLoadModule('/src/components/LocalFolderDialog.tsx');
const { apiClient } = await vite.ssrLoadModule('/src/api/client.ts');
const { useLocalFolders } = await vite.ssrLoadModule('/src/localFolder/index.ts');

const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
after(async () => { app.unmount(); await settle(); await vite.close(); });
useOfficeStore.setState({ wsStatus: 'disconnected' });
const find = (selector: string): PageElement => {
  const el = document.querySelector(selector);
  assert.equal(!!el, true, selector);
  return el!;
};

const project: LocalProject = {
  id: '0123456789ab', path: 'D:\\资料', status: 'READY', hasCopy: true, problem: null, progress: null, ask: null, ignore: [], include: [],
  disabledRules: [], singleFileBytes: 1024, lastSyncAt: 1, createdAt: 1,
};
const none = { total: 0, items: [], include: 'no' };
const report = (over: Partial<LocalProjectReport>) => ({
  scannedAt: 1, tier: 'direct', totalFiles: 1, totalBytes: 1, truncated: false, largestDirs: [], ignored: 0, ignoredFolders: none,
  leftOut: { sensitive: none, tooLarge: none, cloudOnly: none, unreadable: none, links: none, unsupportedNames: none },
  notes: { nestedRepos: none, readOnly: none, hardLinks: none, longPaths: none, kept: none }, ...over,
}) as unknown as LocalProjectReport;
const flow = { path: project.path, inspection: null, projectId: project.id, report: null, volume: null, defaultRules: [], busy: false, error: null };

test('the report names the folders that were left out, as text and with nothing hidden, and says how many are not named', async () => {
  const names = ['build/', '<img src=x onerror=alert(1)>/', '照片\u202Egpj/', '深'.repeat(5000) + '/'];
  useLocalFolders.setState({ projects: { [project.id]: project }, flow: { ...flow, report: report({
    ignored: 612, ignoredFolders: { total: 600, items: names.map(path => ({ path })), include: 'no' },
  }) } });
  app.render(React.createElement(LocalFolderDialog));
  await settle();
  const section = find('[data-testid="local-ignored-folders"]');
  assert.equal(section.querySelector('summary')!.textContent, '按忽略规则跳过的文件夹：600 个');
  const rows = section.querySelectorAll('li').map((li: PageElement) => li.textContent);
  assert.deepEqual(rows.slice(0, 3), ['build/', '<img src=x onerror=alert(1)>/', '照片\\u202Egpj/']);
  assert.ok(rows[3].length < 300, `${rows[3].length} characters`);
  assert.equal(document.querySelector('img') === null, true, 'a name is never markup');
  assert.match(section.textContent, /另外还跳过了 12 个单个的文件/);
  assert.match(section.textContent, /共 600 个，这里列出前 4 个，还有 596 个没有列出/);

  // Stored by a version that only counted.
  useLocalFolders.setState({ flow: { ...flow, report: { ...report({ ignored: 9 }), ignoredFolders: undefined } } });
  await settle();
  assert.match(find('[data-testid="local-ignored-folders"]').textContent, /跳过的：9 项.*重新读取一次文件夹/);
  useLocalFolders.setState({ flow: { ...flow, report: report({}) } });
  await settle();
  assert.equal(document.querySelector('[data-testid="local-ignored-folders"]') === null, true, 'nothing was left out');
});

const inspection = (over: Partial<LocalFolderInspection>): LocalFolderInspection => ({
  kind: 'localFolder', reason: null, gitAvailable: false, gitVersion: null, project: null, dataDir: 'C:\\data',
  volume: { fileSystem: null, writeBack: 'unknown', freeBytes: null, neededBytes: null, enough: null }, ...over,
});

test('without Git, or with one too old, the panel is the install guide for this computer; 「重新检测」 asks the kernel, once a press', async t => {
  const page = globalThis as unknown as { window: { agentOfficeDesktop?: unknown } };
  t.after(() => { delete page.window.agentOfficeDesktop; });
  const asked: string[] = [];
  let answer = inspection({});
  const { inspect, create } = apiClient.localProjects;
  t.after(() => { Object.assign(apiClient.localProjects, { inspect, create }); });
  Object.assign(apiClient.localProjects, {
    inspect: async (path: string) => { asked.push(path); return answer; },
    create: async () => { asked.push('agreed'); throw new Error('nobody agreed'); },
  });
  const user = new User();
  const recheck = '[data-testid="git-recheck"]';
  for (const system of ['windows', 'macos', 'linux'] as const) {
    page.window.agentOfficeDesktop = { platform: system };
    for (const gitVersion of [null, '2.17.1']) {
      answer = inspection({ gitVersion });
      asked.length = 0;
      app.render(null);
      await settle();
      app.render(React.createElement(LocalFolderDialog));
      await useLocalFolders.getState().pick('D:\\资料');
      await settle();
      const guide = gitInstallGuide(system, gitVersion);
      assert.equal(find('header').textContent, guide.title);
      assert.equal(find('[data-testid="git-install-guide"]').getAttribute('data-system'), system);
      const body = find('[data-testid="local-folder-body"]').textContent;
      assert.ok(body.includes(guide.intro) && body.includes(GIT_MIN_VERSION) && body.includes(gitVersion ?? '还没有找到它'), body);
      // One way to ask again and one to close: no second set of buttons beside the guide's.
      const buttons = find('[role="dialog"]').querySelectorAll('button').map((b: PageElement) => b.textContent);
      assert.deepEqual(buttons.filter((b: string) => b !== '复制'), ['重新检测', '关闭']);

      find(recheck).focus();
      await user.down('Enter');
      await user.keep('Enter', true);
      await user.keep('Enter', false);
      await user.up('Enter');
      await settle();
      assert.deepEqual(asked, ['D:\\资料', 'D:\\资料'], 'held down, it asks once');
    }
  }
  // Installed by now: on to the consent, and the key that asked does not agree to it.
  answer = inspection({ gitAvailable: true, gitVersion: '2.47.0' });
  asked.length = 0;
  find(recheck).focus();
  await user.down('Enter');
  await settle();
  const agree = find('[data-testid="local-folder-agree"]');
  assert.notEqual(document.activeElement.getAttribute('data-testid'), 'local-folder-agree');
  agree.focus();
  await user.keep('Enter', true);
  await user.keep('Enter', false);
  await user.up('Enter');
  assert.deepEqual(asked, ['D:\\资料']);
  useLocalFolders.getState().close();
  await settle();
});
