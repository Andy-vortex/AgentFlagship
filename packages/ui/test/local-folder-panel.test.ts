// The panel for a local folder, drawn for real on the small page of fixtures/miniPage.ts; in a browser:
// scripts/verify-local-folder-browser.py.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { LocalProject, LocalProjectReport } from '@agent-office/shared';
import { openMiniPage, settle, type PageElement } from './fixtures/miniPage.ts';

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
