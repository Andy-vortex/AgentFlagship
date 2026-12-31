// Block HK1-R3. (1) A line to a member whose answer does not come: the field is given back after a set time or when the
// user stops waiting, the same line never goes out twice without being asked for, and an answer that comes late is told as
// what it is. (2) Wherever the page says 「展开详情」 the original text can be unfolded and copied right there. (3) What is
// deleted or imported at a press says so beside the button when it was not. Real components on the small page of
// fixtures/miniPage.ts; the kernel is a stand-in for fetch; the clock of the injection is wound by hand.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { after, afterEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import { PageElement, PageEvent, User, openMiniPage, scrolledTo, settle } from './fixtures/miniPage.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true, writable: true, value: { getItem: () => null, setItem() {}, removeItem() {}, clear() {} },
});
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
const load = (path: string) => vite.ssrLoadModule(path);
const { PROTOCOL_VERSION } = await vite.ssrLoadModule('@agent-office/shared');
const { useOfficeStore } = await load('/src/store/useOfficeStore.ts');
const { window, document } = openMiniPage();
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
Object.assign(window, { setInterval, clearInterval, setTimeout, clearTimeout });
Object.assign(document.documentElement, { dataset: {}, classList: { toggle() {}, add() {}, remove() {}, contains: () => false } });
class Observer { observe() {} unobserve() {} disconnect() {} }
Object.assign(globalThis, { ResizeObserver: Observer, MutationObserver: Observer, IntersectionObserver: Observer });
let copied = '';
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { userAgent: 'node', platform: 'node', language: 'zh-CN', clipboard: { writeText: async (text: string) => { copied = text; } } } });
const { createRoot } = await import('react-dom/client');
await load('/src/components/heldKeys.ts');
const { setKernelSession } = await load('/src/api/session.ts');
setKernelSession('A'.repeat(43));
const { REPORT_HINT, kernelHttpError, describeFailure } = await load('/src/api/errors.ts');
const { ANSWER_LIMIT_MS, SLOW_AFTER_MS, injectionClock, useInjectionDrafts } = await load('/src/components/injectionDrafts.ts');
const { forgetRuns } = await load('/src/store/memberRuns.ts');
const { ThreadInjection } = await load('/src/components/ThreadInjection.tsx');
const { HistoryDrawer } = await load('/src/components/HistoryDrawer.tsx');
const { SettingsModal } = await load('/src/components/SettingsModal.tsx');
const { LocalRelaysTab } = await load('/src/components/LocalRelaysTab.tsx');
const { DispatchLogsTab } = await load('/src/components/DispatchLogsTab.tsx');
const { ErrorBanner } = await load('/src/components/ErrorBanner.tsx');
const { WorldSettingsTab } = await load('/src/components/world/WorldSettingsTab.tsx');
const { MemberProfilePanel } = await load('/src/components/world/MemberProfilePanel.tsx');
const { HabitEditor } = await load('/src/office3d/ui/HabitEditor.tsx');
const { OrgSettingsTab } = await load('/src/components/org/OrgSettingsTab.tsx');
const { createHttpOrgAdapter, setOrgAdapter } = await load('/src/org/api.ts');
const { createFakeOrg } = await load('/src/org/fakeServer.ts');
setOrgAdapter(createHttpOrgAdapter(createFakeOrg({ mode: 'demo' }).fetch, true));
const { useOrgStore } = await load('/src/org/store.ts');
const { useWorldStore } = await load('/src/world/store.ts');
const { createHttpWorldAdapter, setWorldAdapter } = await load('/src/world/api.ts');
const { createFixtureWorld } = await load('/src/world/fixture.ts');

// ---- the clock of the injection
let clock = 0;
let alarms: { at: number; run: () => void }[] = [];
injectionClock.after = (ms: number, run: () => void) => { const alarm = { at: clock + ms, run }; alarms.push(alarm); return alarm; };
injectionClock.cancel = (timer: unknown) => { alarms = alarms.filter((a) => a !== timer); };
async function pass(ms: number) {
  clock += ms;
  for (const alarm of [...alarms].sort((a, b) => a.at - b.at)) if (alarm.at <= clock && alarms.includes(alarm)) { injectionClock.cancel(alarm); alarm.run(); }
  await turn();
}

// ---- the kernel
type Reply = { status: number; body?: unknown } | 'broken' | 'done';
const session = { id: 's', title: '对话', workspacePath: '/w', supervisorAgentId: 'claude', requirePlanApproval: true, createdAt: 1, updatedAt: 1, status: 'IDLE', rollingSummary: '摘要' };
const provider = { id: 'p1', name: '某家', type: 'openai-compatible', baseUrl: 'https://example.invalid/v1', models: ['m1'], selectedModel: 'm1', hasApiKey: true };
const member = { id: 'c1', name: 'reviewer', displayName: '审查官', providerId: 'p1', modelId: 'm1' };
const skill = { id: 'k1', filename: 'a.md', name: '规范', description: '', triggers: [], content: '正文', enabled: true, updatedAt: 1 };
const memory = { id: 'm1', workspacePath: '/w', ruleSummary: '先写测试', category: 'preference', pinned: false, createdAt: 1, updatedAt: 1 };
const relay = { id: 'r1', kind: 'magpie', name: 'Magpie', online: true, installed: true, baseUrl: 'http://127.0.0.1:1', summary: '', boundClis: [], channels: [], models: [{ modelId: 'big', tier: 'free' }] };
const relays = { relays: [relay], cliBindings: [{ agentId: 'codex', agentName: 'Codex', currentModel: '', baseUrl: '' }], scannedAt: 1 };
const { routingPolicy: policy, routingPool: pool } = useOfficeStore.getState();
let reply: Reply = 'done';
let listsFail = false;
let sent: string[] = [];
let held: ((reply: Reply) => void)[] | null = null;
function read(path: string): unknown {
  if (path.startsWith('/api/skills')) return [skill];
  if (path.startsWith('/api/providers')) return { providers: [provider], customAgents: [member] };
  if (path.startsWith('/api/local-relays')) return relays;
  if (path.startsWith('/api/agents')) return { agents: [], cliStore: [] };
  if (path.includes('/efficiency') || path.includes('token')) return null;
  if (path.includes('/dispatch-logs')) return { logs: [{ id: 'l1', sessionId: 's', taskTitle: '任务', workerAgentName: 'codex', supervisorName: '主控', modelId: 'm', dispatchedPrompt: '做', isDirectMention: false, prerequisiteSkills: [], timestamp: 1 }], };
  if (path.endsWith('/enabled-skills')) return { skills: [] };
  if (path.startsWith('/api/routing-policy')) return { policy, pool, logs: [] };
  if (path.startsWith('/api/memories')) return { memory, memories: [memory] };
  if (path.startsWith('/api/external-sources')) return { sources: [] };
  if (path.startsWith('/api/sessions')) return { session, messages: [], threads: [], memories: [], attachments: [] };
  return {};
}
const world = createFixtureWorld({ seed: false, agents: ['a'], now: () => 1000 });
Object.assign(globalThis, {
  fetch: async (path: string, init: RequestInit = {}) => {
    const json = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } });
    if ((init.method ?? 'GET') === 'GET') {
      if (path === '/api/health') return json({ ok: true, protocolVersion: PROTOCOL_VERSION });
      if (listsFail) return json({ error: 'boom' }, 500);
      return path.startsWith('/api/world') ? world.fetch(path, init) : json(read(path));
    }
    if (path.startsWith('/api/agents/scan')) return json(read('/api/agents'));
    sent.push(`${init.method} ${path} ${String(init.body ?? '')}`);
    const now = held ? await new Promise<Reply>((done) => held!.push(done)) : reply;
    if (now === 'broken') throw new TypeError('Failed to fetch');
    if (now === 'done') return json({ ok: true, ...(init.method !== 'DELETE' && (read(path) as object)) });
    return json(now.body ?? { error: 'boom' }, now.status);
  },
});

