// Block HK1: held down, Enter sends any form of the app once by a press, whatever the kernel answers and however long it
// takes; a space held in a field is typed and sends nothing; on the button that sends, Enter and Space press once. The
// real components mounted by React on the small page of fixtures/miniPage.ts with the page's real keys
// (components/heldKeys.ts); the kernel is a stand-in for fetch that counts what it is sent. The same in a browser:
// scripts/held_form_checks.py. The profile form and the little habit: profile-held-key.test.ts.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, afterEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import { PageEvent, User, openMiniPage, scrolledTo, settle, type PageElement } from './fixtures/miniPage.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true, writable: true, value: { getItem: () => null, setItem() {}, removeItem() {}, clear() {} },
});
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
  // The terminal draws on a canvas, which the small page has not: one that does nothing stands next to the field under test.
  ssr: { noExternal: [/^@xterm\//] },
  plugins: [{
    name: 'no-terminal', enforce: 'pre',
    resolveId: (id: string) => (id.startsWith('@xterm/') ? '\0no-terminal' : undefined),
    load: (id: string) => (id === '\0no-terminal' ? 'const none = () => new Proxy(() => none(), { get: (_, key) => (key === Symbol.toPrimitive ? () => 0 : none()) }); export class Terminal { constructor() { return none(); } } export class FitAddon { constructor() { return none(); } }' : undefined),
  }],
});
const load = (path: string) => vite.ssrLoadModule(path);
// Before there is a page: loading it puts the theme on one, which the small page has no place for.
const { PROTOCOL_VERSION } = await vite.ssrLoadModule('@agent-office/shared');
const { useOfficeStore } = await load('/src/store/useOfficeStore.ts');
const { window, document } = openMiniPage();
Object.assign(window, { setInterval, clearInterval, setTimeout, clearTimeout });
Object.assign(document.documentElement, { dataset: {}, classList: { toggle() {}, add() {}, remove() {}, contains: () => false } });
class Observer { observe() {} unobserve() {} disconnect() {} }
Object.assign(globalThis, { ResizeObserver: Observer, MutationObserver: Observer, IntersectionObserver: Observer });
const { createRoot } = await import('react-dom/client');
await load('/src/components/heldKeys.ts');
const { setKernelSession } = await load('/src/api/session.ts');
setKernelSession('A'.repeat(43));
const { useWorldStore } = await load('/src/world/store.ts');
const { createHttpWorldAdapter, setWorldAdapter } = await load('/src/world/api.ts');
const { createFixtureWorld } = await load('/src/world/fixture.ts');
const { HistoryDrawer } = await load('/src/components/HistoryDrawer.tsx');
const { SettingsModal } = await load('/src/components/SettingsModal.tsx');
const { InspectorPane } = await load('/src/components/InspectorPane.tsx');
const { RoutingPolicyTab } = await load('/src/components/RoutingPolicyTab.tsx');
const { WorldSettingsTab } = await load('/src/components/world/WorldSettingsTab.tsx');
const { SessionTitleEditor } = await load('/src/components/ConversationHeader.tsx');
const { PlanApprovalCard } = await load('/src/components/PlanCards.tsx');
const { CommandPaletteModal } = await load('/src/components/CommandPaletteModal.tsx');
const { Composer } = await load('/src/components/Composer.tsx');
const { MemberProfilePanel } = await load('/src/components/world/MemberProfilePanel.tsx');
const { HabitEditor } = await load('/src/office3d/ui/HabitEditor.tsx');
const { OrgSettingsTab } = await load('/src/components/org/OrgSettingsTab.tsx');
const { createHttpOrgAdapter, setOrgAdapter } = await load('/src/org/api.ts');
const { createFakeOrg } = await load('/src/org/fakeServer.ts');
const { useOrgStore } = await load('/src/org/store.ts');
setOrgAdapter(createHttpOrgAdapter(createFakeOrg({ mode: 'demo' }).fetch, true));
const { OrgChart } = await load('/src/components/org/OrgChart.tsx');
const { FIXTURE_ORG_DEMO } = await load('/src/org/fixture.ts');
const { draftOf } = await load('/src/components/org/orgDraft.ts');

