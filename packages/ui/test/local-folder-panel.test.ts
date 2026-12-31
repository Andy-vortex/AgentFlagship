// The panel for a local folder, drawn for real on the small page of fixtures/miniPage.ts; in a browser:
// scripts/verify-local-folder-browser.py.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { LocalFolderInspection, LocalProject, LocalProjectReport } from '@agent-office/shared';
import { GIT_MIN_VERSION, gitInstallGuide } from '../src/components/gitGuideText.ts';
import { CONSENT_BELOW, CONSENT_UNREAD, OLD_CONTENT_HINT, OLD_CONTENT_LINES, consentLines } from '../src/localFolder/model.ts';
import { PageElement, PageEvent, User, openMiniPage, settle } from './fixtures/miniPage.ts';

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
const { document, window } = openMiniPage();
let pressClock = 1000;
const rafs: (() => void)[] = [];
performance.now = () => pressClock;
Object.assign(globalThis, { requestAnimationFrame: (run: () => void) => rafs.push(run), cancelAnimationFrame() {} });
PageElement.prototype.getBoundingClientRect = function (this: PageElement) {
  const agreed = document.documentElement.querySelectorAll('button[data-agrees-to]');
  const idx = agreed.indexOf(this);
  const top = idx >= 0 ? idx * 30 : 0;
  return { x: 0, y: top, top, left: 0, right: 100, bottom: top + 24, width: 100, height: 24 };
};
Object.assign(document, {
  elementFromPoint: (x: number, y: number) => {
    const agreed = document.documentElement.querySelectorAll('button[data-agrees-to]');
    for (const el of agreed) {
      if (el.hasAttribute('disabled')) continue;
      const b = el.getBoundingClientRect();
      if (x >= b.left && x <= b.right && y >= b.top && y <= b.bottom) return el;
    }
    return document.body;
  },
  hasFocus: () => true,
  visibilityState: 'visible',
});
async function advanceGuard(ms = 600) {
  pressClock += 16; for (const run of rafs.splice(0)) run();
  pressClock += 16; for (const run of rafs.splice(0)) run();
  pressClock += ms; for (const run of rafs.splice(0)) run();
  await settle();
}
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
  kind: 'localFolder', reason: null, gitAvailable: false, gitState: over.gitAvailable ? 'ready' : over.gitVersion ? 'tooOld' : 'missing', gitVersion: null, gitReason: null, project: null, dataDir: 'C:\\data',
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

test('a Git that did not answer is told as that: why, that it may well be there, and a way to ask again; nothing about installing', async t => {
  const asked: string[] = [];
  const reason = 'Git 没有在 8 秒内回应，可能是电脑正忙';
  let answer = inspection({ gitState: 'noAnswer', gitReason: reason });
  const { inspect, create } = apiClient.localProjects;
  t.after(() => { Object.assign(apiClient.localProjects, { inspect, create }); });
  Object.assign(apiClient.localProjects, {
    inspect: async (path: string) => { asked.push(path); return answer; },
    create: async () => { asked.push('agreed'); throw new Error('nobody agreed'); },
  });
  app.render(null);
  await settle();
  app.render(React.createElement(LocalFolderDialog));
  await useLocalFolders.getState().pick('D:\\资料');
  await settle();
  const body = () => find('[data-testid="local-folder-body"]');
  assert.equal(body().getAttribute('data-step'), 'gitSilent');
  assert.equal(find('header').textContent, '这次没有等到 Git 的结果');
  assert.ok(body().textContent.includes(`${reason}。`), body().textContent);
  assert.match(body().textContent, /不等于这台电脑没有装 Git/);
  // A shape beside the words, not a colour alone; and the reason is in sight, not in a tooltip.
  assert.equal(find('[data-testid="git-silent"]').querySelectorAll('svg').length, 1);
  const dialog = find('[role="dialog"]').textContent;
  assert.doesNotMatch(dialog, /没有找到|太旧|下载|winget|brew|安装/);
  assert.equal(document.querySelector('[data-testid="git-install-guide"]') === null, true, 'the install guide is not shown');
  assert.deepEqual(find('[role="dialog"]').querySelectorAll('button').map((b: PageElement) => b.textContent), ['关闭', '再试一次']);
  assert.equal(document.activeElement.localName, 'h2');

  // Asked again with one press, it is silent once more; then it answers, and that press agrees to nothing.
  const user = new User();
  const press = async () => {
    find('[data-testid="git-ask-again"]').focus();
    await user.down('Enter');
    await user.keep('Enter', true);
    await user.up('Enter');
    await settle();
  };
  await press();
  assert.deepEqual([asked.length, body().getAttribute('data-step')], [2, 'gitSilent']);
  answer = inspection({ gitAvailable: true, gitVersion: '2.47.0' });
  await press();
  assert.equal(body().getAttribute('data-step'), 'consent');
  assert.notEqual(document.activeElement.getAttribute('data-testid'), 'local-folder-agree');
  assert.deepEqual(asked, ['D:\\资料', 'D:\\资料', 'D:\\资料']);
  useLocalFolders.getState().close();
  await settle();
});