// ---- the page
const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
const turn = async () => { for (let n = 0; n < 8; n++) await new Promise((done) => setImmediate(done)); };
const user = new User(turn);
const h = React.createElement;
let opened = 0;
const get = (selector: string): PageElement => { const el = document.querySelector(selector); assert.equal(!!el, true, selector); return el!; };
const tid = (id: string) => get(`[data-testid="${id}"]`);
const none = (id: string, why = id) => assert.equal(document.querySelector(`[data-testid="${id}"]`) === null, true, why);
const visibleText = (node: { nodeType: number; nodeValue: string | null; childNodes?: unknown[] }): string => {
  if (node.nodeType === 3) return node.nodeValue ?? '';
  const el = node as unknown as PageElement;
  if (el.getAttribute('aria-hidden') === 'true') return '';
  return el.childNodes.map((c) => visibleText(c as unknown as { nodeType: number; nodeValue: string | null })).join('');
};
const button = (words: string) => { const el = document.body.querySelectorAll('button').find((b) => visibleText(b as unknown as { nodeType: number; nodeValue: string | null }).trim() === words); assert.equal(!!el, true, words); return el!; };
const focused = (el: PageElement, why: string) => assert.equal(document.activeElement === el, true, why);
async function show(page: React.ReactElement) {
  useOfficeStore.setState({ agents: [] });
  app.render(h(React.Fragment, { key: opened++ }, page));
  await settle();
  sent = [];
}
useOfficeStore.setState({ activeSession: session, workspacePath: '/w', agents: [], wsStatus: 'connected', bootstrapped: true, sessions: [session] });
after(async () => { app.unmount(); await settle(); await vite.close(); });
afterEach(async () => {
  for (const key of ['Enter', ' ']) await user.up(key);
  held?.splice(0).forEach((go) => go('done'));
  held = null; reply = 'done'; listsFail = false; alarms = [];
  await settle();
  app.render(null);
  await settle();
  useInjectionDrafts.setState(useInjectionDrafts.getInitialState(), true);
  useOfficeStore.setState({ errorBanner: null, errorDetail: null, settingsModalOpen: false, historyDrawerOpen: false, threads: [{ id: 't1' }] });
  forgetRuns();
});

useOfficeStore.setState({ threads: [{ id: 't1' }] });

// ---- (1) a line to a member
const ID = 'thread-intervene';
let taken = 0;
const form = () => h(ThreadInjection, { threadId: 't1', place: 'intervene', placeholder: '', className: '', inputClassName: '', buttonClassName: '', onSent: () => { taken += 1; } });
const field = () => tid(`${ID}-input`);
const state = () => [field().value, field().hasAttribute('readonly')];
/** Sent, and no answer yet. */
async function waitingFor(text: string) {
  held ??= [];
  await user.write(field(), text);
  field().focus();
  await user.tap('Enter');
}
async function answer(nth: number, with_: Reply) { held!.splice(nth, 1)[0](with_); await turn(); await turn(); }
const UNSURE = /^没等到回音，还不知道「改一下」有没有送到可以放心原样再发一次：要是它其实已经送到，成员也不会因此多收到一遍。/;
/** The number of each line sent: the kernel types a number once (crates/kernel/src/orchestrator/say.rs). */
const numbers = () => sent.map((s) => JSON.parse(s.slice(s.indexOf('{'))).inputId as string);
const TOO_LATE = { status: 409, body: { error: '没有送', code: 'THREAD_INPUT_TOO_LATE' } };

test('no answer: after the set time the field can be written in again, with the words in it, and nothing is sent again', async () => {
  taken = 0;
  assert.equal(ANSWER_LIMIT_MS, 15_000);
  await show(form());
  await waitingFor('改一下');
  assert.deepEqual([...state(), tid(`${ID}-status`).textContent], ['改一下', true, '正在发送…']);
  none(`${ID}-stop`, 'nothing to stop before it is slow');
  await pass(SLOW_AFTER_MS);
  assert.equal(tid(`${ID}-status`).textContent, '已经发出，还在等本地服务回音…');
  await pass(ANSWER_LIMIT_MS - SLOW_AFTER_MS - 1);
  assert.deepEqual(state(), ['改一下', true], 'not a moment earlier');
  await pass(1);
  assert.deepEqual(state(), ['改一下', false]);
  focused(field(), 'the focus stays in the field');
  assert.match(tid(`${ID}-unsure`).textContent, UNSURE);
  assert.equal(tid(`${ID}-unsure`).getAttribute('role'), 'alert');
  await pass(10 * ANSWER_LIMIT_MS);
  assert.deepEqual([sent.length, taken], [1, 0], 'never by itself');

  // The same words by Enter or the button: told again, not sent. Only 「再发一次」 does, once.
  const said = scrolledTo.length;
  await user.tap('Enter');
  await user.mouse(tid(`${ID}-submit`));
  await user.write(field(), ' 改一下 ');
  await user.tap('Enter');
  assert.equal(sent.length, 1);
  assert.equal(scrolledTo.length > said, true, 'said again');
  await user.mouse(tid(`${ID}-again`));
  assert.equal(sent.length, 2);
  assert.match(numbers()[0], /^[0-9a-f]{32}$/);
  assert.equal(numbers()[1], numbers()[0], 'the same line, by its number');
  focused(field(), 'its button is gone');
  await user.tap('Enter');
  assert.equal(sent.length, 2, 'on its way');
  await answer(1, 'done');
  assert.deepEqual([...state(), taken], ['', false, 1]);
});