type Answer = 'saved' | 'refused' | 'slow';
const ANSWERS: readonly Answer[] = ['saved', 'refused', 'slow'];
let answer: Answer = 'saved';
let refusal = 500;
/** What the kernel was asked to write at the address under test, and what lets a slow answer go on. */
let sent: string[] = [];
let waiting: (() => void)[] = [];
let counted = '';

const session = { id: 's', title: '对话', workspacePath: '/w', supervisorAgentId: 'claude', requirePlanApproval: true, createdAt: 1, updatedAt: 1, status: 'IDLE' };
const provider = { id: 'p1', name: '某家', type: 'openai-compatible', baseUrl: 'https://example.invalid/v1', models: ['m1', 'm2'], selectedModel: 'm1', hasApiKey: true };
const skill = { id: 'k1', filename: 'a.md', name: '规范', description: '', triggers: [], content: '正文', enabled: true, updatedAt: 1 };
const policy = useOfficeStore.getState().routingPolicy;
/** The kernel's answers, as far as the pages here read them. */
function body(path: string): unknown {
  if (path.startsWith('/api/skills')) return path === '/api/skills' ? [skill] : skill;
  if (path === '/api/health') return { ok: true, protocolVersion: PROTOCOL_VERSION };
  if (path.startsWith('/api/providers')) return { providers: [provider], customAgents: [] };
  if (path.startsWith('/api/routing-policy')) return { policy, pool: useOfficeStore.getState().routingPool, logs: [] };
  if (path.startsWith('/api/memories')) return { memory: { id: 'x' }, memories: [] };
  if (path.startsWith('/api/agents')) return { agents: [], cliStore: [] };
  if (path.includes('/draft')) return { text: '', revision: 1, attachments: [] };
  if (path.startsWith('/api/workspace-commands')) return { requests: [] };
  if (path.endsWith('/enabled-skills') || path.includes('/plugins')) return { skills: [], plugins: [] };
  if (path.startsWith('/api/sessions')) return { session, messages: [], threads: [], memories: [], attachments: [] };
  return {};
}
const fakeWorld = createFixtureWorld({ seed: false, agents: ['a'], now: () => 1000 });
async function kernel(path: string, init: RequestInit = {}): Promise<Response> {
  const json = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } });
  if ((init.method ?? 'GET') !== 'GET' && counted && path.startsWith(counted)) {
    sent.push(`${init.method} ${path} ${String(init.body)}`);
    if (answer === 'slow') await new Promise<void>((done) => waiting.push(done));
    if (answer === 'refused') return json({ error: refusal === 404 ? 'Thread not found: t1' : 'boom' }, refusal);
  }
  return path.startsWith('/api/world') ? fakeWorld.fetch(path, init) : json(body(path));
}
Object.assign(globalThis, { fetch: kernel });

const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
/** React and the requests get their turn after each thing the user does; no clock is waited for. */
const turn = async () => { for (let n = 0; n < 8; n++) await new Promise((done) => setImmediate(done)); };
const user = new User(turn);
const h = React.createElement;
let opened = 0;
after(async () => { app.unmount(); await settle(); await vite.close(); });
afterEach(async () => {
  for (const key of ['Enter', ' ', 'a']) await user.up(key);
  waiting.forEach((go) => go());
  await settle();
  app.render(null);
  await settle();
});

const get = (selector: string): PageElement => {
  const el = document.querySelector(selector);
  assert.equal(!!el, true, selector);
  return el!;
};
const tid = (id: string) => get(`[data-testid="${id}"]`);
const button = (words: string) => {
  const el = document.body.querySelectorAll('button').find((b) => b.textContent.trim() === words);
  assert.equal(!!el, true, words);
  return el!;
};
const sendButton = (field: PageElement) => {
  const el = field.closest('form')!.querySelectorAll('button').find((b) => b.type === 'submit');
  assert.equal(!!el, true, 'the button that sends');
  return el!;
};