test('while Git is asked again the button says so and takes no second press, nor does the store; the button never takes the focus by itself', async t => {
  const waiting: (() => void)[] = [];
  const silent = inspection({ gitState: 'noAnswer', gitReason: 'Git 没有在 8 秒内回应，可能是电脑正忙' });
  const { inspect } = apiClient.localProjects;
  t.after(() => { Object.assign(apiClient.localProjects, { inspect }); });
  Object.assign(apiClient.localProjects, { inspect: () => new Promise(done => { waiting.push(() => done(silent)); }) });
  // From a step without a button that is ready at once: were it to take the focus, it would have it here.
  useLocalFolders.setState({ flow: { ...flow, projectId: null } });
  app.render(null);
  await settle();
  app.render(React.createElement(LocalFolderDialog));
  await settle();
  useLocalFolders.setState({ flow: { ...flow, projectId: null, inspection: silent } });
  await settle();
  const again = () => find('[data-testid="git-ask-again"]');
  assert.deepEqual([again().textContent, again().hasAttribute('disabled')], ['再试一次', false]);
  assert.equal(document.activeElement.localName, 'h2');

  void useLocalFolders.getState().recheck();
  void useLocalFolders.getState().recheck();
  await settle();
  assert.equal(waiting.length, 1, 'one question at a time, whoever asks');
  assert.deepEqual([again().textContent, again().hasAttribute('disabled')], ['正在检测…', true]);
  waiting[0]();
  await settle();
  assert.deepEqual([again().textContent, again().hasAttribute('disabled')], ['再试一次', false]);
  useLocalFolders.getState().close();
  await settle();
});

test('an import Git did not answer for says so, and to try again later', async () => {
  const message = 'git 没有及时回应，程序里保存的那一份这次没有更新成功，你的文件夹没有动过。请稍后再试一次';
  const problem = { code: 'GIT_NOT_RESPONDING' as const, message };
  app.render(React.createElement(LocalFolderDialog));
  for (const hasCopy of [false, true]) {
    useLocalFolders.setState({ projects: { [project.id]: { ...project, hasCopy, status: hasCopy ? 'READY' : 'FAILED', problem } }, flow: { ...flow, report: report({}) } });
    await settle();
    const body = find('[data-testid="local-folder-body"]').textContent;
    assert.ok(body.includes(`${message}。${hasCopy ? '成员看到的还是之前的内容。' : ''}`), body);
    assert.doesNotMatch(body, /没有另存成功|重启本软件/);
  }
  useLocalFolders.setState({ flow: null });
  await settle();
});

const NAME = '0123456789ab.deleting';
const PLACE = 'C:\\data\\local\\' + NAME;
const STOPPED = [
  ['LOCAL_PROJECT_REMOVAL_STOPPED', 'READY', `上次移除这个项目停在了半路：程序里保存的那一份现在叫 ${NAME}，在 ${PLACE}，里面的文件都还在`],
  ['LOCAL_PROJECT_DELETE_FAILED', 'FAILED', `上次移除这个项目时删到一半停下了：程序里保存的那一份只剩一部分，现在叫 ${NAME}，在 ${PLACE}`],
  ['LOCAL_PROJECT_DELETE_FAILED', 'READY', `上次移除这个项目时删到一半停下了：程序里保存的那一份只剩一部分，现在叫 ${NAME}，在 ${PLACE}`],
] as const;
const stoppedOne = ([code, status, message]: (typeof STOPPED)[number]): LocalProject => ({ ...project, status, problem: { code, message } });
const HERE = { state: 'there', message: null };