test('the user may stop waiting; other words go out, and the first ones stay guarded', async () => {
  await show(form());
  await waitingFor('改一下');
  await pass(SLOW_AFTER_MS);
  await user.mouse(tid(`${ID}-stop`));
  assert.deepEqual(state(), ['改一下', false]);
  focused(field(), 'the button is gone, the focus is in the field');
  assert.match(tid(`${ID}-unsure`).textContent, UNSURE);
  assert.equal(sent.length, 1);
  await waitingFor('先写测试');
  assert.equal(sent.length, 2);
  await answer(1, 'done');
  assert.deepEqual(state(), ['', false]);
  await user.write(field(), '改一下');
  await user.tap('Enter');
  assert.equal(sent.length, 2, 'the first line may still have arrived');
  assert.match(tid(`${ID}-unsure`).textContent, UNSURE);
});

test('an answer that comes late: taken, it says so and leaves what was written since alone', async () => {
  taken = 0;
  await show(form());
  await waitingFor('改一下');
  await pass(ANSWER_LIMIT_MS);
  await user.write(field(), '新写的');
  await answer(0, 'done');
  assert.deepEqual([...state(), taken], ['新写的', false, 0]);
  none(`${ID}-unsure`);
  assert.match(tid(`${ID}-arrived`).textContent, /刚才那条「改一下」已经交到成员手里了，不用重发。/);
  assert.match(tid(`${ID}-status`).textContent, /已经交到成员手里/, 'read out too');

  // Still the words that were sent: they are done with.
  await waitingFor('改一下');
  await pass(ANSWER_LIMIT_MS);
  await answer(0, 'done');
  assert.deepEqual(state(), ['', false]);

  // While another line is on its way, that one is not touched.
  await waitingFor('改一下');
  await pass(ANSWER_LIMIT_MS);
  await waitingFor('第二条');
  await answer(0, 'done');
  assert.deepEqual(state(), ['第二条', true]);
  assert.match(tid(`${ID}-arrived`).textContent, /「改一下」/);
  await answer(0, { status: 500 });
  assert.deepEqual(state(), ['第二条', false]);
  assert.match(tid(`${ID}-error`).textContent, /^发送纠偏说明失败：/);
  assert.match(tid(`${ID}-arrived`).textContent, /「改一下」/, 'both are told');
});

test('an answer that comes late: refused, it says that it did not arrive, and the words may go out again', async () => {
  await show(form());
  await waitingFor('改一下');
  await pass(ANSWER_LIMIT_MS);
  await answer(0, { status: 409, body: { error: '成员已经结束，这条没有送到', code: 'THREAD_ENDED' } });
  assert.match(tid(`${ID}-late`).textContent, /^刚才那条「改一下」没有送到。发送纠偏说明失败：成员当时已经结束，这条没有送到.*重新规划.*写的内容还在。$/);
  assert.deepEqual(state(), ['改一下', false]);
  field().focus();
  await user.tap('Enter');
  assert.equal(sent.length, 2);
});

test('a member that has ended, one that cannot listen, and one nobody can be sure about', async () => {
  await show(form());
  for (const [code, error, words] of [
    ['THREAD_ENDED', '成员已经结束，这条没有送到', /成员当时已经结束，这条没有送到.*重新规划/],
    ['THREAD_NOT_RECEIVING', '成员还没有开始这个任务', /这条没有送到：成员还没有开始这个任务/],
  ] as const) {
    reply = { status: 409, body: { error, code } };
    await user.write(field(), '改一下');
    sent = [];
    await user.tap('Enter');
    assert.match(tid(`${ID}-error`).textContent, words);
    assert.match(tid(`${ID}-error`).textContent, /写的内容还在。$/);
    assert.deepEqual(state(), ['改一下', false]);
    focused(field(), code);
    await user.tap('Enter');
    assert.equal(sent.length, 2, 'it did not arrive: nothing stands in the way');
  }
  for (const unsure of [{ status: 409, body: { error: '成员随即结束了', code: 'THREAD_INPUT_UNCONFIRMED' } }, 'broken'] as const) {
    reply = unsure;
    await user.write(field(), `改一下${typeof unsure}`);
    sent = [];
    await user.tap('Enter');
    none(`${ID}-error`, 'never called a failure');
    assert.match(tid(`${ID}-unsure`).textContent, unsure === 'broken' ? /还不知道.*有没有送到/ : /不确定有没有读到/);
    await user.tap('Enter');
    assert.equal(sent.length, 1);
  }
});

test('nobody looks at the field any more: the bar says that no answer came', async () => {
  await show(form());
  await waitingFor('改一下');
  app.render(null);
  await settle();
  await pass(ANSWER_LIMIT_MS);
  assert.equal(useOfficeStore.getState().errorBanner, '没等到回音，还不知道「改一下」有没有送到');
  await show(form());
  assert.deepEqual(state(), ['改一下', false]);
  assert.match(tid(`${ID}-unsure`).textContent, UNSURE);
});

test('sent again, and the first time is answered after all while the second is on its way: it arrived, once', async () => {
  taken = 0;
  await show(form());
  for (const second of ['done', TOO_LATE, { status: 409, body: { error: '成员已经结束', code: 'THREAD_ENDED' } }, 'broken'] as Reply[]) {
    sent = [];
    const before = taken;
    await waitingFor('改一下');
    await pass(ANSWER_LIMIT_MS);
    await user.mouse(tid(`${ID}-again`));
    assert.deepEqual([sent.length, ...state()], [2, '改一下', true]);
    await answer(0, 'done');
    assert.deepEqual([...state(), taken - before], ['', false, 1], 'done with, whatever comes of the second');
    await user.write(field(), '新写的');
    await answer(0, second);
    assert.deepEqual([...state(), taken - before], ['新写的', false, 1]);
    for (const about of ['error', 'late', 'unsure', 'arrived']) none(`${ID}-${about}`, `${about}: ${JSON.stringify(second)}`);
    await pass(10 * ANSWER_LIMIT_MS);
    none(`${ID}-unsure`, 'its clock was stopped');
  }
});

test('sent again, and the first time is refused while the second is on its way: only the second tells', async () => {
  await show(form());
  await waitingFor('改一下');
  await pass(ANSWER_LIMIT_MS);
  await user.mouse(tid(`${ID}-again`));
  await answer(0, TOO_LATE);
  assert.deepEqual(state(), ['改一下', true]);
  none(`${ID}-late`);
  await answer(0, TOO_LATE);
  assert.match(tid(`${ID}-error`).textContent, /10 秒内没轮到这条，没有送这一次不会再补送，要送到就再发一次。写的内容还在。$/);
  // Given up by the kernel: Enter sends it, still under its number.
  const [number] = numbers();
  sent = [];
  field().focus();
  await user.tap('Enter');
  assert.deepEqual(numbers(), [number]);
});