const thread = {
  id: 't1', sessionId: 's', taskId: 't1', taskTitle: '任务', title: '任务', agentId: 'codex', agentName: 'codex', status: 'RUNNING', targetFiles: [], dependsOn: [],
  logSnapshot: '', prompt: '', spec: '', createdAt: 1, startedAt: 1, updatedAt: 1, workspacePath: '/w', worktreePath: '/w', changedFiles: [], diffs: [],
};
interface Place {
  name: string;
  /** Where the writes counted go. */
  at: string;
  page: () => React.ReactElement;
  /** Fills in what there is to send; the field Enter is pressed in. */
  ready: () => Promise<PageElement>;
  /** Where the refusal is said, if it is said by the form itself. */
  told?: string;
}
const settings = (tab: string) => () => { useOfficeStore.setState({ settingsModalOpen: true, settingsTab: tab, skills: [skill], providers: [provider], customAgents: [] }); return h(SettingsModal); };
const inspector = () => { useOfficeStore.setState({ threads: [thread], selectedThreadId: 't1', inspectorTab: 'terminal', inspectorOpen: true }); return h(InspectorPane); };
const drawer = () => { useOfficeStore.setState({ historyDrawerOpen: true, sessions: [session], memories: [] }); return h(HistoryDrawer); };
const providerForm = async () => {
  await user.mouse(button('自定义添加'));
  const name = get('[placeholder="例如：DeepSeek / OpenRouter"]');
  await user.write(name, '新的一家');
  return name;
};
const memberForm = async () => {
  await user.mouse(button('新建成员'));
  await user.write(get('[placeholder="例如：架构审查官"]'), '审查官');
  const name = get('[placeholder="architect"]');
  await user.write(name, 'architect');
  return name;
};
const memoryForm = async () => {
  await user.mouse(button('新增'));
  await user.write(get('[placeholder="输入跨会话长期有效的规范、偏好或避坑经验..."]'), '先写测试');
};
const skillForm = async () => {
  await user.mouse(button('编辑规范库'));
  const name = get('[placeholder="例如：架构规范 / 单测验收"]');
  await user.write(name, '新规范');
  return name;
};
const PLACES: Place[] = [
  { name: '快捷注入', at: '/api/threads/', page: inspector, ready: async () => { await user.write(tid('terminal-quick-inject-input'), '改一下'); return tid('terminal-quick-inject-input'); }, told: 'terminal-quick-inject-error' },
  { name: '纠偏注入', at: '/api/threads/', page: inspector, ready: async () => {
    await user.mouse(button('纠偏'));
    const field = get('[placeholder="输入纠偏说明，直接发给这位成员…"]');
    await user.write(field, '改一下');
    return field;
  }, told: 'thread-intervene-error' },
  { name: '新建会话', at: '/api/sessions', page: drawer, ready: async () => { const field = get('[placeholder="输入新会话名称（可选）"]'); await user.write(field, '新的'); return field; }, told: 'session-create-error' },
  { name: '记忆，焦点在「置顶」', at: '/api/memories', page: drawer, ready: async () => { await memoryForm(); return get('[type="checkbox"]'); }, told: 'memory-save-error' },
  { name: '记忆，焦点在分类', at: '/api/memories', page: drawer, ready: async () => { await memoryForm(); return get('[aria-label="记忆分类"]'); }, told: 'memory-save-error' },
  { name: '服务商', at: '/api/providers', page: settings('providers'), ready: providerForm, told: 'provider-save-error' },
  { name: '虚拟成员', at: '/api/custom-agents', page: settings('providers'), ready: memberForm, told: 'agent-save-error' },
  { name: '技能', at: '/api/skills', page: settings('skills'), ready: skillForm, told: 'skill-save-error' },
  { name: '调度设置', at: '/api/routing-policy', page: () => h(RoutingPolicyTab), ready: async () => tid('routing-max-tokens-input'), told: 'routing-save-error' },
  { name: '调度设置，焦点在开关', at: '/api/routing-policy', page: () => h(RoutingPolicyTab), ready: async () => tid('routing-enabled-checkbox'), told: 'routing-save-error' },
  { name: '办公室名字', at: '/api/world', page: () => h(WorldSettingsTab), ready: async () => { await user.write(tid('world-name-input'), `名字${opened}`); return tid('world-name-input'); }, told: 'world-name-error' },
];