test('a removal that stopped on its way is told with its name and place, and both ways it names are in the window', async () => {
  for (const one of STOPPED) {
    useLocalFolders.setState({ projects: { [project.id]: stoppedOne(one) }, flow: { ...flow, folder: HERE, report: report({}) } });
    app.render(React.createElement(LocalFolderDialog));
    await settle();
    const told = find('[data-testid="local-folder-problem"]');
    assert.ok(told.textContent.includes(one[2]), told.textContent);
    assert.equal(!!told.querySelector('svg'), true, 'a sign, not only a colour');
    assert.doesNotMatch(find('[data-testid="local-folder-body"]').textContent, /成员看到的还是之前的内容/);
    assert.match(told.textContent, /「移除这个项目」/);
    assert.equal(find('[data-testid="local-folder-remove"]').textContent, '移除这个项目');
    assert.equal(find('[data-testid="local-folder-refresh"]').textContent, '重新读取文件夹');
  }
});

test('what was moved out of the copy is told in the report, with the folder it is in', async () => {
  const setAside = [{ path: 'C:\\data\\local\\0123456789ab\\set-aside\\20261228-070000-abcd', files: 7, names: ['草稿.txt', '新的/说明.txt'] }];
  useLocalFolders.setState({ projects: { [project.id]: project }, flow: { ...flow, folder: HERE, report: report({}), setAside } });
  app.render(React.createElement(LocalFolderDialog));
  await settle();
  const told = find('[data-testid="local-set-aside"]');
  assert.match(told.textContent, /有 7 个文件.*草稿\.txt、新的\/说明\.txt 等/);
  assert.ok(told.textContent.includes(setAside[0].path));
  assert.equal(!!told.querySelector('svg'), true);
  useLocalFolders.setState({ flow: { ...flow, folder: HERE, report: report({}), setAside: [] } });
  await settle();
  assert.equal(document.querySelector('[data-testid="local-set-aside"]') === null, true);
});

test('while a project is being removed there is no yes to press', async () => {
  const check = { digest: 'd1', path: PLACE, files: 2, bytes: 3, found: [{ kind: 'files', text: '有 1 个文件' }], about: [], changed: false, folder: { state: 'there' } };
  const shown = { ...flow, folder: HERE, report: report({}), check };
  useLocalFolders.setState({ projects: { [project.id]: project }, flow: shown });
  app.render(React.createElement(LocalFolderDialog));
  await settle();
  assert.equal(!!find('[data-testid="local-folder-remove-yes"]'), true);
  useLocalFolders.setState({ flow: { ...shown, busy: true } });
  await settle();
  assert.equal(document.querySelector('[data-testid="local-folder-remove-yes"]') === null, true, 'the yes is still there');
});