test('sent again and refused, with the first time still open: nobody is told that it did not arrive', async () => {
  await show(form());
  await waitingFor('改一下');
  await pass(ANSWER_LIMIT_MS);
  await user.mouse(tid(`${ID}-again`));
  await answer(1, { status: 409, body: { error: '成员已经结束，这条没有送到', code: 'THREAD_ENDED' } });
  assert.match(tid(`${ID}-error`).textContent, /^这一次没有送（成员当时已经结束）；更早那次还不知道「改一下」有没有送到需要接着做的话.*写的内容还在。再发一次$/);
  // Enter does not send it: it may be there.
  field().focus();
  await user.tap('Enter');
  assert.equal(sent.length, 2);
  tid(`${ID}-error`);
  await answer(0, 'done');
  assert.deepEqual(state(), ['', false]);
  none(`${ID}-error`);
  assert.match(tid(`${ID}-arrived`).textContent, /「改一下」已经交到成员手里/);
});

const ENDED = { status: 409, body: { error: '成员已经结束，这条没有送到', code: 'THREAD_ENDED' } };
const UNCONFIRMED = { status: 409, body: { error: '成员随即结束了', code: 'THREAD_INPUT_UNCONFIRMED' } };
const PENDING = { status: 409, body: { error: '前面还有一条正在写', code: 'THREAD_INPUT_PENDING' } };
const WRITING = { status: 409, body: { error: '成员还没有把这条收下，写入还没结束', code: 'THREAD_INPUT_WRITING' } };
/** The run of the member that is at work, as the kernel tells the page. */
const atWork = async (memberRun?: string) => { useOfficeStore.setState({ threads: [{ id: 't1', memberRun }] }); await turn(); };
const runs = () => sent.map((s) => JSON.parse(s.slice(s.indexOf('{'))).memberRun as string);
const bar = () => useOfficeStore.getState().errorBanner ?? '';
const closed = async () => { app.render(null); await settle(); useOfficeStore.setState({ errorBanner: null, errorDetail: null }); };

test('the form is closed: the bar goes by everything that is known, too', async () => {
  const lost = async () => { await show(form()); await waitingFor('改一下'); await pass(ANSWER_LIMIT_MS); await user.mouse(tid(`${ID}-again`)); await closed(); };
  // What the acceptor saw: the first time arrived, its answer was lost, and the member has ended by the second.
  await lost();
  await answer(1, ENDED);
  assert.equal(bar(), '这一次没有送（成员当时已经结束）；更早那次还不知道「改一下」有没有送到');
  await answer(0, 'done');
  assert.match(bar(), /^刚才那条「改一下」已经交到成员手里了/, 'known in the end');
  // The second one is refused only after its own wait was over.
  await lost();
  await pass(ANSWER_LIMIT_MS);
  await answer(1, ENDED);
  assert.equal(bar(), '这一次没有送（成员当时已经结束）；更早那次还不知道「改一下」有没有送到');
  await answer(0, ENDED);
  assert.match(bar(), /^刚才那条「改一下」没有送到。/, 'both were refused');
  // It arrives with the second: what the bar said before is taken back.
  await lost();
  await answer(1, 'done');
  assert.match(bar(), /^刚才那条「改一下」已经交到成员手里了/);
  await answer(0, 'done');
});

test('it arrived, but at the member as it ran before: that is said, and the words may go out as a new line', async () => {
  taken = 0;
  await atWork('r1');
  await show(form());
  await waitingFor('改一下');
  await pass(ANSWER_LIMIT_MS);
  await user.mouse(tid(`${ID}-again`));
  await atWork('r2');
  assert.match(tid(`${ID}-status`).textContent, /正在发送|还在等/);
  await answer(1, 'done');
  assert.deepEqual([...state(), taken], ['改一下', false, 0], 'the words stay');
  assert.match(tid(`${ID}-arrived`).textContent, /^「改一下」在成员之前一次运行时已经送到；从这个页面还没有发到现在这次运行，别处有没有发过这里看不到；要发给它，可以作为新的一句发送。/);
  assert.match(tid(`${ID}-status`).textContent, /之前一次运行时已经送到/, 'read out too');
  none(`${ID}-again`);
  await user.mouse(tid(`${ID}-anew`));
  assert.equal(sent.length, 3);
  assert.notEqual(numbers()[2], numbers()[1], 'a line of its own');
  assert.deepEqual(runs(), ['r1', 'r1', 'r2'], 'each number for its run');
  // Refused, that is all that is said about this time; the other time is still what it was.
  await answer(1, ENDED);
  assert.match(tid(`${ID}-error`).textContent, /^「改一下」在成员之前一次运行时已经送到了；后来这次没有送（成员当时已经结束）/);
  field().focus();
  await user.tap('Enter');
  assert.equal(numbers()[3], numbers()[2], 'nothing came of that number: it is still the one of the new line');
  await answer(1, 'done');
  assert.deepEqual([...state(), taken], ['', false, 1]);
});

test('the run that got it is known to be over: an older answer that comes after that does not say otherwise', async () => {
  await atWork('r1');
  await show(form());
  await waitingFor('改一下');
  await pass(ANSWER_LIMIT_MS);
  await user.mouse(tid(`${ID}-again`));
  await atWork('r2');
  await answer(1, 'done');
  await answer(0, 'done');
  assert.match(tid(`${ID}-arrived`).textContent, /^「改一下」在成员之前一次运行时已经送到/);
  assert.deepEqual(state(), ['改一下', false]);
  tid(`${ID}-anew`);
});

// What the acceptor saw: two answers under one number, the older one first; the field was told 「不用重发」.
test('both times are answered late, after the member was given another run: neither says that it has the line now', async () => {
  for (const waiting of [false, true]) {
    await atWork('r1');
    await show(form());
    await waitingFor('改一下');
    await pass(ANSWER_LIMIT_MS);
    await user.mouse(tid(`${ID}-again`));
    if (!waiting) await pass(ANSWER_LIMIT_MS);
    await atWork('r2');
    for (let nth = 0; nth < 2; nth++) {
      await answer(0, 'done');
      assert.match(tid(`${ID}-arrived`).textContent, /^「改一下」在成员之前一次运行时已经送到；从这个页面还没有发到现在这次运行，/);
      assert.deepEqual(state(), ['改一下', false]);
    }
    tid(`${ID}-anew`);
    await closed();
    useInjectionDrafts.setState(useInjectionDrafts.getInitialState(), true);
    forgetRuns();
  }
});