async function open(place: Pick<Place, 'at' | 'page'>, how: Answer) {
  app.render(null);
  await settle();
  answer = how;
  counted = place.at;
  waiting = [];
  useOfficeStore.setState({ activeSession: session, workspacePath: '/w', agents: [], wsStatus: 'connected', bootstrapped: true, errorBanner: null, errorDetail: null });
  useWorldStore.getState().reset();
  setWorldAdapter({ ...createHttpWorldAdapter(kernel), subscribe: fakeWorld.subscribe });
  await useWorldStore.getState().load();
  app.render(h(React.Fragment, { key: opened++ }, place.page()));
  await settle();
  sent = [];
}

/** 15 keydowns of one press; the answer to a slow request comes in the middle of them. */
async function hold(key: string, says: boolean, more: { ctrlKey?: boolean } = {}) {
  const again = async (times: number) => { for (let n = 0; n < times; n++) { user.strike(key, { repeat: says, ...more }); await turn(); } };
  await user.down(key, more);
  await again(7);
  waiting.splice(0).forEach((go) => go());
  await turn();
  await again(7);
}

for (const place of PLACES) for (const how of ANSWERS) {
  test(`${place.name}, the kernel's answer ${how}: held Enter sends once, a held space nothing, the button once`, async () => {
    for (const says of [true, false]) {
      const repeats = says ? 'repeats that say so' : 'repeats that do not say so';
      await open(place, how);
      const field = await place.ready();
      sent = [];
      field.focus();
      await hold(' ', says);
      await user.up(' ');
      assert.equal(sent.length, 0, `space in the field, ${repeats}`);
      // What the spaces did to the name does not matter below.
      await hold('Enter', says);
      assert.equal(sent.length, 1, `Enter in the field, ${repeats}: ${sent.join('\n')}`);
      if (how === 'refused' && place.told) {
        const told = tid(place.told);
        assert.equal(told.getAttribute('role'), 'alert');
        assert.match(told.textContent, /[\u4e00-\u9fff]/, 'said in words');
        assert.equal(told.querySelectorAll('svg').length, 1, 'and with a sign');
        assert.equal(scrolledTo.at(-1) === told, true, 'moved into sight');
        assert.equal(document.activeElement === field, true, 'the focus stays where the user was');
      }
      await user.up('Enter');
      if (how === 'refused') {
        // Let go and pressed again, it counts.
        field.focus();
        await user.tap('Enter');
        assert.equal(sent.length, 2, `pressed again, ${repeats}`);
      }
      for (const key of ['Enter', ' ']) {
        await open(place, how);
        const again = await place.ready();
        sent = [];
        sendButton(again).focus();
        await hold(key, says);
        await user.up(key);
        waiting.splice(0).forEach((go) => go());
        await settle();
        assert.equal(sent.length, 1, `${key === ' ' ? 'Space' : key} on the button, ${repeats}: ${sent.join('\n')}`);
      }
    }
  });
}