test('the card of a project whose removal stopped says so, with a sign and words', async () => {
  const { ProjectWorkbench } = await vite.ssrLoadModule('/src/components/ProjectWorkbench.tsx');
  const { useWorkbench } = await vite.ssrLoadModule('/src/store/workbench.ts');
  const usage = { calls: 0, input: 0, output: 0, amounts: {}, estimated: 0, missing: 0, unpriced: 0, runsWithoutUsage: 0 };
  const card = { path: project.path, lastSessionId: 's1', sessions: 1, activeRuns: 0, returned: 0, tasks: 0, usage, approvals: [], merges: [] };
  const flowBefore = useLocalFolders.getState().flow;
  useWorkbench.setState({ board: { projects: [card], tabs: [] }, error: null });
  for (const one of [...STOPPED.map(stoppedOne), project]) {
    useLocalFolders.setState({ projects: { [project.id]: one }, flow: null });
    app.render(React.createElement(ProjectWorkbench));
    await settle();
    const told = document.querySelector('[data-testid="project-removal-stopped"]');
    assert.equal(!!told, one !== project);
    if (!told) continue;
    assert.match(told.textContent, /上次移除.*现在不能派工。点「查看导入情况」/);
    assert.equal(!!told.querySelector('svg'), true);
    assert.equal(find('[data-testid="open-local-report"]').textContent, '查看导入情况');
  }
  useLocalFolders.setState({ flow: flowBefore });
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

/** The consent in a box `view` high: each of its lines takes 50, and the page has no other sizes. Returns how to scroll, resize and rewrap. */
async function longConsent(t: { after(run: () => void): void }, view: number) {
  const sizes = { view, line: 50, top: 0 };
  const agreed: string[] = [];
  const observers = new Set<{ run: () => void; at: Set<unknown> }>();
  const real = { rect: PageElement.prototype.getBoundingClientRect, inspect: apiClient.localProjects.inspect, create: apiClient.localProjects.create };
  const box = (bottom: number) => ({ x: 0, y: 0, top: 0, left: 0, right: 0, bottom, width: 0, height: 0 });
  const inBody = (el: PageElement) => el.closest('[data-testid="local-folder-body"]');
  PageElement.prototype.getBoundingClientRect = function (this: PageElement) {
    const body = inBody(this);
    if (!body) return real.rect.call(this);
    if (body === this) return box(sizes.view);
    const lines = body.querySelectorAll('li');
    return box((this.localName === 'li' ? lines.indexOf(this) + 1 : lines.length) * sizes.line - sizes.top);
  };
  Object.assign(globalThis, { ResizeObserver: class {
    at = new Set<unknown>();
    run: () => void;
    constructor(run: () => void) { this.run = run; observers.add(this); }
    observe(el: unknown) { this.at.add(el); }
    disconnect() { observers.delete(this); }
  } });
  t.after(() => {
    PageElement.prototype.getBoundingClientRect = real.rect;
    Object.assign(apiClient.localProjects, { inspect: real.inspect, create: real.create });
    delete (globalThis as { ResizeObserver?: unknown }).ResizeObserver;
    useLocalFolders.setState({ flow: null });
  });
  Object.assign(apiClient.localProjects, {
    inspect: async () => inspection({ gitAvailable: true, gitVersion: '2.47.0' }),
    create: async () => { agreed.push('agreed'); throw new Error('not in this test'); },
  });
  app.render(null);
  await settle();
  app.render(React.createElement(LocalFolderDialog));
  await useLocalFolders.getState().pick('D:\\资料');
  await settle();
  const body = () => find('[data-testid="local-folder-body"]');
  const lines = () => body().querySelectorAll('li').length;
  const changed = async (el: PageElement) => {
    for (const o of [...observers]) if (o.at.has(el)) o.run();
    await settle();
  };
  return {
    agreed, body,
    agree: () => find('[data-testid="local-folder-agree"]'),
    off: () => find('[data-testid="local-folder-agree"]').hasAttribute('disabled'),
    said: () => find('[data-testid="local-folder-below"]').textContent,
    focus: () => document.activeElement.getAttribute('data-testid') ?? document.activeElement.localName,
    end: () => lines() * sizes.line - sizes.view,
    scroll: async (top: number) => { sizes.top = top; body().dispatchEvent(new PageEvent('scroll', { bubbles: false })); await settle(); },
    resize: async (to: number) => { sizes.view = to; await changed(body()); },
    rewrap: async (line: number) => { sizes.line = line; await changed(body().childNodes[0] as PageElement); },
  };
}

test('a consent that fits says nothing more and can be agreed to at once', async t => {
  const c = await longConsent(t, 5000);
  assert.deepEqual([c.off(), c.said(), c.focus()], [false, '', 'h2']);
  assert.equal(find('[data-testid="local-folder-below"]').querySelector('svg') === null, true);
  assert.equal(c.agree().getAttribute('aria-describedby'), null);
});

test('a consent that goes on below says so in words and a sign, and why 「开始导入」 is off, where everyone can read it', async t => {
  const c = await longConsent(t, 200);
  assert.deepEqual([c.off(), c.said(), c.focus()], [true, CONSENT_BELOW + CONSENT_UNREAD, 'h2']);
  const why = find('[data-testid="local-folder-below"]');
  assert.equal(why.querySelector('svg') !== null, true, 'a sign beside the words');
  assert.equal(why.closest('footer') !== null, true, 'beside the button');
  assert.doesNotMatch(why.getAttribute('class')!, /sr-only|hidden|opacity-0/);
  assert.equal(why.getAttribute('role'), 'status');
  for (const el of [c.agree(), c.body()]) assert.equal(el.getAttribute('aria-describedby'), why.getAttribute('id'));
  assert.equal(find('[data-testid="local-folder-close"]').hasAttribute('disabled'), false, 'no is always possible');
  // All but the last line, and half of that.
  await c.scroll(c.end() - 25);
  assert.deepEqual([c.off(), c.said()], [true, CONSENT_BELOW + CONSENT_UNREAD]);
  const user = new User();
  await user.mouse(c.agree());
  assert.deepEqual(c.agreed, []);
});

test('its last line in sight once, 「开始导入」 is on and stays on; the focus does not go there', async t => {
  const c = await longConsent(t, 200);
  await c.scroll(c.end());
  assert.deepEqual([c.off(), c.said(), c.focus()], [false, '', 'h2']);
  assert.equal(c.agree().getAttribute('aria-describedby'), null);
  await c.scroll(0);
  assert.deepEqual([c.off(), c.said(), c.focus()], [false, CONSENT_BELOW, 'h2'], 'there is more below again, and nothing left to wait for');
  // Another text is another question.
  const { flow: now } = useLocalFolders.getState();
  useLocalFolders.setState({ flow: { ...now, inspection: { ...now.inspection, dataDir: 'E:\\别处' } } });
  await settle();
  assert.deepEqual([c.off(), c.said()], [true, CONSENT_BELOW + CONSENT_UNREAD]);
});

test('a larger window, or lines that wrap another way, are measured anew', async t => {
  const c = await longConsent(t, 200);
  await c.resize(5000);
  assert.deepEqual([c.off(), c.said()], [false, '']);
  await c.resize(200);
  assert.deepEqual([c.off(), c.said()], [false, CONSENT_BELOW], 'all of it was in sight');
  useLocalFolders.setState({ flow: null });
  await settle();
  const d = await longConsent(t, 5000);
  assert.equal(d.off(), false);
  useLocalFolders.setState({ flow: null });
  await settle();
  const e = await longConsent(t, 420);
  assert.equal(e.off(), true);
  await e.rewrap(20);
  assert.deepEqual([e.off(), e.said()], [false, '']);
});

test('by the keyboard alone: the text takes the focus, its keys are left to the browser, and only a new press on the button agrees', async t => {
  const c = await longConsent(t, 200);
  const user = new User();
  assert.deepEqual([c.body().getAttribute('tabindex'), c.body().getAttribute('role'), c.body().getAttribute('aria-label')], ['0', 'group', '要同意的内容']);
  c.body().focus();
  for (const key of ['ArrowDown', 'PageDown', ' ', 'End']) {
    assert.equal(c.body().dispatchEvent(new PageEvent('keydown', { key })), true, `${key} scrolls`);
    c.body().dispatchEvent(new PageEvent('keyup', { key }));
  }
  // The key that scrolls to the end is still down there.
  await user.down('Enter');
  await c.scroll(c.end());
  assert.deepEqual([c.off(), c.focus()], [false, 'local-folder-body'], 'the focus stays in the text');
  await user.keep('Enter', true);
  await user.up('Enter');
  assert.deepEqual(c.agreed, []);
  await user.down('Enter');
  c.agree().focus();
  await user.keep('Enter', true);
  await user.keep('Enter', false);
  await user.up('Enter');
  assert.deepEqual(c.agreed, [], 'held down, it agrees to nothing');
  c.body().focus();
  c.body().dispatchEvent(new PageEvent('focusout', { timeStamp: pressClock }));
  window.dispatchEvent(new PageEvent('keydown', { key: 'Tab', timeStamp: pressClock }));
  c.agree().focus();
  c.agree().dispatchEvent(new PageEvent('focusin', { timeStamp: pressClock }));
  window.dispatchEvent(new PageEvent('keyup', { key: 'Tab', timeStamp: pressClock }));
  await advanceGuard(600);
  await user.tap('Enter');
  assert.deepEqual(c.agreed, ['agreed'], document.querySelector('[data-testid="local-folder-not-meant"]')?.textContent ?? 'no-not-meant');
});