test('the same words go to the run at work from the other place: what is shown here changes with it', async () => {
  const quick = () => h(ThreadInjection, { threadId: 't1', place: 'quick', placeholder: '', className: '', inputClassName: '', buttonClassName: '' });
  await atWork('r1');
  await show(h('div', null, form(), quick()));
  await waitingFor('改一下');
  await pass(ANSWER_LIMIT_MS);
  await atWork('r2');
  await answer(0, 'done');
  assert.match(tid(`${ID}-arrived`).textContent, /从这个页面还没有发到现在这次运行，/);
  useInjectionDrafts.setState({ 'quick:t1': { ...useInjectionDrafts.getState()['intervene:t1'], text: '改一下', note: null, earlier: null, lines: [], went: [] } });
  await turn();
  await user.mouse(tid('terminal-quick-inject-submit'));
  assert.deepEqual(runs(), ['r1', 'r2']);
  assert.match(tid(`${ID}-arrived`).textContent, /^「改一下」在成员之前一次运行时已经送到，后来也往现在这次运行发过；/);
  assert.match(tid(`${ID}-status`).textContent, /后来也往现在这次运行发过/, 'read out too');
  await answer(0, 'done');
  assert.match(tid(`${ID}-arrived`).textContent, /后来也往现在这次运行发过；/);
});

test('the same words went to the same run from the other place: here it is not said any more that they do not come twice', async () => {
  const quick = () => h(ThreadInjection, { threadId: 't1', place: 'quick', placeholder: '', className: '', inputClassName: '', buttonClassName: '' });
  await atWork('r1');
  await show(h('div', null, form(), quick()));
  await waitingFor('改一下');
  await pass(ANSWER_LIMIT_MS);
  assert.match(tid(`${ID}-unsure`).textContent, UNSURE);
  await user.write(tid('terminal-quick-inject-input'), '改一下');
  await user.mouse(tid('terminal-quick-inject-submit'));
  const both = /^没等到回音，还不知道「改一下」有没有送到这句话从这个页面往同一次运行分开发过几遍；再发一次，成员可能收到不止一遍。/;
  assert.match(tid(`${ID}-unsure`).textContent, both, 'as soon as it is on its way there');
  await answer(1, 'done');
  assert.match(tid(`${ID}-unsure`).textContent, both);
  // The user may still want that, and only by the button.
  tid(`${ID}-input`).focus();
  await user.tap('Enter');
  assert.equal(sent.length, 2);
  await user.mouse(tid(`${ID}-again`));
  assert.deepEqual([sent.length, numbers()[2]], [3, numbers()[0]]);
});

test('what was refused at the other place is not counted: here it is still safe to send again', async () => {
  const quick = () => h(ThreadInjection, { threadId: 't1', place: 'quick', placeholder: '', className: '', inputClassName: '', buttonClassName: '' });
  await atWork('r1');
  await show(h('div', null, form(), quick()));
  await waitingFor('改一下');
  await pass(ANSWER_LIMIT_MS);
  await user.write(tid('terminal-quick-inject-input'), '改一下');
  await user.mouse(tid('terminal-quick-inject-submit'));
  await answer(1, TOO_LATE);
  assert.match(tid(`${ID}-unsure`).textContent, UNSURE);
});

test('it was there, and then the member got another run: what is said changes with it, and the line can go to that one', async () => {
  await atWork('r1');
  await show(form());
  await waitingFor('改一下');
  await pass(ANSWER_LIMIT_MS);
  await answer(0, 'done');
  assert.match(tid(`${ID}-arrived`).textContent, /^刚才那条「改一下」已经交到成员手里了，不用重发。/);
  assert.deepEqual(state(), ['', false]);
  await atWork('r2');
  assert.match(tid(`${ID}-arrived`).textContent, /^「改一下」在成员之前一次运行时已经送到；从这个页面还没有发到现在这次运行，/);
  await user.mouse(tid(`${ID}-anew`));
  assert.deepEqual([runs(), new Set(numbers()).size, ...state()], [['r1', 'r2'], 2, '改一下', true]);
  await answer(0, 'done');
  assert.deepEqual(state(), ['', false]);
});

test('another run is at work and the page has not heard of it: nothing was typed, it says so and knows the run from then on', async () => {
  const CHANGED = { status: 409, body: { error: '成员已经换了一次运行，这一次没有打字', code: 'THREAD_RUN_CHANGED', memberRun: 'r2' } };
  await atWork('r1');
  await show(form());
  await waitingFor('改一下');
  await pass(ANSWER_LIMIT_MS);
  await user.mouse(tid(`${ID}-again`));
  await answer(1, CHANGED);
  assert.match(tid(`${ID}-error`).textContent, /^这一次没有送（成员已经换了一次运行（或程序重启过））；更早那次还不知道「改一下」有没有送到要发给现在这次运行，请点「作为新的一句发送」。写的内容还在。作为新的一句发送$/);
  field().focus();
  await user.tap('Enter');
  assert.equal(sent.length, 2, 'Enter does not send what may be at the run before');
  await user.mouse(tid(`${ID}-anew`));
  assert.deepEqual(runs(), ['r1', 'r1', 'r2']);
  await answer(1, 'done');
  assert.deepEqual(state(), ['', false]);
});

// What the acceptor saw: sent anew, typed, and the answer lost; asked for again it went out under a third number.
test('sent anew, and nobody knows whether that arrived: again is under the number of that line, and Enter does not send it', async () => {
  taken = 0;
  await atWork('r1');
  await show(form());
  await waitingFor('改一下');
  await pass(ANSWER_LIMIT_MS);
  await user.mouse(tid(`${ID}-again`));
  await atWork('r2');
  await answer(1, 'done');
  // Not by Enter either: that would be a new line that nobody asked for.
  field().focus();
  await user.tap('Enter');
  await user.mouse(tid(`${ID}-submit`));
  assert.equal(sent.length, 2);
  await user.mouse(tid(`${ID}-anew`));
  await pass(ANSWER_LIMIT_MS);
  assert.match(tid(`${ID}-unsure`).textContent, /^「改一下」在成员之前一次运行时已经送到了；后来这次没等到回音，还不知道有没有送到可以放心原样再发一次：后来这次要是其实已经送到，成员也不会因此多收到一遍。/);
  await user.write(field(), '改一下 ');
  await user.tap('Enter');
  assert.equal(sent.length, 3);
  // Other words in between: it is not forgotten.
  await waitingFor('先写测试');
  await answer(2, 'done');
  await user.write(field(), '改一下');
  await user.tap('Enter');
  assert.equal(sent.length, 4);
  await user.mouse(tid(`${ID}-again`));
  assert.deepEqual([numbers().length, numbers()[4]], [5, numbers()[2]]);
  await answer(2, 'done');
  assert.deepEqual([...state(), taken], ['', false, 2]);
});