const INJECTIONS = [
  { name: '快捷注入', id: 'terminal-quick-inject', ready: PLACES[0].ready },
  { name: '纠偏注入', id: 'thread-intervene', ready: PLACES[1].ready },
];
for (const { name, id, ready } of INJECTIONS) test(`${name}: what was written stays until the kernel has taken it`, async () => {
  const gone = (at: string) => document.querySelector(`[data-testid="${at}"]`) === null;
  const field = () => tid(`${id}-input`);
  const start = async (how: Answer) => { await open({ at: '/api/threads/', page: inspector }, how); await ready(); field().focus(); };
  const here = () => assert.equal(document.activeElement === field(), true, 'the focus stays in the field');

  // Refused by the kernel in words of its own (404), then by an error (500): the words, the reason and the focus are there.
  for (const status of [404, 500]) {
    await start('refused');
    refusal = status;
    await user.tap('Enter');
    refusal = 500;
    assert.deepEqual([sent.length, field().value, field().hasAttribute('readonly')], [1, '改一下', false], String(status));
    here();
    assert.match(tid(`${id}-error`).textContent, /^发送纠偏说明失败：.+写的内容还在。$/);
    assert.equal(useOfficeStore.getState().errorBanner, null, 'said once, not in the bar as well');
  }
  // Tried again it goes out as it was, and only now the field is empty and the reason gone.
  answer = 'saved';
  await user.tap('Enter');
  assert.equal(sent.length, 2);
  assert.equal(sent[0], sent[1]);
  assert.equal(gone(`${id}-error`), true);
  assert.equal(field().value, '');
  if (id === 'thread-intervene') assert.equal(button('纠偏').getAttribute('aria-expanded'), 'false', 'the form closes when it is taken');

  // Slow: the words can be read, not changed, and neither key nor button sends them again.
  await start('slow');
  await user.tap('Enter');
  assert.deepEqual([field().value, field().hasAttribute('readonly'), tid(`${id}-submit`).textContent], ['改一下', true, '发送中…']);
  here();
  await user.tap('Enter');
  await user.mouse(tid(`${id}-submit`));
  assert.equal(sent.length, 1, 'once');
  assert.equal(tid(`${id}-submit`).hasAttribute('disabled'), false, 'the button keeps the focus');
  // The pane is closed and opened again meanwhile: still on its way, still not sent twice.
  app.render(null);
  await turn();
  app.render(inspector());
  await turn();
  if (id === 'thread-intervene') await user.mouse(button('纠偏'));
  assert.equal(field().value, '改一下');
  field().focus();
  await user.tap('Enter');
  assert.equal(sent.length, 1, 'after the pane was closed and opened');
  waiting.splice(0).forEach((go) => go());
  await turn();
  if (id === 'terminal-quick-inject') assert.deepEqual([field().value, field().hasAttribute('readonly')], ['', false]);

  // Refused when nobody looks any more: the bar says it, and the words are there on coming back. Another member has none of it.
  await start('slow');
  await user.tap('Enter');
  useOfficeStore.setState({ threads: [thread, { ...thread, id: 't2' }], selectedThreadId: 't2' });
  await turn();
  if (id === 'thread-intervene') await user.mouse(button('纠偏'));
  assert.equal(field().value, '');
  answer = 'refused';
  waiting.splice(0).forEach((go) => go());
  await turn();
  assert.match(useOfficeStore.getState().errorBanner ?? '', /^发送纠偏说明失败：/);
  assert.equal(gone(`${id}-error`), true, 'not next to the field of another member');
  useOfficeStore.setState({ selectedThreadId: 't1' });
  await turn();
  if (id === 'thread-intervene') await user.mouse(button('纠偏'));
  assert.equal(field().value, '改一下');
  tid(`${id}-error`);
  answer = 'saved';
  field().focus();
  await user.tap('Enter');
});

/** A page with nothing but a field that does something of its own with Enter. */
const Field: React.FC<{ tag: 'input' | 'textarea' | 'div'; onEnter: () => void }> = ({ tag, onEnter }) =>
  h('form', null, h(tag, { id: 'field', onKeyDown: (e: React.KeyboardEvent) => { if (e.key === 'Enter') onEnter(); }, ...(tag === 'div' ? { contentEditable: true, suppressContentEditableWarning: true, tabIndex: 0 } : {}) }));

