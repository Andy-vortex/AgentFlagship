// Where the focus goes when a panel closes: to what opened it, else to the place that was in, never to nowhere. And a
// panel whose report arrives late keeps the very button that has the focus (CI run 51678418491). The real Dialog and the
// panel for a local folder on the small page of fixtures/miniPage.ts; in a browser: scripts/verify-local-folder-browser.py.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { LocalProject, LocalProjectReport } from '@agent-office/shared';
import { PageEvent, User, openMiniPage, settle, type PageElement } from './fixtures/miniPage.ts';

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
const { Dialog } = await vite.ssrLoadModule('/src/components/Dialog.tsx');
const { LocalFolderDialog } = await vite.ssrLoadModule('/src/components/LocalFolderDialog.tsx');
const { useDialogFocus } = await vite.ssrLoadModule('/src/components/world/useDialogFocus.ts');
const { useLocalFolders } = await vite.ssrLoadModule('/src/localFolder/index.ts');

const h = React.createElement;
const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
after(async () => { app.unmount(); await settle(); await vite.close(); });
const focused = () => document.activeElement.getAttribute('id') ?? document.activeElement.localName;
const find = (selector: string): PageElement => {
  const el = document.querySelector(selector);
  assert.equal(!!el, true, selector);
  return el!;
};

test('a dialog that closes: back to its opener; disabled or gone by then, to the place that was in', async () => {
  const Page = ({ open, opener }: { open: boolean; opener: 'on' | 'off' | 'gone' }) => h('div', null,
    h('nav', { id: 'place', 'aria-label': '项目' }, opener !== 'gone' && h('button', { id: 'opener', disabled: opener === 'off' }, '打开')),
    h(Dialog, { open, onClose() {}, title: '窗口' }, h('button', { id: 'inside' }, '关闭')));
  for (const [opener, where] of [['on', 'opener'], ['off', 'place'], ['gone', 'place']] as const) {
    app.render(h(Page, { open: false, opener: 'on' }));
    await settle();
    find('[id="opener"]').focus();
    app.render(h(Page, { open: true, opener: 'on' }));
    await settle();
    assert.equal(focused(), 'inside');
    app.render(h(Page, { open: true, opener }));
    await settle();
    app.render(h(Page, { open: false, opener }));
    await settle();
    assert.equal(focused(), where, `the opener is ${opener}`);
  }
  app.render(null);
  await settle();
});

test('a side panel of the office that closes gives the focus to the place its opener was in when that is off by then', async () => {
  const Panel = ({ open, opener }: { open: boolean; opener: React.RefObject<HTMLElement> }) => {
    const box = React.useRef<HTMLDivElement>(null);
    useDialogFocus(box, open, noop, opener);
    return open ? h('div', { ref: box }, h('button', { id: 'inside' }, '关闭')) : null;
  };
  const noop = () => {};
  const opener = React.createRef<HTMLElement>();
  const page = (open: boolean, off: boolean) => h('div', null,
    h('nav', { id: 'place', 'aria-label': '办公室' }, h('button', { id: 'opener', ref: opener as React.Ref<HTMLButtonElement>, disabled: off }, '商店')), h(Panel, { open, opener }));
  for (const [off, where] of [[false, 'opener'], [true, 'place']] as const) {
    app.render(page(true, false));
    await settle();
    assert.equal(focused(), 'inside');
    app.render(page(true, off));
    await settle();
    app.render(page(false, off));
    await settle();
    assert.equal(focused(), where);
  }
  app.render(null);
  await settle();
});

const project: LocalProject = {
  id: '0123456789ab', path: 'D:\\资料', status: 'READY', hasCopy: true, problem: null, progress: null, ask: null, ignore: [], include: [],
  disabledRules: [], singleFileBytes: 1024, lastSyncAt: 1, createdAt: 1,
};
const none = { total: 0, items: [], include: 'no' };
const report = {
  scannedAt: 1, tier: 'direct', totalFiles: 1, totalBytes: 1, truncated: false, largestDirs: [], ignored: 0,
  leftOut: { sensitive: none, tooLarge: none, cloudOnly: none, unreadable: none, links: none, unsupportedNames: none },
  notes: { nestedRepos: none, readOnly: none, hardLinks: none, longPaths: none, kept: none },
} as unknown as LocalProjectReport;

test('a report that comes late does not take the focus from the button that closes its panel', async () => {
  useOfficeStore.setState({ wsStatus: 'disconnected' });
  app.render(h('nav', { 'aria-label': '项目' }, h('button', { id: 'opener' }, '所有项目'), h(LocalFolderDialog)));
  await settle();
  find('[id="opener"]').focus();
  const flow = { path: project.path, inspection: null, projectId: project.id, report: null, volume: null, defaultRules: [], busy: true, error: null };
  useLocalFolders.setState({ projects: { [project.id]: project }, flow });
  await settle();
  find('[data-testid="local-folder-close"]').focus();
  useLocalFolders.setState({ flow: { ...flow, busy: false, report } });
  await settle();
  assert.equal(document.activeElement.getAttribute('data-testid'), 'local-folder-close', 'the focus stays on the button');
  await new User().tap('Enter');
  assert.equal(useLocalFolders.getState().flow === null, true, 'and Enter closes the panel');
  assert.equal(focused(), 'opener');
});

// A tick agrees to bring one file in, out of the list the user was looking at.
test('a tick does not outlive the report it was made on', async () => {
  const listing = (scannedAt: number) => ({ ...report, scannedAt,
    leftOut: { ...report.leftOut, sensitive: { total: 1, items: [{ path: '密码.txt' }], include: 'tick' } } }) as unknown as LocalProjectReport;
  const flow = { path: project.path, inspection: null, projectId: project.id, volume: null, defaultRules: [], busy: false, error: null };
  useLocalFolders.setState({ projects: { [project.id]: project }, flow: { ...flow, report: listing(1) } });
  app.render(h(LocalFolderDialog));
  await settle();
  const again = () => find('[data-testid="local-folder-refresh"]').textContent;
  const tick = async () => {
    const box = find('input[type="checkbox"]');
    box.dispatchEvent(new PageEvent('click', { detail: 1, button: 0 }));
    await settle();
  };
  assert.equal(again(), '重新读取文件夹');
  await tick();
  assert.equal(again(), '按勾选重新导入', 'ticked');
  useLocalFolders.setState({ flow: { ...flow, busy: true, report: listing(1) } });
  await settle();
  assert.equal(again(), '按勾选重新导入', 'the same report: still ticked');
  useLocalFolders.setState({ flow: { ...flow, report: listing(2) } });
  await settle();
  assert.equal(again(), '重新读取文件夹', 'a new report: nothing is agreed to');
  app.render(null);
  await settle();
});