test('nobody can be sure whether the member read it before it ended: asked again under its number that stays so, a new line is offered', async () => {
  await show(form());
  await waitingFor('改一下');
  await answer(0, UNCONFIRMED);
  assert.match(tid(`${ID}-unsure`).textContent, /^成员随即结束了，不确定有没有读到「改一下」想让它现在再收到，可以作为新的一句重新发送；要是那次其实读到了，就是第二遍。/);
  none(`${ID}-again`);
  await user.mouse(tid(`${ID}-anew`));
  assert.notEqual(numbers()[1], numbers()[0]);
  await answer(0, ENDED);
  assert.match(tid(`${ID}-error`).textContent, /^这一次没有送（成员当时已经结束）；更早那次还不知道「改一下」有没有送到/);
});

test('behind a line that is still being written: nothing was typed for this one, and nobody knows', async () => {
  await show(form());
  await waitingFor('改一下');
  await answer(0, PENDING);
  assert.match(tid(`${ID}-unsure`).textContent, /^当时前面还有一条没写完，这一次没有打字，还不知道「改一下」有没有送到可以放心原样再发一次/);
  await user.mouse(tid(`${ID}-again`));
  assert.equal(numbers()[1], numbers()[0]);
  await answer(0, 'done');
  assert.deepEqual(state(), ['', false]);
});

test('the member does not take the line: it is still being written, nobody knows, and again is under its number', async () => {
  await show(form());
  await waitingFor('改一下');
  await answer(0, WRITING);
  const said = '成员没能及时把这一句收完，当时还在往它那边写，还不知道「改一下」有没有送到';
  assert.ok(tid(`${ID}-unsure`).textContent.startsWith(`${said}可以放心原样再发一次`), tid(`${ID}-unsure`).textContent);
  await user.tap('Enter');
  assert.equal(numbers().length, 1);
  await user.mouse(tid(`${ID}-again`));
  assert.equal(numbers()[1], numbers()[0]);
  // The form is closed: the bar says the same.
  await closed();
  await answer(0, WRITING);
  assert.equal(bar(), said);
});

/** What the kernel tells every page once a write is over that it could only call open. */
const settledAs = async (inputId: string, outcome: string, more: object = {}) => {
  useOfficeStore.getState().handleWsEvent({ type: 'THREAD_INPUT_SETTLED', sessionId: 's1', threadId: 't1', inputId, outcome, ...more } as never);
  await turn();
};

test('the line before it came to its end: what is said of the one that waited behind it is still true', async () => {
  await show(form());
  await waitingFor('第一句');
  await answer(0, WRITING);
  await user.write(field(), '第二句');
  await user.tap('Enter');
  await answer(0, PENDING);
  for (const outcome of ['handed-over', 'not-typed']) {
    await settledAs(numbers()[0], outcome);
    const said = tid(`${ID}-unsure`).textContent;
    assert.match(said, /当时前面还有一条没写完，这一次没有打字，还不知道「第二句」有没有送到/);
    assert.doesNotMatch(said.replaceAll('当时前面还有', ''), /还有一条|还在|正在/);
  }
  assert.equal(numbers().length, 2, 'nothing was sent for it');
});

test('the write that went on is over: the words about it go, in the form and in the bar, without a second try', async () => {
  await atWork('r1');
  await show(form());
  // It is there after all, told before or after the answer that did not know.
  for (const first of [false, true]) {
    await waitingFor('改一下');
    if (first) { await settledAs(numbers().at(-1)!, 'handed-over'); assert.deepEqual(state(), ['', false]); }
    await answer(0, WRITING);
    if (!first) {
      assert.match(tid(`${ID}-unsure`).textContent, /还不知道「改一下」有没有送到/);
      // About a line of another page: nothing of ours.
      await settledAs('of-another-page', 'handed-over');
      assert.match(tid(`${ID}-unsure`).textContent, /还不知道「改一下」有没有送到/);
      await settledAs(numbers().at(-1)!, 'handed-over');
    }
    none(`${ID}-unsure`);
    none(`${ID}-again`);
    assert.deepEqual(state(), ['', false]);
  }
  assert.equal(numbers().length, 2, 'nothing was sent for it');
  // The member was ended meanwhile, or its input closed: said so, and no longer that it is being written.
  for (const [words, outcome, code, said] of [['改一下', 'unconfirmed', 'THREAD_INPUT_UNCONFIRMED', /成员随即结束了，不确定有没有读到「改一下」/], ['先写测试', 'not-typed', 'THREAD_NOT_RECEIVING', /「先写测试」没有送到/]] as const) {
    await waitingFor(words);
    await answer(0, WRITING);
    await settledAs(numbers().at(-1)!, outcome, { code, error: '成员的输入通道已经关闭' });
    const all = document.body.textContent;
    assert.match(all, said, outcome);
    assert.doesNotMatch(all, /还在往它那边写|还不知道/, outcome);
    assert.deepEqual(state(), [words, false], 'the words stay');
  }
  // The form is closed: the bar takes it back too.
  await waitingFor('换一句');
  await closed();
  await answer(0, WRITING);
  assert.match(bar(), /还不知道「换一句」有没有送到/);
  await settledAs(numbers().at(-1)!, 'handed-over');
  assert.match(bar(), /「换一句」已经交到成员手里了/);
});

test('other words were sent instead, and the first line arrived too: that is said, whichever is answered first', async () => {
  const BOTH = /^上一句「改一下」其实也送到了，它和后来发的那句都在成员手里。/;
  for (const first of [0, 1]) {
    taken = 0;
    sent = [];
    await show(form());
    await waitingFor('改一下');
    await pass(ANSWER_LIMIT_MS);
    await waitingFor('换一句');
    assert.notEqual(numbers().at(-1), numbers().at(-2), 'another line');
    await answer(first, 'done');
    await answer(0, 'done');
    assert.deepEqual(state(), ['', false]);
    assert.match(tid(`${ID}-arrived`).textContent, BOTH);
    assert.match(tid(`${ID}-status`).textContent, BOTH, 'read out too');
    // A form that closes once its line was taken stays open to say it.
    assert.equal(taken, first === 0 ? 0 : 1);
    await user.mouse(document.querySelector(`[data-testid="${ID}-note-dismiss"]`) ?? tid(`${ID}-earlier-dismiss`));
    none(`${ID}-arrived`);
  }
  // The form is gone by then: the bar says it.
  await waitingFor('改一下');
  await pass(ANSWER_LIMIT_MS);
  await waitingFor('换一句');
  await answer(1, 'done');
  app.render(null);
  await settle();
  await answer(0, 'done');
  assert.match(useOfficeStore.getState().errorBanner ?? '', BOTH);
});