test('held in a one-line field, letters, spaces and Backspace go on repeating; in a field of several lines Enter does too', async () => {
  for (const says of [true, false]) for (const tag of ['input', 'textarea', 'div'] as const) {
    let entered = 0;
    await open({ at: '', page: () => h(Field, { tag, onEnter: () => { entered += 1; } }) }, 'saved');
    const field = get('[id="field"]');
    let heard: string[] = [];
    let prevented = 0;
    const hear = (e: PageEvent) => { heard.push(e.key); if (e.defaultPrevented) prevented += 1; };
    window.addEventListener('keydown', hear);
    field.focus();
    for (const key of ['a', ' ', 'Backspace', 'ArrowLeft']) {
      heard = [];
      await hold(key, says);
      await user.up(key);
      assert.equal(heard.length, 15, `${key} in ${tag}`);
    }
    assert.equal(prevented, 0);
    if (tag === 'input') assert.equal(field.value, 'a'.repeat(15) + ' '.repeat(15));
    const before = field.value;
    heard = [];
    await hold('Enter', says);
    await user.up('Enter');
    window.removeEventListener('keydown', hear);
    assert.deepEqual([entered, heard.length, prevented], tag === 'input' ? [1, 1, 0] : [15, 15, 0], `Enter in ${tag}`);
    if (tag === 'textarea') assert.equal(field.value, before + '\n'.repeat(15), 'fifteen new lines');
  }
});

test('an Enter for the input method sends nothing and does not stand in the way of the next one', async () => {
  let entered = 0;
  const submitted: string[] = [];
  await open({ at: '', page: () => h('form', { onSubmit: () => submitted.push('form') }, h('input', { id: 'field', onKeyDown: (e: React.KeyboardEvent) => { if (e.key === 'Enter') entered += 1; } })) }, 'saved');
  const field = get('[id="field"]');
  field.focus();
  for (const ime of [{ isComposing: true }, { keyCode: 229 }]) {
    entered = 0;
    submitted.length = 0;
    // The key that ends the composition, held on: its repeats are no press of anybody's.
    await user.down('Enter', ime);
    assert.deepEqual([entered, submitted.length], [1, 0], 'the page leaves it to the input method');
    for (let n = 0; n < 5; n++) await user.down('Enter', { repeat: true });
    assert.deepEqual([entered, submitted.length], [1, 0], 'held on');
    await user.up('Enter');
    await user.tap('Enter');
    assert.deepEqual([entered, submitted.length], [2, 1], 'pressed again it sends');
    // Some input methods end the composition and then hand the same key on: that one counts.
    await user.down('Enter', ime);
    await user.down('Enter');
    assert.equal(submitted.length, 2, 'handed on');
    await user.up('Enter');
    // A composition that begins before the last Enter is up: that Enter came up all the same.
    await user.down('Enter');
    await user.up('Enter', ime);
    assert.equal(submitted.length, 3);
    await user.tap('Enter');
    assert.equal(submitted.length, 4, 'the next press counts');
  }
});

test('the message box: held Ctrl+Enter sends once and leaves the draft of a refusal alone; Enter alone writes lines', async () => {
  for (const how of ANSWERS) for (const says of [true, false]) {
    await open({ at: '/api/sessions/s/messages', page: () => h(Composer, { onSent() {} }) }, how);
    const box = tid('composer-textarea');
    await user.write(box, '第一行');
    box.focus();
    await hold('Enter', says);
    await user.up('Enter');
    assert.equal(sent.length, 0, 'Enter alone sends nothing');
    assert.equal(box.value, '第一行' + '\n'.repeat(15));
    await user.write(box, '发出去');
    for (const ime of [{ isComposing: true }, { keyCode: 229 }]) {
      await user.down('Enter', { ctrlKey: true, ...ime });
      await user.up('Enter');
      assert.equal(sent.length, 0, 'the input method is still at it');
    }
    await user.write(box, '发出去');
    await hold('Enter', says, { ctrlKey: true });
    // Ctrl let go first: the Enter that is still down writes no lines either.
    const left = box.value;
    await user.keep('Enter', says);
    assert.equal(box.value, left);
    await user.up('Enter');
    assert.equal(sent.length, 1, `${how}: ${sent.join('\n')}`);
    if (how !== 'refused') continue;
    await user.down('Enter', { ctrlKey: true });
    await user.up('Enter');
    assert.equal(sent.length, 2, 'pressed again');
  }
});

