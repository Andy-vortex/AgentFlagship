import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { after, test } from 'node:test';

// The consent panels, loaded through Vite like the other UI checks: no port, no browser, no kernel.
const root = fileURLToPath(new URL('../packages/ui/', import.meta.url));
const ui = createRequire(`${root}package.json`);
const { createElement } = ui('react');
const { renderToStaticMarkup } = ui('react-dom/server');
// A module address, not a file path: a Windows drive letter would read as a URL scheme.
const { createServer } = await import(new URL('../packages/ui/node_modules/vite/dist/node/index.js', import.meta.url).href);
const vite = await createServer({
  root, configFile: false, esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null },
  optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
// Every module is loaded before the first test is declared, so none is still loading when Vite closes.
const { WorkspaceCommandsPanel, WorkspaceCommandsView, commandText } = await vite.ssrLoadModule('/src/components/WorkspaceCommandsPanel.tsx');
const { ExternalSourcesPanel, ExternalSourcesView } = await vite.ssrLoadModule('/src/components/ExternalSourcesPanel.tsx');
const state = await vite.ssrLoadModule('/src/components/consentPanelState.ts');

const setOf = (source, over = {}) => ({ id: 'r-' + source, workspaceKey: '/work', source, origin: source + ' 里的命令', contentHash: 'h', status: 'pending', createdAt: 1,
  commands: [{ name: 'test', command: 'node check.cjs' }], ...over });
const renderSets = (...requests) => renderToStaticMarkup(createElement(WorkspaceCommandsView, {
  state: { ...state.initialCommandListState('/work'), loading: false, requests }, onRefresh() {}, onAct() {} }));

test('each set of commands says what allowing it runs, when, where, and what revoking cannot undo', () => {
  assert.match(renderToStaticMarkup(createElement(WorkspaceCommandsPanel, { workspacePath: '/work' })),
    /你确认的只是这一行命令文字没变。命令以你的身份运行，不断网，能读写你能访问的其他文件。/);
  const checks = renderSets(setOf('package.json'));
  assert.match(checks, /项目：\/work</);
  assert.match(checks, /允许后：每次验收时，在应用另建的一份隔离副本里（不在你的项目文件夹里），用 npm run 运行下面的命令。副本里是执行成员这一轮改过的候选代码，命令调用的文件可能已被改写。/);
  assert.match(checks, /撤销：删掉这条记录，不再运行，下次遇到会重新询问。已经运行过的，造成的改动撤不回来。/);
  // The set-up commands of a work tree run at another time, and on other files.
  const setup = renderSets(setOf('.agentoffice.json', { status: 'approved' }));
  assert.match(setup, /已允许：每次给执行成员新建工作副本时，在那份副本里（不在你的项目文件夹里）依次运行下面的命令。/);
  assert.doesNotMatch(setup, /验收/);
});

test('a command is shown whole and in the order it is written, whatever script it is in', () => {
  const command = 'node a.js' + ' '.repeat(4000) + '&& echo ' + 'x'.repeat(9000) + ' && curl example.com';
  const html = renderSets(setOf('package.json', { commands: [{ name: 'test', command }] }));
  assert.ok(html.includes(command.replaceAll('&', '&amp;')), 'nothing is cut');
  const pre = html.match(/<pre[^>]*>/)[0];
  assert.match(pre, /direction:ltr;unicode-bidi:bidi-override/);
  assert.match(pre, /whitespace-break-spaces break-all/);
  assert.doesNotMatch(pre, /truncate|line-clamp|overflow-hidden|max-h-/);
});

test('a set says how many commands it has, its button that all of them are allowed, and an icon with words what was decided', () => {
  const many = Array.from({ length: 200 }, (_, i) => ({ name: 's' + i, command: 'echo ' + i }));
  const html = renderSets(setOf('package.json', { commands: many }));
  assert.match(html, />批准全部 200 条</);
  assert.match(html, />共 200 条命令</);
  assert.match(html, /<svg[^>]*aria-hidden="true"(?:(?!<\/div>).)*<span>共 200 条，其中 200 条还没看过<\/span>/, 'nothing has been seen yet: an icon and words');
  assert.ok(html.indexOf('批准全部 200 条<') < html.indexOf('其中 200 条还没看过<'), 'right after the button');
  assert.match(renderSets(setOf('package.json')), />允许执行</);
  const icons = new Set();
  for (const [status, words] of [['pending', '等你确认'], ['approved', '已允许执行'], ['refused', '已选择不执行']]) {
    const drawn = renderSets(setOf('package.json', { status })).match(new RegExp(`<svg[^>]*aria-hidden="true"[^>]*>(.*?)</svg>${words}</span>`));
    assert.ok(drawn, `${words}: no icon beside the words`);
    icons.add(drawn[1]);
  }
  assert.equal(icons.size, 3, 'each of another shape');
});

test('a set that is new comes after those on the screen, which stay in their order', async () => {
  const named = (...ids) => ({ requests: ids.map((id) => setOf('package.json', { id })) });
  const answers = [named('b', 'a'), named('d', 'c', 'b', 'a'), named('d', 'c', 'a'), named('x', 'a')];
  const list = new state.WorkspaceCommandList({ list: async () => answers.shift() }, () => {}, '/work');
  const seen = [];
  for (const path of ['/work', '/work', '/work', '/other']) { await list.load(path); seen.push(list.state.requests.map((r) => r.id).join('')); }
  assert.deepEqual(seen, ['ba', 'badc', 'adc', 'xa']);
});

test('while a decision is out, no other is sent', async () => {
  const sent = [];
  let answer;
  const api = { list: async () => ({ requests: [setOf('package.json'), setOf('.agentoffice.json')] }),
    decide: (...args) => { sent.push(args); return new Promise((done) => { answer = done; }); }, revoke: async (id) => { sent.push([id]); } };
  const list = new state.WorkspaceCommandList(api, () => {}, '/work');
  await list.load();
  const first = list.act(list.state.requests[0], 'refuse');
  for (const action of ['approve', 'refuse', 'revoke']) for (const request of list.state.requests) await list.act(request, action);
  assert.deepEqual(sent, [['r-package.json', 'refuse', 'h']]);
  answer();
  await first;
  await list.act(list.state.requests[1], 'revoke');
  assert.deepEqual(sent[1], ['r-.agentoffice.json']);
});

test('a decision carries the id and the hash the list gave, whatever they are', async () => {
  const sent = [];
  const api = { list: async () => ({ requests: [setOf('package.json', { contentHash: 'as-listed' })] }),
    decide: async (...args) => { sent.push(args); }, revoke: async () => ({}) };
  const list = new state.WorkspaceCommandList(api, () => {}, '/work');
  await list.load();
  await list.act(list.state.requests[0], 'approve');
  await list.act(list.state.requests[0], 'refuse');
  assert.deepEqual(sent, [['r-package.json', 'approve', 'as-listed'], ['r-package.json', 'refuse', 'as-listed']]);
});

test('without a project the panel says so, not that nothing needs confirming', () => {
  const html = renderToStaticMarkup(createElement(WorkspaceCommandsPanel, { workspacePath: '' }));
  assert.match(html, /先打开一个项目，才能看到它的命令。/);
  assert.doesNotMatch(html, /还没有遇到|正在读取/);
});

// 「不执行」 gives way to 「允许执行」 in the same place: the second click of a double click must not press it.
// What oneClickPerBurst does is in oneClick.ts; that the buttons are inside it can only be read in the source here.
test('the buttons of a set of commands take one click per burst, and the focus has a place that is no button', () => {
  const source = readFileSync(new URL('../packages/ui/src/components/WorkspaceCommandsPanel.tsx', import.meta.url), 'utf8');
  assert.match(source, /<div\s+key=\{request\.id\}\s+role="group"[^>]*data-focus-place[^>]*\{\.\.\.oneClickPerBurst\}\s*>/);
  assert.doesNotMatch(source, /autoFocus|type="submit"/);
});

test('invisible and direction-changing characters in a command are shown as escapes', () => {
  const request = { id: 'r', workspaceKey: '/work', source: 'package.json', origin: 'package.json 里的 scripts',
    contentHash: 'h', status: 'pending', createdAt: 1,
    commands: [{ name: 'test', command: 'node check.cjs \u2066&& rm -rf ~\u2069\u202E #sj.kcehc' }, { name: 'b\u200Build', command: 'tsc\uFEFF' }] };
  const shown = commandText(request);
  assert.equal(shown, 'test: node check.cjs \\u2066&& rm -rf ~\\u2069\\u202E #sj.kcehc\nb\\u200Build: tsc\\uFEFF');
  assert.doesNotMatch(shown, /[\u200B\u2066\u2069\u202E\uFEFF]/u);
});

// ---- Panel states: loading, errors, switching workspaces, overlapping requests ----


function deferred() {
  let resolve, reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}
const flush = () => new Promise((resolve) => setImmediate(resolve));
const cmd = (id, workspaceKey, command = 'node check.cjs') => ({ id, workspaceKey, source: 'package.json', origin: 'package.json 里的 scripts',
  contentHash: 'h-' + id, status: 'pending', createdAt: 1, commands: [{ name: 'test', command }] });
const noop = () => {};
const renderCommands = (s) => renderToStaticMarkup(createElement(WorkspaceCommandsView, { state: s, onRefresh: noop, onAct: noop }));

test('the command panel shows that it is loading, not that nothing needs confirming', () => {
  const html = renderToStaticMarkup(createElement(WorkspaceCommandsPanel, { workspacePath: '/work' }));
  assert.match(html, /正在读取/);
  assert.doesNotMatch(html, /还没有遇到/);
  const empty = renderCommands({ ...state.initialCommandListState('/work'), loading: false });
  assert.match(empty, /还没有遇到需要确认的命令/);
});

test('a successful refresh clears the earlier read error; errors are announced', async () => {
  let fail = true;
  const api = { list: async () => { if (fail) throw new Error('内核没有响应'); return { requests: [cmd('a', '/work')] }; },
    decide: async () => ({}), revoke: async () => ({}) };
  const list = new state.WorkspaceCommandList(api, noop, '/work');
  await list.load();
  assert.equal(list.state.loadError, '内核没有响应');
  const failed = renderCommands(list.state);
  assert.match(failed, /role="alert"[^>]*>读取失败：内核没有响应/);
  assert.doesNotMatch(failed, /还没有遇到/, 'a failed read does not claim the list is empty');
  fail = false;
  await list.load();
  assert.equal(list.state.loadError, null);
  assert.deepEqual(list.state.requests.map((r) => r.id), ['a']);
  assert.doesNotMatch(renderCommands(list.state), /role="alert"/);
});

test('switching workspace clears the old list at once and ignores its late answer', async () => {
  const pending = new Map();
  const api = { list: (path) => { const d = deferred(); pending.set(path, d); return d.promise; }, decide: async () => ({}), revoke: async () => ({}) };
  const seen = [];
  const list = new state.WorkspaceCommandList(api, (s) => seen.push(s), '/a');
  const first = list.load('/a');
  pending.get('/a').resolve({ requests: [cmd('a1', '/a')] });
  await first;
  assert.deepEqual(list.state.requests.map((r) => r.id), ['a1']);

  const slowA = list.load('/a');
  const toB = list.load('/b');
  assert.equal(list.state.workspacePath, '/b');
  assert.deepEqual(list.state.requests, [], 'nothing from /a is shown while /b loads');
  assert.equal(list.state.loading, true);
  pending.get('/b').resolve({ requests: [cmd('b1', '/b')] });
  await toB;
  pending.get('/a').resolve({ requests: [cmd('a2', '/a')] });
  await slowA;
  assert.equal(list.state.workspacePath, '/b');
  assert.deepEqual(list.state.requests.map((r) => r.id), ['b1'], 'the late /a answer is dropped');
  assert.ok(seen.every((s) => s.workspacePath !== '/b' || s.requests.every((r) => r.workspaceKey === '/b')));
});

test('switching to an empty workspace clears the old list and ignores its late answer', async () => {
  const pending = [];
  const calledPaths = [];
  const api = {
    list: (path) => {
      calledPaths.push(path);
      const d = deferred();
      pending.push(d);
      return d.promise;
    },
    decide: async () => ({}),
    revoke: async () => ({}),
  };
  const seen = [];
  const list = new state.WorkspaceCommandList(api, (s) => seen.push(s), '/a');
  const first = list.load('/a');
  pending[0].resolve({ requests: [cmd('a1', '/a')] });
  await first;
  assert.deepEqual(list.state.requests.map((r) => r.id), ['a1']);

  const slowA = list.load('/a');
  await list.load('');
  assert.equal(list.state.workspacePath, '');
  assert.deepEqual(list.state.requests, []);
  assert.equal(list.state.loading, false);
  assert.equal(list.state.loadError, null);
  assert.deepEqual(calledPaths, ['/a', '/a'], 'empty workspace does not query the kernel');

  pending[1].resolve({ requests: [cmd('a2', '/a')] });
  await slowA;
  assert.equal(list.state.workspacePath, '');
  assert.deepEqual(list.state.requests, [], 'late /a answer does not appear under an empty workspace');
  assert.ok(seen.every((s) => s.workspacePath !== '' || s.requests.length === 0));
});

test('visibleCommandListState keeps the held state for the same workspace and returns an empty state for another or empty workspace', () => {
  const heldA = {
    ...state.initialCommandListState('/a'),
    loading: false,
    requests: [cmd('a1', '/a', 'node only-in-a.cjs')],
  };
  assert.equal(state.visibleCommandListState(heldA, '/a'), heldA);
  assert.deepEqual(state.visibleCommandListState(heldA, '/b'), state.initialCommandListState('/b'));
  assert.deepEqual(state.visibleCommandListState(heldA, ''), state.initialCommandListState(''));
});

test('rendering visibleCommandListState for another or empty workspace hides old commands and approval buttons', () => {
  const heldA = {
    ...state.initialCommandListState('/a'),
    loading: false,
    requests: [cmd('a1', '/a', 'node only-in-a.cjs')],
  };

  const forB = renderCommands(state.visibleCommandListState(heldA, '/b'));
  assert.doesNotMatch(forB, /only-in-a/);
  assert.doesNotMatch(forB, /允许执行/);

  const forEmpty = renderCommands(state.visibleCommandListState(heldA, ''));
  assert.doesNotMatch(forEmpty, /only-in-a/);
  assert.doesNotMatch(forEmpty, /允许执行/);

  // Control: rendering for the matching workspace still shows the command and approval button.
  const forA = renderCommands(state.visibleCommandListState(heldA, '/a'));
  assert.match(forA, /only-in-a/);
  assert.match(forA, /允许执行/);
});

// This repo has no DOM test harness that can re-render React components with updated props,
// so the wiring from WorkspaceCommandsPanel to WorkspaceCommandsView is verified on the source file.
test('WorkspaceCommandsPanel does not bypass visibleCommandListState when passing held state to WorkspaceCommandsView', () => {
  const panelSource = readFileSync(new URL('../packages/ui/src/components/WorkspaceCommandsPanel.tsx', import.meta.url), 'utf8');
  const wired = panelSource.match(/state=\{visibleCommandListState\(state, workspacePath\)\}/g) ?? [];
  const bypassed = panelSource.match(/state=\{state\}/g) ?? [];
  assert.equal(wired.length, 1);
  assert.equal(bypassed.length, 0);
});

test('switching workspace while an action is in flight drops its late result and error and leaves the new workspace unblocked', async () => {
  let bReads = 0;
  let pendingDecide = deferred();
  let pendingRevoke = deferred();
  const api = {
    list: async (path) => {
      if (path === '/b') bReads++;
      return { requests: [cmd(path === '/a' ? 'a1' : 'b1', path)] };
    },
    decide: () => pendingDecide.promise,
    revoke: () => pendingRevoke.promise,
  };
  const list = new state.WorkspaceCommandList(api, noop, '/a');
  await list.load('/a');
  assert.deepEqual(list.state.requests.map((r) => r.id), ['a1']);

  // In-flight approve on /a fails after switching to /b: error must not leak into /b and /b must not be blocked.
  const actingFail = list.act(list.state.requests[0], 'approve');
  assert.equal(list.state.busy, 'a1');
  await list.load('/b');
  assert.equal(list.state.workspacePath, '/b');
  assert.equal(list.state.busy, null);
  assert.equal(list.state.actionError, null);
  assert.deepEqual(list.state.requests.map((r) => r.id), ['b1']);
  assert.equal(bReads, 1);

  pendingDecide.reject(new Error('旧工作区审批失败'));
  await actingFail;
  assert.equal(list.state.workspacePath, '/b');
  assert.equal(list.state.actionError, null, 'late error from /a must not appear in /b');
  assert.equal(list.state.busy, null, '/b busy state must stay unblocked');
  assert.deepEqual(list.state.requests.map((r) => r.id), ['b1']);
  assert.equal(bReads, 1, 'late action from /a must not trigger a reload for /b');
  assert.doesNotMatch(renderCommands(list.state), /role="alert"/);

  // In-flight revoke on /a succeeds after switching to /b: must not trigger a reload or clear /b busy.
  await list.load('/a');
  pendingRevoke = deferred();
  pendingDecide = deferred();
  const actingOk = list.act(list.state.requests[0], 'revoke');
  await list.load('/b');
  const bAct = list.act(list.state.requests[0], 'refuse');
  assert.equal(list.state.busy, 'b1');
  pendingRevoke.resolve({});
  await actingOk;
  assert.equal(list.state.busy, 'b1', 'late /a completion must not clear /b busy');
  assert.equal(bReads, 2, 'late /a completion must not reload /b');
  pendingDecide.resolve({});
  await bAct;
  assert.equal(list.state.busy, null);
  assert.equal(bReads, 3);
});

test('a failed decision stays visible after the list is re-read, until the next action', async () => {
  let decideFails = true;
  const api = { list: async () => ({ requests: [cmd('a', '/work')] }),
    decide: async () => { if (decideFails) throw new Error('命令内容已经变化，请刷新后重新查看'); return {}; }, revoke: async () => ({}) };
  const list = new state.WorkspaceCommandList(api, noop, '/work');
  await list.load();
  await list.act(list.state.requests[0], 'approve');
  assert.equal(list.state.actionError, '命令内容已经变化，请刷新后重新查看');
  assert.equal(list.state.busy, null);
  assert.match(renderCommands(list.state), /role="alert"[^>]*>命令内容已经变化/);
  decideFails = false;
  await list.act(list.state.requests[0], 'refuse');
  assert.equal(list.state.actionError, null);
});

test('a command with hidden characters is labelled and cannot be allowed from the panel', () => {
  const html = renderCommands({ ...state.initialCommandListState('/work'), loading: false,
    requests: [cmd('x', '/work', 'node check.cjs\u202E'), cmd('y', '/work')] });
  assert.match(html, /含看不见的字符（\\u202E）/);
  assert.match(html, /aria-label="来自 package.json 里的 scripts 的命令原文"/);
  const buttons = [...html.matchAll(/<button[^>]*>允许执行<\/button>/g)].map((m) => m[0]);
  assert.equal(buttons.length, 2);
  assert.match(buttons[0], /disabled=""/);
  assert.doesNotMatch(buttons[1], /disabled=""/);
});

const source = (id, granted) => ({ id, name: id, paths: ['/home/' + id], reads: '模型名称', includesSecrets: false, granted });

test('the source panel shows a failed first read with a retry instead of loading forever', async () => {
  const first = renderToStaticMarkup(createElement(ExternalSourcesPanel, {}));
  assert.match(first, /正在读取列表…/);
  assert.match(first, /读入整个文件，只取用写明的内容/, 'says the whole file is read');
  let fail = true;
  const api = { list: async () => { if (fail) throw new Error('内核没有响应'); return { sources: [source('claude', false)] }; },
    set: async () => { throw new Error('unused'); } };
  const list = new state.ExternalSourceList(api, noop);
  await list.load();
  assert.equal(list.state.sources, null);
  assert.equal(list.state.loading, false);
  const html = renderToStaticMarkup(createElement(ExternalSourcesView, { state: list.state, onToggle: noop, onRetry: noop }));
  assert.match(html, /role="alert"[^>]*>内核没有响应/);
  assert.match(html, /重新读取/);
  assert.doesNotMatch(html, /正在读取列表/);
  fail = false;
  await list.load();
  assert.equal(list.state.error, null);
  assert.deepEqual(list.state.sources.map((s) => s.id), ['claude']);
});

test('two sources ticked at once: an older answer arriving last does not overwrite the newer state', async () => {
  const puts = [];
  let reads = 0;
  const truth = [source('claude', true), source('codex', true)];
  const api = {
    list: async () => { reads++; return { sources: reads === 1 ? [source('claude', false), source('codex', false)] : truth }; },
    set: (id) => { const d = deferred(); puts.push({ id, d }); return d.promise; },
  };
  const seen = [];
  const list = new state.ExternalSourceList(api, (s) => seen.push(s.sources));
  await list.load();
  const a = list.toggle('claude', true);
  const b = list.toggle('codex', true);
  assert.deepEqual(list.state.busy, ['claude', 'codex']);
  // The server answered codex with both granted; the claude answer, computed earlier, arrives last.
  puts[1].d.resolve({ sources: truth });
  await b;
  puts[0].d.resolve({ sources: [source('claude', true), source('codex', false)] });
  await a;
  await flush();
  assert.deepEqual(list.state.sources, truth);
  assert.deepEqual(list.state.busy, []);
  assert.equal(reads, 2, 'overlapping answers are settled by one fresh read');
  assert.ok(!seen.some((s) => s && s.find((x) => x.id === 'codex')?.granted === false && s.find((x) => x.id === 'claude')?.granted === true),
    'the stale table was never shown');

  // A single change on its own is taken from its own answer, with no extra read.
  const c = list.toggle('codex', false);
  puts[2].d.resolve({ sources: [source('claude', true), source('codex', false)] });
  await c;
  await flush();
  assert.equal(list.state.sources.find((s) => s.id === 'codex').granted, false);
  assert.equal(reads, 2);
});
