// The panel for a local folder, drawn for real on the small page of fixtures/miniPage.ts; in a browser:
// scripts/verify-local-folder-browser.py.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { LocalFolderInspection, LocalProject, LocalProjectReport } from '@agent-office/shared';
import { GIT_MIN_VERSION, gitInstallGuide } from '../src/components/gitGuideText.ts';
import { OLD_CONTENT_HINT, OLD_CONTENT_LINES, consentLines } from '../src/localFolder/model.ts';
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

test('every sensitive file can be told from the others before it is ticked, and the panel does not say that old content is out of reach', async () => {
  const deep = (mid: string) => '深'.repeat(200) + mid + '层'.repeat(200) + '/secret.txt';
  const odd = [deep('甲'), deep('乙'), '密\n钥.key', '密钥\u202Eyek.txt', '密  钥.key'];
  const names = [...odd, ...Array.from({ length: 495 }, (_, n) => `客户/${n}/secret.txt`)];
  const shown = report({ ignored: 1, ignoredFolders: { total: 1, items: [{ path: '私人/' }], include: 'no' } });
  shown.leftOut = { ...shown.leftOut, sensitive: { total: 612, items: names.map(path => ({ path })), include: 'tick' } };
  useLocalFolders.setState({ projects: { [project.id]: { ...project, ignore: ['/' + deep('丙') + '/'] } }, flow: { ...flow, report: shown, defaultRules: [{ rule: 'build/', locked: false }] } });
  app.render(React.createElement(LocalFolderDialog));
  await settle();
  const rows = find('[data-testid="local-left-out-sensitive"]').querySelectorAll('li').map((li: PageElement) => li.textContent);
  assert.equal(rows.length, 500);
  assert.deepEqual(rows.slice(0, 5), [deep('甲'), deep('乙'), '密\\u000A钥.key', '密钥\\u202Eyek.txt', '密 \\u0020钥.key']);
  assert.equal(new Set(rows).size, 500);
  assert.match(find('[data-testid="local-left-out-sensitive"]').textContent, /共 612 个，这里列出前 500 个，还有 112 个没有列出/);
  assert.equal(find('[data-testid="local-ignored"]').querySelector('li')!.textContent, deep('丙') + '/', 'a rule to take back is ticked too');

  const body = () => find('[data-testid="local-folder-body"]').textContent;
  assert.doesNotMatch(body(), /成员看不到|没有交给成员/);
  for (const place of ['local-left-out-sensitive', 'local-ignored', 'local-ignored-folders', 'local-skipped-names']) {
    assert.ok(find(`[data-testid="${place}"]`).textContent.includes(OLD_CONTENT_HINT), place);
  }
  for (const line of OLD_CONTENT_LINES) assert.ok(find('[data-testid="local-old-content"]').textContent.includes(line), line);

  // The largest folders are ticked as well; only a project with a copy has old content.
  const large = { ...report({}), tier: 'refused', largestDirs: [deep('甲'), deep('乙')].map(path => ({ path, files: 1, bytes: 1 })) };
  for (const hasCopy of [true, false]) {
    useLocalFolders.setState({ projects: { [project.id]: { ...project, status: 'TOO_LARGE', hasCopy } }, flow: { ...flow, report: large } });
    await settle();
    const picks = find('[data-testid="local-folder-largest"]').querySelectorAll('label').map((l: PageElement) => l.textContent);
    assert.ok(picks[0].startsWith(deep('甲')) && picks[1].startsWith(deep('乙')), picks.join('\n'));
    assert.equal(document.querySelector('[data-testid="local-old-content"]') !== null, hasCopy);
  }
  useLocalFolders.setState({ projects: { [project.id]: project }, flow: { ...flow, report: report({}) } });
  await settle();
  assert.equal(document.querySelector('[data-testid="local-old-content"]') === null, true, 'nothing is left out');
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

test('the consent shows each of its lines, opens on its title, and Enter does not agree', async t => {
  const asked: string[] = [];
  const { inspect, create } = apiClient.localProjects;
  t.after(() => { Object.assign(apiClient.localProjects, { inspect, create }); });
  Object.assign(apiClient.localProjects, {
    inspect: async () => inspection({ gitAvailable: true, gitVersion: '2.47.0' }),
    create: async () => { asked.push('agreed'); throw new Error('nobody agreed'); },
  });
  app.render(null);
  await settle();
  app.render(React.createElement(LocalFolderDialog));
  await useLocalFolders.getState().pick('D:\\资料');
  await settle();
  const shown = find('[data-testid="local-folder-body"]').querySelectorAll('li').map((li: PageElement) => li.textContent);
  assert.deepEqual(shown, consentLines('D:\\资料', 'C:\\data', inspection({}).volume));
  assert.ok(shown.some((line: string) => line.startsWith('导入过的内容会留在这个项目的内部历史里。')), shown.join('\n'));
  assert.equal(document.activeElement.localName, 'h2');
  const user = new User();
  await user.down('Enter');
  await user.up('Enter');
  await settle();
  assert.deepEqual(asked, []);
  assert.equal(document.querySelector('[role="dialog"] form') === null, true, 'no form that Enter would send');
  assert.deepEqual(find('footer').querySelectorAll('button').map((b: PageElement) => b.textContent), ['取消', '开始导入']);
  useLocalFolders.getState().close();
  await settle();
});