test('held Ctrl+Enter that picks who is meant picks only, and held Enter runs a command of the palette once', async () => {
  for (const says of [true, false]) {
    await open({ at: '/api/sessions/s/messages', page: () => h(Composer, { onSent() {} }) }, 'saved');
    useOfficeStore.setState({ agents: [{ id: 'codex', name: 'codex', displayName: 'Codex', kind: 'cli', installed: true, status: 'idle' }] });
    await settle();
    const box = tid('composer-textarea');
    Object.assign(box, { selectionStart: 3 });
    await user.write(box, '@co');
    box.focus();
    await hold('Enter', says, { ctrlKey: true });
    await user.up('Enter');
    assert.deepEqual([box.value, sent.length], ['@codex ', 0], 'picked, not sent as well');
    await user.down('Enter', { ctrlKey: true });
    await user.up('Enter');
    assert.equal(sent.length, 1, 'pressed again it sends');

    // A palette that stays open whatever the command does.
    const { setCommandPaletteOpen } = useOfficeStore.getState();
    let ran = 0;
    useOfficeStore.setState({ commandPaletteOpen: true, setCommandPaletteOpen: () => { ran += 1; } });
    await open({ at: '', page: () => h(CommandPaletteModal) }, 'saved');
    tid('command-palette-input').focus();
    await hold('Enter', says);
    await user.up('Enter');
    assert.equal(ran, 1, 'the command ran once');
    await user.tap('Enter');
    assert.equal(ran, 2, 'and again when pressed again');
    useOfficeStore.setState({ commandPaletteOpen: false, setCommandPaletteOpen });
  }
});

test('held Enter where no request goes out by itself: a new department is added once, a title is saved once, an answer to a plan gets its lines', async () => {
  for (const says of [true, false]) {
    let draft = draftOf(FIXTURE_ORG_DEMO);
    let changes = 0;
    await open({ at: '', page: () => h(OrgChart, { enforced: false, draft, shapes: new Map(FIXTURE_ORG_DEMO.positions.map((p: { id: string; badgeShape: number }) => [p.id, p.badgeShape])), people: [], agents: [], nameOf: (id: string) => id, onChange: (next: typeof draft) => { draft = next; changes += 1; } }) }, 'saved');
    await user.write(tid('org-department-name'), '测试部');
    await hold('Enter', says);
    await user.up('Enter');
    assert.equal(changes, 1);

    for (const how of ANSWERS) {
      useOfficeStore.setState({ sessions: [session], renaming: { sessionId: 's', surface: 'drawer' } });
      await open({ at: '/api/sessions/s', page: () => h(SessionTitleEditor, { session, surface: 'drawer' }) }, how);
      const title = tid('session-title-input-drawer');
      await user.write(title, '新标题');
      title.focus();
      await hold('Enter', says);
      await user.up('Enter');
      assert.equal(sent.length, 1, `title, ${how}: ${sent.join('\n')}`);
    }

    const message = { id: 'm', sessionId: 's', senderId: 'claude', senderName: '主控', type: 'PLAN_APPROVAL_CARD', content: '', timestamp: 1 };
    const plan = { planId: 'p', planMarkdown: '', revisionCount: 0, status: 'PENDING', proposedTasks: [] };
    for (const how of ANSWERS) for (const key of ['Enter', ' ']) {
      await open({ at: '/api/sessions/s/', page: () => h(PlanApprovalCard, { message, plan }) }, how);
      await user.mouse(button('提出修改意见'));
      const words = tid('plan-feedback-textarea');
      await user.write(words, '拆开');
      words.focus();
      sent = [];
      await hold(key, says);
      await user.up(key);
      assert.deepEqual([sent.length, words.value], [0, '拆开' + (key === ' ' ? ' ' : '\n').repeat(15)]);
      sendButton(words).focus();
      await hold(key, says);
      await user.up(key);
      waiting.splice(0).forEach((go) => go());
      await settle();
      assert.equal(sent.length, 1, `the answer to a plan, ${how}`);
    }
  }
});