test('the time is up while the focus is on 「取消等待」: the button goes, the focus is in the field', async () => {
  await show(form());
  await waitingFor('改一下');
  await pass(SLOW_AFTER_MS);
  tid(`${ID}-stop`).focus();
  focused(tid(`${ID}-stop`), 'before');
  await pass(ANSWER_LIMIT_MS);
  none(`${ID}-stop`);
  focused(field(), 'after');
});

// ---- (2) 「展开详情」
test('「展开详情」 stands in one place of the source, and only where the original text can be unfolded', () => {
  const files: string[] = [];
  const walk = (dir: string) => { for (const e of readdirSync(dir, { withFileTypes: true })) if (e.isDirectory()) walk(join(dir, e.name)); else if (/\.tsx?$/.test(e.name)) files.push(join(dir, e.name)); };
  walk(join(root, 'src'));
  const name = (file: string) => file.slice(root.length).replaceAll('\\', '/');
  const code = new Map(files.map((f) => [name(f), readFileSync(f, 'utf8')]));
  const at = (words: string) => [...code].filter(([, text]) => text.includes(words)).map(([f]) => f).sort();
  assert.deepEqual(at('展开详情'), ['src/api/errors.ts']);
  assert.equal(code.get('src/api/errors.ts')!.split('展开详情').length, 2, 'once');
  assert.deepEqual(at('REPORT_HINT'), ['src/api/errors.ts', 'src/components/ErrorBanner.tsx', 'src/components/FormFailure.tsx']);
  // Whoever says a failure of ours in FormFailure hands the failure on, so that it can be unfolded.
  for (const [file, text] of code) for (const [tag] of text.matchAll(/<FormFailure\b[^]*?(?:\/>|>\n)/g)) {
    if (/kind="changed" testId="(member-profile-conflict|world-name-conflict)"/.test(tag) || /testId="routing-/.test(tag)) continue;
    assert.match(tag, /\bdetail=\{/, `${file}: ${tag}`);
  }
});

/** After a 500: asks for the original text, shows it and copies it, and none of that sends a form. */
async function unfolds(place: string) {
  assert.equal(document.body.textContent.includes(REPORT_HINT), true, `${place} asks for it`);
  none('failure-detail');
  const before = sent.length;
  await user.mouse(tid('failure-detail-toggle'));
  assert.match(tid('failure-detail').textContent, /HTTP 500/, place);
  copied = '';
  await user.mouse(tid('failure-detail-copy'));
  assert.match(copied, /失败：[^]*HTTP 500/, place);
  assert.equal(tid('failure-detail-copy').textContent, '已复制');
  await user.mouse(tid('failure-detail-toggle'));
  none('failure-detail');
  assert.equal(sent.length, before, `${place}: nothing was sent`);
}
const settings = (tab: string) => { useOfficeStore.setState({ settingsModalOpen: true, settingsTab: tab, skills: [skill], providers: [provider], customAgents: [member] }); return h(SettingsModal); };
const drawer = () => { useOfficeStore.setState({ historyDrawerOpen: true, sessions: [session], memories: [memory] }); return h(HistoryDrawer); };
async function worldReady() {
  useWorldStore.getState().reset();
  setWorldAdapter({ ...createHttpWorldAdapter(fetch), subscribe: world.subscribe });
  await useWorldStore.getState().load();
}

test('every form that is refused with a 500 can show and copy the original text', async () => {
  await worldReady();
  const enter = async (placeholder: string, text: string) => { const el = get(`[placeholder="${placeholder}"]`); await user.write(el, text); return el; };
  const places: [string, () => React.ReactElement, () => Promise<unknown>][] = [
    ['新建会话', drawer, async () => { await enter('输入新会话名称（可选）', '新的'); await user.tap('Enter'); }],
    ['记忆', drawer, async () => { await user.mouse(button('新增')); await enter('输入跨会话长期有效的规范、偏好或避坑经验...', '写'); await user.mouse(button('保存')); }],
    ['技能', () => settings('skills'), async () => { await user.mouse(button('编辑规范库')); await enter('例如：架构规范 / 单测验收', '新规范'); await user.tap('Enter'); }],
    ['服务商', () => settings('providers'), async () => { await user.mouse(button('自定义添加')); await enter('例如：DeepSeek / OpenRouter', '新的一家'); await user.tap('Enter'); }],
    ['虚拟成员', () => settings('providers'), async () => { await user.mouse(button('新建成员')); await enter('例如：架构审查官', '甲'); await enter('architect', 'jia'); await user.tap('Enter'); }],
    ['办公室名字', () => h(WorldSettingsTab), async () => { await user.write(tid('world-name-input'), '新名字'); await user.tap('Enter'); }],
    ['成员资料', () => h(MemberProfilePanel, { agentId: 'a', onClose() {} }), async () => { await user.write(tid('profile-catchphrase'), '稳了'); await user.tap('Enter'); }],
    ['小习惯', () => h(HabitEditor, { memberId: 'a' }), async () => { await user.mouse(tid('habit-edit')); await user.write(tid('habit-text'), '爱喝茶'); await user.tap('Enter'); }],
    ['注入', form, async () => { await user.write(field(), '改一下'); await user.tap('Enter'); }],
  ];
  for (const [place, page, act] of places) {
    await show(page());
    reply = { status: 500 };
    await act();
    await settle();
    await unfolds(place);
    reply = 'done';
  }
  // The organisation has a kernel of its own.
  const org = createFakeOrg({ mode: 'demo' });
  useOrgStore.getState().reset();
  setOrgAdapter(createHttpOrgAdapter((path: string, init: RequestInit = {}) => ((init.method ?? 'GET') === 'GET' ? org.fetch(path, init) : fetch(path, init)), true));
  await show(h(OrgSettingsTab));
  reply = { status: 500 };
  await user.write(tid('org-department-name'), '测试部');
  await user.tap('Enter');
  tid('org-save').focus();
  await user.tap('Enter');
  await settle();
  focused(tid('org-save'), 'the button keeps the focus');
  assert.equal(tid('org-save').hasAttribute('disabled'), false);
  await unfolds('组织架构');
  // And the bar under the top bar.
  const failure = describeFailure('stopAll', kernelHttpError(500, { error: 'boom' }, ''));
  useOfficeStore.setState({ errorBanner: failure.headline, errorDetail: failure });
  await show(h(ErrorBanner));
  assert.match(tid('error-banner-hint').textContent, /展开详情/);
  await user.mouse(tid('error-banner-toggle'));
  assert.match(tid('error-banner-detail').textContent, /HTTP 500/);
});

// ---- (3) done at a press, without a form
interface Press { name: string; page: () => React.ReactElement; before?: () => Promise<unknown>; at: () => PageElement; what: RegExp; kept: RegExp; act?: () => Promise<unknown>; guarded?: boolean }
const label = (words: string) => () => get(`[aria-label="${words}"]`);
const editSkills = () => user.mouse(button('编辑规范库'));
const pickFile = async () => {
  const input = get('[type="file"]');
  const props = Object.entries(input).find(([key]) => key.startsWith('__reactProps'))![1] as { onChange(e: object): void };
  props.onChange({ target: { files: [new File(['# 规范'], 'b.md')], value: '' } });
  await settle();
};
const PRESSES: Press[] = [
  { name: '删除服务商', page: () => settings('providers'), at: label('删除服务商 某家'), what: /^删除服务商/, kept: /这个服务商还在/, guarded: true },
  { name: '删除虚拟成员', page: () => settings('providers'), at: label('删除成员 审查官'), what: /^删除虚拟成员/, kept: /这位成员还在/, guarded: true },
  { name: '导入技能', page: () => settings('skills'), before: editSkills, at: () => button('导入'), what: /^导入技能/, kept: /没有导入任何技能/, act: pickFile, guarded: true },
  { name: '删除技能', page: () => settings('skills'), before: editSkills, at: () => button('删除技能'), what: /^删除技能/, kept: /这个技能还在/, guarded: true },
  { name: '禁用技能', page: () => settings('skills'), before: editSkills, at: label('禁用技能 规范'), what: /^开关技能/, kept: /还是启用的/ },
  { name: '删除记忆', page: drawer, at: label('移除该记忆条目'), what: /^删除记忆/, kept: /这条记忆还在/, guarded: true },
  { name: '置顶记忆', page: drawer, at: label('置顶记忆'), what: /^改置顶/, kept: /还是原来的样子/ },
  { name: '压缩检查点', page: drawer, at: () => button('压缩检查点'), what: /^整理对话要点/, kept: /原来的摘要没有变/ },
  { name: '清空派工记录', page: () => h(DispatchLogsTab), at: () => button('清空记录'), what: /^清空派工记录/, kept: /记录都还在/, guarded: true },
  { name: '导入中转', page: () => h(LocalRelaysTab), at: () => tid('relay-import-btn-r1'), what: /^导入本地中转/, kept: /都没有变/, guarded: true },
  { name: '指派模型', page: () => h(LocalRelaysTab), at: () => button('指派给 codex'), what: /^改接入方式/, kept: /还是原来的接入方式/ },
];
for (const p of PRESSES) test(`${p.name}: refused, it says so beside the button, and the focus stays on it`, async () => {
  for (const status of [500, 409, 404, 'broken'] as const) {
    await show(p.page());
    await p.before?.();
    if (p.guarded) await advanceGuard(600);
    reply = status === 'broken' ? 'broken' : { status };
    held = [];
    if (p.guarded) {
      window.dispatchEvent(new PageEvent('keydown', { key: 'Tab' }));
      p.at().focus();
      p.at().dispatchEvent(new PageEvent('focusin'));
      await advanceGuard(600);
    } else {
      p.at().focus();
    }
    if (p.act) await p.act(); else { await user.tap('Enter'); await user.tap('Enter'); }
    assert.equal(sent.length, 1, `${status}: once, ${sent.join('\n')}`);
    held.splice(0).forEach((go) => go(reply));
    held = null;
    await settle();
    if (p.guarded) await advanceGuard(600);
    const told = tid('refusal');
    assert.equal(told.getAttribute('role'), 'alert');
    assert.equal(told.querySelectorAll('svg').length, 1, 'and with a sign');
    assert.equal(scrolledTo.at(-1) === told, true, 'moved into sight');
    assert.match(told.textContent, p.what);
    if (status === 'broken') {
      assert.doesNotMatch(told.textContent, /失败|还在|没有变/, 'nobody knows');
      assert.match(told.textContent, /没有等到结果.*可能已经做完了/);
    } else {
      assert.match(told.textContent, /失败：.+[。]/);
      if (status === 404) assert.doesNotMatch(told.textContent, p.kept, 'it is not there any more');
      else assert.match(told.textContent, p.kept);
    }
    focused(p.at(), 'the focus stays');
    assert.equal(p.at().hasAttribute('disabled'), false);
    assert.equal(useOfficeStore.getState().errorBanner, null, 'said once');
    // Done after all, the notice goes away.
    if (status !== 500 || p.act) continue;
    reply = 'done';
    if (p.guarded) await advanceGuard(600);
    await user.tap('Enter');
    await settle();
    none('refusal');
  }
});

test('what was deleted is not reported as still there because the list could not be read again', async () => {
  await show(settings('providers'));
  listsFail = true;
  await advanceGuard(600);
  const delProv = label('删除服务商 某家')();
  window.dispatchEvent(new PageEvent('keydown', { key: 'Tab' }));
  delProv.focus();
  delProv.dispatchEvent(new PageEvent('focusin'));
  await advanceGuard(600);
  await user.tap('Enter');
  await settle();
  none('refusal');
  assert.deepEqual(useOfficeStore.getState().providers, []);
  const delMem = label('删除成员 审查官')();
  window.dispatchEvent(new PageEvent('keydown', { key: 'Tab' }));
  delMem.focus();
  delMem.dispatchEvent(new PageEvent('focusin'));
  await advanceGuard(600);
  await user.tap('Enter');
  await settle();
  none('refusal');
  assert.deepEqual(useOfficeStore.getState().customAgents, []);
});

test('a provider that was not deleted keeps its open form', async () => {
  await show(settings('providers'));
  await user.mouse(label('编辑服务商 某家')());
  const name = () => get('[placeholder="例如：DeepSeek / OpenRouter"]');
  await user.write(name(), '改到一半');
  reply = { status: 409 };
  await advanceGuard(600);
  const delProv = label('删除服务商 某家')();
  window.dispatchEvent(new PageEvent('keydown', { key: 'Tab' }));
  delProv.focus();
  delProv.dispatchEvent(new PageEvent('focusin'));
  await advanceGuard(600);
  await user.tap('Enter');
  await settle();
  assert.equal(name().value, '改到一半');
});

test('「新建对话」 asked for again before the first one is there makes one conversation', async () => {
  await settle();
  const { createSession } = useOfficeStore.getState();
  sent = [];
  held = [];
  const first = createSession();
  await createSession();
  await turn();
  assert.equal(sent.length, 1);
  held.splice(0).forEach((go) => go({ status: 500 }));
  held = null;
  await first;
  // An answer of any kind ends it, and one that names its own project never waits for another.
  await createSession();
  assert.equal(sent.length, 2);
  held = [];
  const third = createSession();
  const own = createSession({ workspacePath: '/other' });
  await turn();
  assert.equal(sent.length, 4);
  held.splice(0).forEach((go) => go('done'));
  held = null;
  await Promise.all([third, own]);
});