/** Said aloud, in words and with a sign, and moved into sight. */
function said(id: string) {
  const told = tid(id);
  assert.equal(told.getAttribute('role'), 'alert', id);
  assert.match(told.textContent, /[\u4e00-\u9fff]/);
  assert.equal(told.querySelectorAll('svg').length, 1, `${id} has a sign`);
  assert.equal(scrolledTo.at(-1) === told, true, `${id} moved into sight`);
  return told;
}

test('a member profile that was not saved says so beside 保存, outside the part that scrolls, refused or changed elsewhere', async () => {
  const profile = () => h(MemberProfilePanel as React.FC<{ agentId: string; onClose(): void }>, { agentId: 'a', onClose() {} });
  await open({ at: '/api/world', page: profile }, 'refused');
  const field = tid('profile-catchphrase');
  await user.write(field, '稳了');
  await user.tap('Enter');
  const refused = said('member-profile-error');
  assert.equal(refused.closest('[data-testid="member-profile-scroll"]') === null, true, 'not in the part that scrolls');
  assert.equal(refused.closest('form') === field.closest('form'), true);
  assert.equal(field.value, '稳了');

  await open({ at: '/api/world', page: profile }, 'saved');
  // Changed by somebody else, and this page has not heard of it.
  const kept = fakeWorld.fetch;
  Object.assign(fakeWorld, { fetch: async (path: string, init: RequestInit = {}) => (init.method === 'PATCH'
    ? new Response('{"error":"成员资料已被修改","code":"REVISION_CONFLICT"}', { status: 409, headers: { 'Content-Type': 'application/json' } }) : kept(path, init)) });
  try {
    await user.write(tid('profile-catchphrase'), '再稳一点');
    await user.tap('Enter');
    const changed = said('member-profile-conflict');
    assert.equal(changed.closest('[data-testid="member-profile-scroll"]') === null, true);
    assert.equal(tid('member-profile-reload').closest('[data-testid="member-profile-conflict"]') === changed, true, 'with the way on');
  } finally { Object.assign(fakeWorld, { fetch: kept }); }
});

test('a little habit and an organisation that were not saved say so with a sign', async () => {
  await open({ at: '/api/world', page: () => h(HabitEditor, { memberId: 'a' }) }, 'refused');
  await user.mouse(tid('habit-edit'));
  await user.write(tid('habit-text'), '爱喝茶');
  await user.tap('Enter');
  said('habit-note');

  useOrgStore.getState().reset();
  setOrgAdapter(createHttpOrgAdapter(createFakeOrg({ mode: 'demo', refusing: true }).fetch, true));
  await open({ at: '', page: () => h(OrgSettingsTab) }, 'saved');
  await user.write(tid('org-department-name'), '测试部');
  await user.tap('Enter');
  await user.mouse(tid('org-save'));
  await settle();
  const bar = tid('org-save-bar');
  assert.equal(bar.querySelectorAll('[role="alert"]').length, 1);
  assert.equal(bar.querySelectorAll('svg').length, 1, 'a sign in the bar that stays in sight');
});

test('a provider that was stored while its member was not says which of the two, and saving again changes that provider', async () => {
  await open({ at: '/api/custom-agents', page: settings('providers') }, 'refused');
  // A ready-made one asks for a member as well.
  await user.mouse(button('DeepSeek 官方'));
  const name = get('[placeholder="例如：DeepSeek / OpenRouter"]');
  await user.write(name, provider.name);
  name.focus();
  await user.tap('Enter');
  await settle();
  assert.equal(sent.length, 1);
  assert.match(said('provider-save-error').textContent, /服务商已经保存/);
  counted = '/api/providers';
  answer = 'saved';
  sent = [];
  name.focus();
  await user.tap('Enter');
  await settle();
  assert.equal(sent.length, 1);
  assert.equal(JSON.parse(sent[0].slice(sent[0].indexOf('{'))).id, provider.id, 'no second provider');
});
