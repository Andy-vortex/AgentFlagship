// Block PZ1: a button says what happened. A member is called paused when the kernel says so, never because the button was
// pressed; what the kernel did not do is said beside the button. 「复制本机路径」 says 「已复制」 only once it is in the
// clipboard. A routing rehearsal the kernel did not answer is not passed off as its answer. Real components on the small
// page of fixtures/miniPage.ts; the kernel is a stand-in for fetch.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, afterEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import { User, openMiniPage, type PageElement } from './fixtures/miniPage.ts';
import { installFakeClock } from './fixtures/fakeClock.ts';

import type { MemberTone } from '../src/utils/memberState.ts';
import type { ShownStatus } from '../src/utils/shownStatus.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true, writable: true, value: { getItem: () => null, setItem() {}, removeItem() {}, clear() {} },
});
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
  ssr: { noExternal: [/^@xterm\//] },
  plugins: [{
    name: 'no-terminal', enforce: 'pre',
    resolveId: (id: string) => (id.startsWith('@xterm/') ? '\0no-terminal' : undefined),
    load: (id: string) => (id === '\0no-terminal' ? 'const none = () => new Proxy(() => none(), { get: (_, key) => (key === Symbol.toPrimitive ? () => 0 : none()) }); export class Terminal { constructor() { return none(); } } export class FitAddon { constructor() { return none(); } }' : undefined),
  }],
});
const load = (path: string) => vite.ssrLoadModule(path);
const { PROTOCOL_VERSION } = await vite.ssrLoadModule('@agent-office/shared');
const { useOfficeStore } = await load('/src/store/useOfficeStore.ts');
const { window, document } = openMiniPage();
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
Object.assign(window, { setInterval, clearInterval, setTimeout, clearTimeout });
const clock = installFakeClock(1_000_000, { intervals: true, syncWindowTimers: true });
const settle = () => clock.flush();
Object.assign(document.documentElement, { dataset: {}, classList: { toggle() {}, add() {}, remove() {}, contains: () => false } });
class Observer { observe() {} unobserve() {} disconnect() {} }
Object.assign(globalThis, { ResizeObserver: Observer, MutationObserver: Observer, IntersectionObserver: Observer });
let clipboard: { writeText: (text: string) => Promise<void> } | undefined;
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { userAgent: 'node', platform: 'node', language: 'zh-CN', get clipboard() { return clipboard; } } });
/** What the page selected for the user, by its test id. */
let selected: string[] = [];
Object.assign(window, { getSelection: () => ({ selectAllChildren: (el: PageElement) => { selected.push(el.getAttribute('data-testid') ?? ''); } }) });
const { createRoot } = await import('react-dom/client');
await load('/src/components/heldKeys.ts');
const { setKernelSession } = await load('/src/api/session.ts');
setKernelSession('A'.repeat(43));
const { InspectorPane } = await load('/src/components/InspectorPane.tsx');
const { AttachmentPreviewModal } = await load('/src/components/AttachmentPreviewModal.tsx');
const { RoutingPolicyTab } = await load('/src/components/RoutingPolicyTab.tsx');
const { DeliveryCard } = await load('/src/components/DeliveryBoard.tsx');
const { getThreadStatusMeta } = await load('/src/utils/format.ts');
const { threadNow } = await load('/src/utils/memberState.ts');

type Reply = { status: number; body: unknown } | 'broken';
let reply: Reply = { status: 200, body: {} };
let held: (() => void)[] | null = null;
let sent: string[] = [];
let simulated: unknown;
let scanFails = false;
/** Instead of the usual answer about usage and the pool. */
let listed: { status: number; body: unknown } | null = null;
Object.assign(globalThis, {
  fetch: async (path: string, init: RequestInit = {}) => {
    const answer = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } });
    if (path.startsWith('/api/routing-policy/simulate') && reply === 'broken') throw new TypeError('Failed to fetch');
    if (path.startsWith('/api/routing-policy/simulate')) return answer(simulated);
    if (listed && (path === '/api/routing-policy' || path.includes('quota'))) return answer(listed.body, listed.status);
    if (scanFails && (path === '/api/agents' || path.includes('/scan'))) return answer({ error: 'boom' }, 500);
    if (path === '/api/agents' || path.includes('/scan')) return answer({ agents: [], cliStore: [] });
    if (path.startsWith('/api/routing-policy')) return answer({ policy: useOfficeStore.getState().routingPolicy, pool: useOfficeStore.getState().routingPool, logs: [] });
    if (path.includes('skills')) return answer({ skills: [] });
    if (path.startsWith('/api/workspace-commands')) return answer({ requests: [] });
    if (path === '/api/health') return answer({ ok: true, protocolVersion: PROTOCOL_VERSION });
    if (!path.includes('/intervene')) return answer({});
    sent.push(String(init.body));
    if (held) await new Promise<void>((go) => held!.push(go));
    if (reply === 'broken') throw new TypeError('Failed to fetch');
    return answer(reply.body, reply.status);
  },
});

const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
const turn = async () => { for (let n = 0; n < 8; n++) await new Promise((done) => setImmediate(done)); };
const user = new User(turn);
const h = React.createElement;
const find = (id: string) => document.querySelector(`[data-testid="${id}"]`);
const tid = (id: string): PageElement => { const el = find(id); assert.equal(!!el, true, id); return el!; };
const none = (id: string) => assert.equal(find(id) === null, true, id);
const button = (words: string) => { const el = document.body.querySelectorAll('button').find((b) => b.textContent.trim() === words); assert.equal(!!el, true, words); return el!; };

const thread = {
  id: 't1', sessionId: 's', taskId: 't1', title: '任务', agentId: 'codex', agentName: 'codex', status: 'RUNNING', progress: 20, targetFiles: [], attachments: [],
  logSnapshot: '', latestLine: '', executionSpec: '', attempt: 1, maxAttempts: 3, createdAt: 1, updatedAt: 1, worktreePath: '/w',
};
const session = { id: 's', title: '对话', workspacePath: '/w', supervisorAgentId: 'claude', requirePlanApproval: true, createdAt: 1, updatedAt: 1, status: 'IDLE' };
/** What the kernel sends when a member was paused or resumed. */
const told = async (more: object = {}) => { useOfficeStore.getState().handleWsEvent({ type: 'THREAD_UPDATED', thread: { ...thread, ...more } }); await settle(); };
let opened = 0;
async function inspector(more: object = {}) {
  useOfficeStore.setState({ activeSession: session, agents: [], threads: [{ ...thread, ...more }], selectedThreadId: 't1', inspectorTab: 'terminal', inspectorOpen: true, wsStatus: 'connected' });
  app.render(h(InspectorPane, { key: opened++ }));
  await settle();
  sent = [];
}
after(async () => { app.unmount(); await settle(); clock.restore(); await vite.close(); });
afterEach(async () => {
  held?.forEach((go) => go());
  held = null; listed = null; reply = { status: 200, body: {} }; clipboard = undefined; selected = [];
  await settle();
  app.render(null);
  await settle();
  useOfficeStore.setState({ errorBanner: null, errorDetail: null, previewAttachment: null, threads: [] });
  clock.reset();
});

test('paused is what the kernel says, not what was pressed; the button resumes then, and the focus stays on it', async () => {
  await inspector();
  held = [];
  await user.mouse(tid('member-halt'));
  assert.deepEqual(sent, ['{"action":"pause"}']);
  none('member-paused');
  assert.equal(tid('member-halt').textContent, '暂停', 'pressed, not answered');
  await user.mouse(tid('member-halt'));
  assert.equal(sent.length, 1, 'asked once while no answer is there');
  held.splice(0).forEach((go) => go());
  held = null;
  await turn();
  none('member-paused');
  await told({ paused: true, pausedAt: Date.now() - 187_000 });
  assert.match(tid('member-paused').textContent, /^已暂停 03:07。它和它启动的程序都停着。.*恢复后才会读到；停着的时间不算进运行时限。$/);
  assert.equal(tid('member-paused-for').textContent.trim(), '03:07');
  await clock.advance(1000);
  assert.equal(tid('member-paused-for').textContent.trim(), '03:08');
  // Only what is so: a file may still change by what was under way.
  assert.match(tid('member-paused').textContent, /不会再开始新的操作；暂停前已经交给系统的文件改动，可能还会落完/);
  assert.doesNotMatch(document.body.textContent, /文件不会再变|不会再改/);
  // Read out once, not every second.
  assert.equal(tid('member-paused').querySelector('[role="status"]')!.textContent, '已暂停');
  assert.equal(tid('member-paused-for').getAttribute('aria-live'), 'off');
  assert.match(tid('terminal-live-status').textContent, /已暂停，没有新输出/);
  assert.equal(tid('member-halt').textContent, '恢复');
  tid('member-halt').focus();
  await user.tap('Enter');
  assert.deepEqual(sent.slice(1), ['{"action":"resume"}']);
  await told();
  none('member-paused');
  assert.equal(tid('member-halt').textContent, '暂停');
  assert.equal(document.activeElement === tid('member-halt'), true, 'the focus is where it was');
  assert.match(tid('terminal-live-status').textContent, /实时输出传输中/);
  assert.match(getThreadStatusMeta('PAUSED').color, /^var\(--ao-text-/, 'readable on both themes');
  assert.deepEqual([getThreadStatusMeta('PAUSED').label, getThreadStatusMeta('RUNNING').label], ['已暂停', '执行中']);
});

test('a member of whom a part stands is called neither paused nor running, and the rest can be let go', async () => {
  await inspector({ paused: true });
  held = [];
  await user.mouse(tid('member-halt'));
  // What the kernel tells everybody comes before its answer.
  await told({ partlyPaused: { pids: [12, 34], reason: '有进程没有收到继续的信号' } });
  reply = { status: 409, body: { error: '有进程没有收到继续的信号', code: 'THREAD_PARTLY_PAUSED' } };
  held.splice(0).forEach((go) => go());
  held = null;
  await settle();
  none('member-paused');
  none('refusal');
  assert.match(tid('member-partly-paused').textContent, /^有一部分还停着。没恢复的进程有 2 个（进程号 12、34），其余的已经放开（有进程没有收到继续的信号）。点「再恢复一次」/);
  assert.doesNotMatch(tid('member-partly-paused').textContent, /都停着|已暂停|已恢复/);
  assert.equal(tid('member-halt').textContent, '再恢复一次');
  await user.mouse(tid('member-halt'));
  assert.deepEqual(sent, ['{"action":"resume"}', '{"action":"resume"}']);
  assert.match(tid('refusal').textContent, /只有一部分在跑.*再恢复一次/, 'still so: said beside the button');
  // Not seen who: no number is made up.
  await told({ partlyPaused: { pids: [], reason: '收容垫片没有回应' } });
  assert.match(tid('member-partly-paused').textContent, /^可能有一部分还停着。没能看清是哪些进程（收容垫片没有回应）。/);
  await told();
  none('member-partly-paused');
  none('refusal');
  assert.equal(tid('member-halt').textContent, '暂停');
  await told({ status: 'FAILED', partlyPaused: { pids: [1], reason: 'x' } });
  none('member-partly-paused');
});

test('the receipt of the run does not call a paused member at work', async () => {
  const item = { sessionId: 's', runId: 'r', revision: 1, reason: 'ACTIVE', execution: 'working', review: 'waiting', integration: 'none', completed: 0, total: 1, authorized: [], verified: [], canCheck: false, attention: false };
  const words = () => tid('delivery-card').textContent;
  useOfficeStore.setState({ activeSession: session, threads: [thread] });
  app.render(h(DeliveryCard, { item }));
  await settle();
  assert.match(words(), /成员正在工作.*执行进行中/);
  await told({ paused: true });
  assert.match(words(), /成员已暂停.*执行已暂停.*恢复后接着做/);
  assert.doesNotMatch(words(), /正在工作|进行中/);
  await told();
  assert.match(words(), /成员正在工作.*执行进行中/);
});

const abort = () => document.querySelector('[aria-label="中止当前线程"]')!;

test('中止 is sent whatever else is under way, and that it did not go out is said, paused or not', async () => {
  await inspector();
  held = [];
  await user.mouse(tid('member-halt'));
  await user.mouse(abort());
  assert.deepEqual(sent, ['{"action":"pause"}', '{"action":"abort"}'], 'the answer about the pause is not waited for');
  tid('member-stopping');
  await user.mouse(abort());
  assert.equal(sent.length, 3, 'nor the one about the 中止 before');
  // The pause is done after all; both 中止 are refused.
  await told({ paused: true });
  reply = { status: 409, body: { error: '停不住', code: 'TASK_NOT_STOPPABLE' } };
  held.splice(0).forEach((go) => go());
  held = null;
  await settle();
  none('member-stopping');
  assert.match(tid('refusal').textContent, /^中止成员失败：/);
  tid('member-paused');
  await told();
  assert.match(tid('refusal').textContent, /^中止成员失败：/, 'still so while it goes on');
  await told({ status: 'FAILED', reworkReason: '用户手动终止' });
  none('refusal');
});

test('what was said about one state of a member goes with that state', async () => {
  reply = { status: 409, body: { error: '停不住', code: 'THREAD_NOT_PAUSABLE' } };
  await inspector();
  await user.mouse(tid('member-halt'));
  assert.match(tid('refusal').textContent, /还在继续/);
  await told({ paused: true });
  tid('member-paused');
  none('refusal');
  await told();
  none('refusal');
  // The refusal that comes when the member is paused already (from another window).
  held = [];
  await user.mouse(tid('member-halt'));
  await told({ paused: true });
  held.splice(0).forEach((go) => go());
  held = null;
  await settle();
  none('refusal');
  await told();
  none('refusal');
});

test('every list that names the state of a thread says 已暂停 for a paused one', async () => {
  const { OfficeDirectoryView } = await load('/src/components/OfficeDirectoryView.tsx');
  const { CommandPaletteModal } = await load('/src/components/CommandPaletteModal.tsx');
  const { AgentTaskNode } = await load('/src/components/AgentTaskNode.tsx');
  const { ReactFlowProvider } = await import('@xyflow/react');
  const agent = { id: 'codex', name: 'codex', displayName: 'Codex CLI', kind: 'cli', installed: true, status: 'RUNNING', currentTaskTitle: '任务' };
  for (const [paused, word, other] of [[true, '已暂停', /执行中 \(1\)|正在执行|在做/], [false, '执行中', /已暂停/]] as const) {
    const own = { ...thread, paused };
    useOfficeStore.setState({ activeSession: session, agents: [agent], threads: [own], skills: [], wsStatus: 'connected', commandPaletteOpen: true });
    app.render(h(OfficeDirectoryView, { key: opened++ }));
    await settle();
    assert.match(tid('directory-thread-row-t1').textContent, new RegExp(word));
    assert.match(tid('directory-agent-card-codex').textContent, paused ? /已暂停/ : /在做/);
    assert.doesNotMatch(document.body.textContent, other);
    app.render(h(CommandPaletteModal, { key: opened++ }));
    await settle();
    assert.match(document.body.textContent, new RegExp(`的终端：任务.*${word}`));
    app.render(h(ReactFlowProvider, { key: opened++, children: h(AgentTaskNode as React.FC<any>, { data: { thread: own, now: threadNow(own, null), live: true, asOf: '', agentKind: 'cli', selected: false } }) }));
    await settle();
    assert.equal(tid('node-status-t1').textContent, paused ? '已暂停' : '在做');
    assert.match(tid('agent-task-node-t1').getAttribute('title') ?? '', paused ? /已暂停/ : /在做/);
    assert.equal(tid('agent-task-node-t1').querySelectorAll('svg').some((svg) => /animate-spin/.test(svg.getAttribute('class') ?? '')), !paused);
  }
  useOfficeStore.setState({ commandPaletteOpen: false, agents: [] });
});

// The user is colour-blind: that a member is paused is a sign of its own shape, at the member itself.
test('the avatar in the left rail bears two bars for a paused member, and only for one', async () => {
  const { LeftRail } = await load('/src/components/LeftRail.tsx');
  const agent = { id: 'codex', name: 'codex', displayName: 'Codex CLI', kind: 'cli', installed: true, status: 'RUNNING', currentTaskTitle: '任务' };
  for (const leftRailExpanded of [true, false]) for (const [more, marked] of [[{ paused: true }, true], [{}, false], [{ status: 'DONE' }, false], [{ status: 'FAILED' }, false]] as const) {
    useOfficeStore.setState({ leftRailExpanded, activeSession: session, sessions: [session], agents: [agent], threads: [{ ...thread, ...more }], wsStatus: 'connected' });
    app.render(h(LeftRail, { key: opened++ }));
    await settle();
    const marks = document.body.querySelectorAll('[data-mark="paused"]');
    assert.equal(marks.length > 0, marked, JSON.stringify(more));
    for (const mark of marks) assert.match(mark.querySelector('svg')?.getAttribute('class') ?? '', /lucide-pause/);
    if (marked) assert.match(leftRailExpanded ? document.body.textContent : tid('rail-cli-slot-codex').getAttribute('title') ?? '', /我被你暂停了/, 'in words too');
  }
  useOfficeStore.setState({ agents: [], sessions: [] });
});

test('at work, waiting for you or for the others, and failed: each a sign of its own in the left rail, folded or not, and in words that belong to the button', async () => {
  const { LeftRail } = await load('/src/components/LeftRail.tsx');
  const agent = { id: 'codex', name: 'codex', displayName: 'Codex CLI', kind: 'cli', installed: true, status: 'RUNNING', currentTaskTitle: '任务' };
  for (const leftRailExpanded of [true, false]) for (const [status, planStatus, tone, name, words] of [
    ['RUNNING', 'EXECUTING', 'working', '在做', /任务/], ['PENDING', 'EXECUTING', 'waitingOthers', '等同事', /排着队/], ['REVIEWING', 'EXECUTING', 'waitingOthers', '等同事', /等验收/], ['DONE', 'AWAITING_PLAN_APPROVAL', 'waiting', '等你', /等你/], ['FAILED', 'EXECUTING', 'failed', '出错了', /没做成/],
  ] as const) {
    const supervisor = tone === 'waiting' ? { status: 'AWAITING_PLAN_APPROVAL', currentTaskTitle: undefined } : {};
    useOfficeStore.setState({ leftRailExpanded, activeSession: { ...session, planStatus }, sessions: [session], agents: [{ ...agent, ...supervisor }], threads: [{ ...thread, status }], wsStatus: 'connected' });
    app.render(h(LeftRail, { key: opened++ }));
    await settle();
    const slot = tid('rail-cli-slot-codex');
    const what = `${tone}, ${leftRailExpanded ? 'open' : 'folded'}`;
    const marks = slot.querySelectorAll('[role="img"]');
    assert.deepEqual(marks.map((m) => [m.getAttribute('data-mark'), m.getAttribute('aria-label'), m.getAttribute('title')]), [[tone, name, name]], what);
    assert.equal(marks[0].querySelectorAll('path').length, 1, `${what}: drawn`);
    const said = document.getElementById(slot.getAttribute('aria-describedby') ?? '');
    assert.match(said?.textContent ?? '', words, what);
  }
  useOfficeStore.setState({ agents: [], sessions: [] });
});

// One answer, four places: the left rail, the line over the composer, the office and the chart, on the real components.
test('the same moment has the same sign in the left rail, over the composer, in the office and in the chart', async () => {
  const { LeftRail } = await load('/src/components/LeftRail.tsx');
  const { RunningWorkLine } = await load('/src/components/RunningWorkLine.tsx');
  const { AgentTaskNode } = await load('/src/components/AgentTaskNode.tsx');
  const { StatusBadge } = await load('/src/office3d/ui/Lists.tsx');
  const { deriveMembers } = await load('/src/office3d/logic/members.ts');
  const { deskSignals } = await load('/src/utils/deskSignals.ts');
  const { ReactFlowProvider } = await import('@xyflow/react');
  const agents = ['claude', 'codex', 'gemini'].map((id) => ({ id, name: id, displayName: id, kind: 'cli', installed: true, status: 'IDLE', isSupervisor: id === 'claude' }));
  const step = (id: string, agentId: string, status: string, latestLine = '') => ({ ...thread, id, agentId, agentName: agentId, runId: 'r', title: id, status, latestLine });
  const named = '等待指定成员 codex（未就绪或不具备所需执行能力），请检查设置后恢复或取消';
  const other = '没有开始，等你确认：你同意的是 A，现在用不了；现在可以用的是 B';
  const work = step('文档', 'gemini', 'RUNNING');
  const [ASK, QUEUED, TEAM, FAILED, REVIEW] = [['waiting', '等你'], ['waitingOthers', '等同事'], ['waitingOthers', '等同事'], ['failed', '出错了'], ['waitingOthers', '等同事']] as const;
  for (const [what, own, who, sign, line, words, icon] of [
    ['whom the user chose cannot work', step('接口', 'codex', 'PENDING', named), 'codex', ASK, ASK, /^「接口」没有开始，等你决定/, 'hourglass'],
    ['only another could', step('接口', 'codex', 'PENDING', other), 'codex', ASK, ASK, /^「接口」没有开始，等你决定/, 'hourglass'],
    ['queued', step('接口', 'codex', 'PENDING', '等待可用工位'), 'codex', QUEUED, ['working', '在做'], /^gemini 在做「文档」/, 'ellipsis'],
    ['queued, nobody at work', step('接口', 'codex', 'PENDING', '等待可用工位'), 'codex', QUEUED, QUEUED, /^「接口」排着队/, 'ellipsis', true],
    ['in review, nobody at work', step('接口', 'codex', 'REVIEWING'), 'codex', REVIEW, REVIEW, /^codex 交了「接口」，在等验收/, '验收中', true],
    ['the leader waits for the team', step('接口', 'codex', 'DONE'), 'claude', TEAM, ['working', '在做'], /^gemini 在做「文档」/, 'ellipsis'],
    ['the step of the leader failed', step('接口', 'claude', 'FAILED'), 'claude', FAILED, FAILED, /^claude 的「接口」没做成/, 'alert'],
  ] as [string, ReturnType<typeof step>, string, readonly string[], readonly string[], RegExp, string, true?][]) {
    const threads = what.endsWith('nobody at work') ? [own] : [own, work];
    useOfficeStore.setState({ activeSession: { ...session, planStatus: 'EXECUTING', supervisorAgentId: 'claude' }, sessions: [session], agents, threads, deliveries: [], recoveriesKnown: true, messages: [], skills: [], wsStatus: 'connected', leftRailExpanded: true });
    app.render(h(LeftRail, { key: opened++ }));
    await settle();
    const signOf = (el: PageElement) => el.querySelectorAll('[role="img"]').map((m) => [m.getAttribute('data-mark'), m.getAttribute('aria-label')]);
    assert.deepEqual(signOf(tid(`rail-cli-slot-${who}`)), [sign], `${what}: the left rail`);
    const outline = tid(`rail-cli-slot-${who}`).querySelector('[role="img"]')?.querySelector('path')?.getAttribute('d');
    app.render(h(RunningWorkLine, { key: opened++, onShowPendingPlan() {}, onShowDelivery() {} }));
    await settle();
    assert.deepEqual(signOf(tid('chat-live-task-bar')), [line], `${what}: over the composer`);
    assert.match(tid('chat-live-task-bar').querySelector('p')!.textContent, words, what);
    const members = deriveMembers({ agents, threads, supervisorAgentId: 'claude', planStatus: 'EXECUTING', signals: deskSignals('s', [], threads, [], true), connected: true });
    app.render(h(StatusBadge, { key: opened++, member: members.find((m: { id: string }) => m.id === who) }));
    await settle();
    assert.equal(document.body.textContent, icon === '验收中' ? icon : sign[1], `${what}: the office`);
    if (own.agentId !== who) continue;
    app.render(h(ReactFlowProvider, { key: opened++, children: h(AgentTaskNode as React.FC<any>, { data: { thread: own, now: threadNow(own, null), live: true, asOf: '', agentKind: 'cli', selected: false } }) }));
    await settle();
    const node = tid(`node-status-${own.id}`).querySelector('[data-node-mark]');
    assert.deepEqual([node?.getAttribute('data-node-mark'), node?.querySelector('path')?.getAttribute('d')], [sign[0], outline], `${what}: the chart`);
    assert.equal(document.body.textContent.includes('取消任务'), sign === ASK, `${what}: what can be done about it`);
  }
  // Nobody has anything in hand while the run is not over: no sign claims that somebody is at work.
  useOfficeStore.setState({ threads: [step('接口', 'codex', 'DONE')] });
  app.render(h(RunningWorkLine, { key: opened++, onShowPendingPlan() {}, onShowDelivery() {} }));
  await settle();
  assert.match(tid('chat-status-line').textContent, /眼下没有人在做具体的事/);
  assert.equal(tid('chat-status-line').querySelectorAll('[role="img"]').length, 0);
  // A receipt for the user, with a step that was left queued: the receipt.
  const item = { sessionId: 's', runId: 'r', revision: 1, reason: 'INTERRUPTED', execution: 'incomplete', review: 'blocked', integration: 'none', completed: 0, total: 1, authorized: [], verified: [], canCheck: false, attention: true };
  useOfficeStore.setState({ threads: [step('接口', 'codex', 'PENDING')], deliveries: [item] });
  await settle();
  assert.match(tid('chat-status-line').textContent, /有一步需要你处理一下/);
  assert.equal(tid('chat-status-line').querySelector('[role="img"]')?.getAttribute('aria-label'), '等你');
  useOfficeStore.setState({ agents: [], sessions: [], deliveries: [], threads: [thread] });
});

/** Everything that a run can be at, for the chart, the roster and the usage: whom it is about, and what the chart says of the leader. */
const NAMED = '等待指定成员 codex（未就绪或不具备所需执行能力），请检查设置后恢复或取消';
const crew = ['claude', 'codex', 'gemini'].map((id) => ({ id, name: id, displayName: id, kind: 'cli', installed: true, status: 'IDLE', isSupervisor: id === 'claude' }));
const task = (id: string, agentId: string, status: string, more: object = {}) => ({ ...thread, id, agentId, agentName: agentId, runId: 'r', title: id, status, ...more });
const waitingReceipt = { sessionId: 's', runId: 'r', revision: 1, reason: 'INTERRUPTED', execution: 'incomplete', review: 'blocked', integration: 'none', completed: 0, total: 1, authorized: [], verified: [], canCheck: false, attention: true };
const at = (planStatus: string, threads: object[], more: object = {}) => useOfficeStore.setState({
  activeSession: { ...session, planStatus, supervisorAgentId: 'claude' }, sessions: [session], agents: crew, threads, deliveries: [], messages: [], skills: [], wsStatus: 'connected', leftRailExpanded: true, selectedRunId: 'latest', ...more,
});
const signIn = (el: PageElement) => el.querySelector('[data-node-mark]')?.getAttribute('data-node-mark');

test('the chart says of the leader and of every task what the left rail says of them, with the same shape', async () => {
  const { Flow2DView } = await load('/src/components/Flow2DView.tsx');
  const { LeftRail } = await load('/src/components/LeftRail.tsx');
  for (const [what, plan, threads, tone, word, more] of [
    ['the leader failed, a colleague works', 'EXECUTING', [task('a', 'claude', 'FAILED'), task('b', 'gemini', 'RUNNING')], 'failed', '出错了'],
    ['the leader waits for the others', 'EXECUTING', [task('a', 'codex', 'RUNNING')], 'waitingOthers', '等同事'],
    ['the plan waits for the user', 'AWAITING_PLAN_APPROVAL', [], 'waiting', '等你'],
    ['a task of somebody who is not there', 'EXECUTING', [task('a', 'pending', 'PENDING', { latestLine: NAMED })], 'waiting', '等你'],
    ['the leader has a task in hand', 'EXECUTING', [task('a', 'claude', 'RUNNING')], 'working', '在做'],
    ['the leader is planning', 'PLANNING', [], 'working', '规划'],
    ['nobody is at anything', 'EXECUTING', [task('a', 'codex', 'DONE')], 'idle', '就绪'],
    ['all is done', 'COMPLETED', [task('a', 'codex', 'DONE')], 'done', '完成'],
    ['the receipt waits', 'COMPLETED', [task('a', 'codex', 'DONE')], 'done', '完成', { deliveries: [waitingReceipt] }],
    ['the leader is not there', 'EXECUTING', [], 'absent', '不在', { agents: [{ ...crew[0], installed: false }, ...crew.slice(1)] }],
  ] as [string, string, ReturnType<typeof task>[], string, string, object?][]) {
    at(plan, threads, more);
    app.render(h(LeftRail, { key: opened++ }));
    await settle();
    const rail = Object.fromEntries(crew.map(({ id }) => {
      const mark = find(`rail-cli-slot-${id}`)?.querySelector('[role="img"]');
      return [id, { tone: mark?.getAttribute('data-mark'), shape: mark?.querySelector('path')?.getAttribute('d'), word: mark?.getAttribute('aria-label') }];
    }));
    app.render(h(Flow2DView, { key: opened++ }));
    await settle();
    const leader = tid('supervisor-node-status');
    assert.deepEqual([signIn(leader), leader.textContent.trim()], [tone, word], what);
    if (rail.claude.tone) assert.deepEqual([signIn(leader), leader.querySelector('path')?.getAttribute('d')], [rail.claude.tone, rail.claude.shape], `${what}: as in the rail`);
    else assert.ok(!leader.querySelector('path'), `${what}: a dot, no sign that the rail does not have`);
    for (const { id, agentId } of threads) {
      const signs = tid(`agent-task-node-${id}`).querySelectorAll('[data-node-mark]').map((el) => el.getAttribute('data-node-mark'));
      assert.equal(signs.length, 2, `${what}: at the picture and beside the word`);
      assert.equal(signs[0], signs[1], `${what}: both say the same`);
      if (rail[agentId]?.tone) assert.deepEqual([signs[0], tid(`node-status-${id}`).querySelector('path')?.getAttribute('d')], [rail[agentId].tone, rail[agentId].shape], `${what}: ${id}`);
    }
    if (what === 'the receipt waits') assert.deepEqual([signIn(tid('node-status-a')), tid('node-status-a').textContent.trim()], ['waiting', '等你'], what);
  }
});

test('the roster and the usage count and mark those who are at work, and no one else', async () => {
  const { OfficeDirectoryView } = await load('/src/components/OfficeDirectoryView.tsx');
  const { TeamUsage } = await load('/src/components/TeamUsage.tsx');
  const old = { runId: 'before', createdAt: 0, updatedAt: 0 };
  for (const [what, plan, threads, working] of [
    ['one works, one is queued', 'EXECUTING', [task('a', 'codex', 'RUNNING'), task('b', 'gemini', 'PENDING')], ['codex']],
    ['one waits for the review, one for the user', 'EXECUTING', [task('a', 'codex', 'REVIEWING'), task('b', 'gemini', 'PENDING', { latestLine: NAMED })], []],
    ['the plan waits for the user', 'AWAITING_PLAN_APPROVAL', [], []],
    ['left over from an earlier run', 'EXECUTING', [task('a', 'codex', 'RUNNING'), task('b', 'gemini', 'RUNNING', old)], ['codex']],
    ['the leader plans', 'PLANNING', [], ['claude']],
  ] as [string, string, object[], string[]][]) {
    at(plan, threads);
    app.render(h(OfficeDirectoryView, { key: opened++ }));
    await settle();
    assert.equal(tid('directory-roster-filter-busy').textContent, `执行中 (${working.length})`, what);
    if (what.startsWith('left over')) assert.equal(find('directory-agent-task-gemini') === null, true, 'the card does not name what its chip does not know');
    await user.mouse(tid('directory-roster-filter-busy'));
    assert.deepEqual(crew.map((a) => a.id).filter((id) => find(`directory-agent-card-${id}`)), working, `${what}: listed`);
    app.render(h(TeamUsage, { key: opened++ }));
    await settle();
    const trigger = tid('footer-agents-popover-trigger');
    assert.equal(trigger.getAttribute('data-busy'), String(working.length), what);
    assert.equal(trigger.textContent, working.length ? `${working.length} 人在忙 · 3 人可用` : '3 人可用', what);
    await user.mouse(trigger);
    const rows = crew.map(({ id }) => tid(`footer-agent-quota-${id}`));
    assert.deepEqual(rows.map((row) => row.querySelector('[role="img"]')?.getAttribute('data-mark') === 'working'), crew.map(({ id }) => working.includes(id)), `${what}: the signs`);
    assert.deepEqual(rows.map((row) => /在做/.test(row.textContent)), crew.map(({ id }) => working.includes(id)), `${what}: the words`);
  }
});

test('the title of the workspace counts who is at work, not what waits for its review', async () => {
  const { DockedWorkspacePanel } = await load('/src/components/FloatingWorkspaceWindow.tsx');
  for (const [threads, words] of [
    [[task('a', 'codex', 'REVIEWING')], null], [[task('a', 'codex', 'REVIEWING'), task('b', 'gemini', 'RUNNING')], '1 件在做'], [[task('a', 'codex', 'PENDING')], null], [[task('a', 'codex', 'REWORKING')], '1 件在做'],
  ] as [object[], string | null][]) {
    at('EXECUTING', threads, { stageFloatOpen: true, stageDisplayMode: 'docked', viewMode: 'list' });
    app.render(h(DockedWorkspacePanel, { key: opened++ }));
    await settle();
    assert.equal(document.body.textContent.match(/\d+ 件在做/)?.[0] ?? null, words);
  }
});

test('over the output of a task: every state has the sign that it has everywhere', async () => {
  const PART = { pids: [12], reason: '没放开' };
  // Every state by name: one more in the type does not compile here until its sign is said.
  const states: Record<ShownStatus, [object, MemberTone]> = {
    PENDING: [{ status: 'PENDING' }, 'waitingOthers'], ASKING: [{ status: 'PENDING', latestLine: NAMED }, 'waiting'], DISPATCHING: [{ status: 'DISPATCHING' }, 'working'],
    RUNNING: [{}, 'working'], REVIEWING: [{ status: 'REVIEWING' }, 'waitingOthers'], REWORKING: [{ status: 'REWORKING' }, 'working'],
    PAUSED: [{ paused: true }, 'paused'], PARTLY: [{ partlyPaused: PART }, 'partly'], MAYBE_PARTLY: [{ partlyPaused: { ...PART, pids: [] } }, 'partly'],
    DONE: [{ status: 'DONE' }, 'done'], UNFINISHED: [{ status: 'DONE', receipt: { unfinished: '用量达到上限' } }, 'waiting'], FAILED: [{ status: 'FAILED', reworkReason: '退出码 1' }, 'failed'], ENDED: [{ status: 'FAILED', reworkReason: '用户手动终止' }, 'idle'],
  };
  for (const [state, [more, tone]] of Object.entries(states)) {
    await inspector(more);
    const line = tid('terminal-live-status');
    assert.equal(signIn(line), tone, state);
    assert.equal(!!line.querySelector('[data-node-mark]')!.querySelector('svg'), !['done', 'idle'].includes(tone), `${state}: only what is over has a dot`);
    assert.equal(/实时输出传输中/.test(line.textContent), tone === 'working', `${state}: the words`);
  }
});

test('one step failed and the run is not closed: over the composer it says so, as the left rail does', async () => {
  const { RunningWorkLine } = await load('/src/components/RunningWorkLine.tsx');
  at('EXECUTING', [task('接口', 'codex', 'FAILED'), task('文档', 'gemini', 'DONE', { updatedAt: 5 })]);
  app.render(h(RunningWorkLine, { key: opened++, onShowPendingPlan() {}, onShowDelivery() {} }));
  await settle();
  const bar = tid('chat-live-task-bar');
  assert.match(bar.textContent, /^codex 的「接口」没做成：点「看过程」看原因/);
  assert.equal(bar.querySelector('[role="img"]')?.getAttribute('data-mark'), 'failed');
  await user.mouse(tid('live-bar-open-terminal'));
  assert.equal(useOfficeStore.getState().selectedThreadId, '接口');
});

// A part of it stands: nobody has to open its details to see that, nor to read what to do. One look at every place, on the real components.
for (const [name, partlyPaused, word, stuck] of [
  ['seen which', { pids: [12, 34], reason: '没放开' }, '部分停着', '有一部分还停着'], ['not seen which', { pids: [], reason: '没有回应' }, '可能部分停着', '可能有一部分还停着'],
] as const) test(`every place says and draws that a part of a member stands (${name})`, async () => {
  const { OfficeDirectoryView } = await load('/src/components/OfficeDirectoryView.tsx');
  const { CommandPaletteModal } = await load('/src/components/CommandPaletteModal.tsx');
  const { AgentTaskNode } = await load('/src/components/AgentTaskNode.tsx');
  const { LeftRail } = await load('/src/components/LeftRail.tsx');
  const { RunningWorkLine } = await load('/src/components/RunningWorkLine.tsx');
  const { DispatchEvent, RunSummary } = await load('/src/components/ChatTimeline.tsx');
  const { FallbackList, KeyboardList, StatusBadge } = await load('/src/office3d/ui/Lists.tsx');
  const { deriveMembers } = await load('/src/office3d/logic/members.ts');
  const { deskSignals } = await load('/src/utils/deskSignals.ts');
  const { ReactFlowProvider } = await import('@xyflow/react');
  const agent = { id: 'codex', name: 'codex', displayName: 'Codex CLI', kind: 'cli', installed: true, status: 'RUNNING', currentTaskTitle: '任务' };
  const own = { ...thread, runId: 'r', partlyPaused };
  const wrong = /在做|正在执行|执行中(?! \(0\))|正在工作|进行中|传输中|人在忙|已暂停/;
  const signs = (el: PageElement) => el.querySelectorAll('svg').map((svg) => svg.getAttribute('class') ?? '').filter((c) => /lucide-(step-forward|pause|keyboard|loader)/.test(c));
  const show = async (what: React.ReactElement) => {
    useOfficeStore.setState({ activeSession: { ...session, planStatus: 'EXECUTING' }, sessions: [session], agents: [agent], threads: [own], skills: [], wsStatus: 'connected', leftRailExpanded: true });
    app.render(what);
    await settle();
  };
  const look = (el: PageElement, words: RegExp | string, where: string, sign = true) => {
    const text = el.textContent;
    assert.ok(typeof words === 'string' ? text.includes(words) : words.test(text), `${where}: ${text}`);
    assert.doesNotMatch(text, wrong, where);
    if (sign) assert.ok(signs(el).length > 0 && signs(el).every((c) => /step-forward/.test(c)), `${where}: ${signs(el)}`);
  };
  await inspector({ partlyPaused });
  look(document.body, word, 'the details', false);
  look(tid('member-partly-paused'), stuck, 'their note');
  look(tid('terminal-live-status'), `${stuck}，输出可能不全`, 'the title of the terminal', false);
  assert.ok(!tid('terminal-live-status').querySelectorAll('span').some((el) => /animate-pulse|emerald/.test(el.getAttribute('class') ?? '')));
  await show(h(OfficeDirectoryView, { key: opened++ }));
  look(tid('directory-thread-row-t1'), word, 'the list of tasks', false);
  look(tid('directory-agent-card-codex'), `${word}：任务（点「再恢复一次」）`, 'the card of the roster');
  look(tid('directory-agent-status-codex'), word, 'the state on it');
  await user.mouse(tid('directory-roster-filter-busy'));
  assert.equal(find('directory-agent-card-codex') === null, true, 'not among those at work');
  useOfficeStore.setState({ commandPaletteOpen: true });
  await show(h(CommandPaletteModal, { key: opened++ }));
  assert.match(document.body.textContent, new RegExp(`的终端：任务[^，]*${word}`), 'the command palette');
  await show(h(ReactFlowProvider, { key: opened++, children: h(AgentTaskNode as React.FC<any>, { data: { thread: own, now: threadNow(own, null), live: true, asOf: '', agentKind: 'cli', selected: false } }) }));
  useOfficeStore.setState({ commandPaletteOpen: false });
  look(tid('node-status-t1'), word, 'the chart');
  look(tid('agent-task-node-t1'), word, 'its node');
  assert.ok(tid('agent-task-node-t1').getAttribute('title')?.includes(`${word}，点「再恢复一次」`));
  await show(h(LeftRail, { key: opened++ }));
  look(tid('rail-cli-slot-codex'), `「任务」${stuck}，点「再恢复一次」`, 'the left rail');
  assert.doesNotMatch(document.body.textContent, /人在忙/);
  // In another conversation: by the list of members alone.
  useOfficeStore.setState({ threads: [], agents: [{ ...agent, currentTaskPartlyPaused: partlyPaused }] });
  await settle();
  look(tid('rail-cli-slot-codex'), `${stuck}，到那里点「再恢复一次」`, 'the left rail, from elsewhere');
  await show(h(RunningWorkLine, { key: opened++, onShowPendingPlan() {}, onShowDelivery() {} }));
  look(tid('chat-live-task-bar'), `「任务」${stuck}：点「看过程」，再点「再恢复一次」`, 'the bar at the bottom');
  useOfficeStore.setState({ agents: [] });
  await settle();
  look(tid('chat-live-task-bar'), stuck, 'the bar, of a member who is not in the list');
  const item = { sessionId: 's', runId: 'r', revision: 1, reason: 'ACTIVE', execution: 'working', review: 'waiting', integration: 'none', completed: 0, total: 1, authorized: [], verified: [], canCheck: false, attention: false };
  await show(h(DeliveryCard, { key: opened++, item }));
  look(tid('delivery-card'), new RegExp(`有成员${word}.*执行${word}.*点「再恢复一次」`), 'the receipt of the run', false);
  const batch = { runId: 'r', startedAt: 1, threads: [own] };
  for (const [where, what] of [['the conversation', h(DispatchEvent, { key: opened++, batch })], ['the end of the run', h(RunSummary, { key: opened++, batch, leaderName: '主控' })]] as const) {
    await show(what);
    look(document.body, word, where, false);
  }
  const { Flow2DView } = await load('/src/components/Flow2DView.tsx');
  await show(h(Flow2DView, { key: opened++ }));
  look(tid('flow-run-summary'), `运行实例 0 · 执行成员 0 · ${word} 1`, 'under the chart', false);
  const { DockedWorkspacePanel } = await load('/src/components/FloatingWorkspaceWindow.tsx');
  useOfficeStore.setState({ stageFloatOpen: true, stageDisplayMode: 'docked', viewMode: 'list' });
  await show(h(DockedWorkspacePanel, { key: opened++ }));
  look(document.body, `1 件${word}`, 'the window of the workspace', false);
  const { ConversationHeader } = await load('/src/components/ConversationHeader.tsx');
  await show(h(ConversationHeader, { key: opened++ }));
  assert.ok(!document.body.querySelectorAll('span').some((el) => /ao-breathe/.test(el.getAttribute('class') ?? '')), 'no light as if it went on');
  await told({ runId: 'r' });
  assert.ok(document.body.querySelectorAll('span').some((el) => /ao-breathe/.test(el.getAttribute('class') ?? '')), 'which there is once it does');
  // The office: the badge of the plate, and the two lists, one of which is there for the keyboard and the screen reader.
  const members = deriveMembers({ agents: [agent], threads: [own], planStatus: 'EXECUTING', signals: deskSignals('s', [], [own], [], true), connected: true });
  const profiles = new Map([['codex', { id: 'codex', displayName: 'Codex CLI', toolName: 'Codex CLI', avatar: { brand: 'codex', tileBg: '#123456', tileBorder: '#123456' } }]]);
  await show(h(StatusBadge, { member: members[0] }));
  look(document.body, word, 'the plate');
  await show(h(FallbackList, { members, profiles, positions: new Map(), onOpen() {}, note: '' }));
  look(document.body, /点「再恢复一次」/, 'the list without the picture');
  await show(h(KeyboardList, { members, profiles, positions: new Map(), onOpen() {}, onFocusMember() {} }));
  const spoken = document.body.querySelectorAll('button').map((b) => `${b.getAttribute('aria-label') ?? ''}${b.textContent}`).join();
  assert.ok(spoken.includes(`${word}：点「再恢复一次」`), spoken);
  useOfficeStore.setState({ agents: [], sessions: [] });
});

// Ended with 中止 or with 全部停止: the panel, the lists and the rail call it the same, and nobody calls it failed.
test('a task that the user ended is nowhere called failed', async () => {
  const { OfficeDirectoryView } = await load('/src/components/OfficeDirectoryView.tsx');
  const { AgentTaskNode } = await load('/src/components/AgentTaskNode.tsx');
  const { LeftRail } = await load('/src/components/LeftRail.tsx');
  const { DispatchEvent, RunSummary } = await load('/src/components/ChatTimeline.tsx');
  const { ReactFlowProvider } = await import('@xyflow/react');
  const agent = { id: 'codex', name: 'codex', displayName: 'Codex CLI', kind: 'cli', installed: true, status: 'IDLE' };
  const receipt = { status: 'FAILED', summary: '任务已被用户手动终止', durationMs: 1000, filesChanged: 0, additions: 0, deletions: 0, files: [], checks: [] };
  const wrong = /失败|异常|没做成|出错|未通过/;
  const page = async (what: React.ReactElement) => { app.render(what); await settle(); return document.body.textContent; };
  for (const [more, ended] of [[{ reworkReason: '用户手动终止', receipt }, true], [{ receipt }, true], [{ reworkReason: '命令行退出码 1', receipt: { ...receipt, summary: '退出码 1' } }, false]] as const) {
    const own = { ...thread, status: 'FAILED', ...more };
    const batch = { runId: 'r', startedAt: 1, threads: [own] };
    const check = (words: string, right: RegExp, where: string) => {
      assert.equal(right.test(words), ended, `${where}: ${words}`);
      assert.equal(wrong.test(words), !ended, `${where}: ${words}`);
    };
    await inspector({ status: 'FAILED', ...more });
    check(document.body.textContent, /已中止/, 'the panel');
    useOfficeStore.setState({ inspectorTab: 'receipt' });
    await settle();
    check(document.body.textContent, /● 已中止/, 'its changes');
    useOfficeStore.setState({ inspectorTab: 'spec' });
    await settle();
    assert.equal(!!find('spec-ended'), ended);
    useOfficeStore.setState({ activeSession: session, sessions: [session], agents: [agent], threads: [own], wsStatus: 'connected', leftRailExpanded: true });
    check(await page(h(LeftRail, { key: opened++ })), /你中止了「任务」/, 'the left rail');
    await page(h(OfficeDirectoryView, { key: opened++ }));
    check(tid('directory-thread-row-t1').textContent, /已中止/, 'the list of tasks');
    await user.mouse(tid('directory-ledger-status-failed'));
    assert.equal(!!find('directory-thread-row-t1'), !ended, 'among the failed ones');
    check(await page(h(DispatchEvent, { batch })), /已中止/, 'the conversation');
    check(await page(h(RunSummary, { batch, leaderName: '主控' })), /做完 0 件，你中止了 1 件。/, 'the end of the run');
    await page(h(ReactFlowProvider, { key: opened++, children: h(AgentTaskNode as React.FC<any>, { data: { thread: own, now: threadNow(own, null), live: true, asOf: '', agentKind: 'cli', selected: false } }) }));
    check(tid('node-status-t1').textContent, /中止/, 'the chart');
  }
  useOfficeStore.setState({ agents: [], sessions: [] });
});

test('what was not done is said below the buttons, and nothing is called paused or running for it', async () => {
  for (const [paused, press, code, words] of [
    [false, 'member-halt', 'THREAD_NOT_PAUSABLE', /^暂停成员失败：这个成员暂停不了：停不住它没有停下，还在继续。/],
    [true, 'member-halt', 'THREAD_NOT_RESUMED', /^恢复成员失败：这个成员没有恢复：停不住它没有继续。/],
    [false, 'member-halt', 'THREAD_NOT_RUNNING', /^暂停成员失败：停不住看一眼/],
    [false, 'abort', 'TASK_NOT_STOPPABLE', /^中止成员失败：停不住在对话里可以看到/],
  ] as const) {
    await inspector(paused ? { paused } : {});
    reply = { status: 409, body: { error: '停不住', code } };
    await user.mouse(press === 'abort' ? document.querySelector('[aria-label="中止当前线程"]')! : tid(press));
    assert.match(tid('refusal').textContent, words);
    assert.equal(!!find('member-paused'), paused, code);
    assert.equal(tid('member-halt').textContent, paused ? '恢复' : '暂停');
    assert.equal(useOfficeStore.getState().errorBanner, null, 'said once');
  }
  // Started degraded (kernel: `Contained::pause`): what is said is why, that it goes on, and what to do.
  for (const why of ['它的进程没有收进 Windows 作业，没法保证全部停住', '它是降级启动的，没有收容垫片管着，没法保证全部停住']) {
    await inspector();
    reply = { status: 409, body: { error: why, code: 'THREAD_NOT_PAUSABLE' } };
    await user.mouse(tid('member-halt'));
    assert.equal(tid('refusal').textContent.startsWith(`暂停成员失败：这个成员暂停不了：${why}`), true, tid('refusal').textContent);
    assert.match(tid('refusal').textContent, /它没有停下，还在继续。不想让它继续，就中止它。/);
    none('member-paused');
    none('member-partly-paused');
    assert.doesNotMatch(document.body.textContent, /都停着|已暂停/);
    assert.equal(tid('member-halt').textContent, '暂停');
  }
  // No answer: neither done nor not done.
  await inspector();
  reply = 'broken';
  await user.mouse(tid('member-halt'));
  assert.match(tid('refusal').textContent, /^暂停成员没有等到结果：.*可能已经做完了/);
  none('member-paused');
  // It works at the next press: the notice goes.
  reply = { status: 200, body: {} };
  await user.mouse(tid('member-halt'));
  none('refusal');
});

test('「复制本机路径」: copied is said when it is; otherwise the whole path is shown and selected', async () => {
  const path = 'C:\\资料\\很长的\\文件.md';
  useOfficeStore.setState({ previewAttachment: { id: 'a', kind: 'document', originalName: '文件.md', size: 3, previewText: '正文', localPath: path } });
  app.render(h(AttachmentPreviewModal, { key: opened++ }));
  await settle();
  for (const broken of [undefined, { writeText: async () => { throw new DOMException('denied', 'NotAllowedError'); } }]) {
    clipboard = broken;
    selected = [];
    await user.mouse(button('复制本机路径'));
    assert.equal(document.body.textContent.includes('已复制'), false);
    assert.match(tid('attachment-copy-failed').textContent, /^没有复制成功.*已经选中/);
    assert.equal(tid('attachment-path').textContent, path);
    assert.doesNotMatch(tid('attachment-path').getAttribute('class') ?? '', /truncate/);
    assert.deepEqual(selected, ['attachment-path']);
  }
  const written: string[] = [];
  clipboard = { writeText: async (text) => { written.push(text); } };
  await user.mouse(button('复制本机路径'));
  assert.deepEqual(written, [path]);
  none('attachment-copy-failed');
  button('已复制路径');
  // Another attachment: nobody copied that one.
  useOfficeStore.setState({ previewAttachment: { id: 'b', kind: 'document', originalName: '别的.md', size: 3, previewText: '正文', localPath: 'C:\\别的.md' } });
  await settle();
  button('复制本机路径');
  assert.equal(document.body.textContent.includes('已复制'), false);
});

test('a refresh that did not happen is said: the numbers on the screen are the old ones', async () => {
  const quotas = () => useOfficeStore.getState().refreshAgentQuotas();
  listed = { status: 500, body: { error: 'boom' } };
  await quotas();
  assert.match(useOfficeStore.getState().errorBanner ?? '', /^刷新用量失败：/);
  useOfficeStore.setState({ errorBanner: null, errorDetail: null });
  // The scan that would stand in for it fails too.
  scanFails = true;
  await quotas();
  scanFails = false;
  assert.match(useOfficeStore.getState().errorBanner ?? '', /^刷新用量失败：/);
  useOfficeStore.setState({ errorBanner: null, errorDetail: null });
  // A kernel of before this route: the scan stands in for it, as ever.
  listed = { status: 404, body: { error: 'Not found' } };
  await quotas();
  assert.equal(useOfficeStore.getState().errorBanner, null);
  listed = { status: 500, body: { error: 'boom' } };
  app.render(h(RoutingPolicyTab, { key: opened++ }));
  await settle();
  await user.mouse(button('刷新'));
  assert.match(tid('routing-pool-stale').textContent, /^刷新模型池失败：.*按上次知道的情况算的/);
  listed = null;
  await user.mouse(button('刷新'));
  none('routing-pool-stale');
});

test('a routing rehearsal without the kernel says that it is an estimate', async () => {
  reply = 'broken';
  const { report, policy, pool, estimated } = await useOfficeStore.getState().simulateRoutingPolicy();
  assert.equal(estimated, true);
  app.render(h(RoutingPolicyTab, { key: opened++ }));
  await settle();
  await user.mouse(button('演练测试'));
  assert.match(tid('routing-simulation-estimated').textContent, /^没有问到本地服务，下面是这个页面自己估算的/);
  tid('routing-simulation-results');
  // The kernel's own answer is not called an estimate.
  reply = { status: 200, body: {} };
  simulated = { report, policy, pool };
  await user.mouse(button('演练测试'));
  none('routing-simulation-estimated');
  tid('routing-simulation-results');
});

test('a routing rehearsal on an older kernel without the route says the route is unsupported and estimates locally', async () => {
  const prevFetch = globalThis.fetch;
  globalThis.fetch = (async (path: string, init?: RequestInit) => {
    if (String(path).startsWith('/api/routing-policy/simulate')) {
      return new Response(JSON.stringify({ error: 'Not found' }), {
        status: 404,
        headers: { 'Content-Type': 'application/json' },
      });
    }
    return prevFetch(path, init);
  }) as typeof fetch;
  try {
    const { estimated, estimateReason } = await useOfficeStore.getState().simulateRoutingPolicy();
    assert.equal(estimated, true);
    assert.equal(estimateReason, 'unsupported');
    app.render(h(RoutingPolicyTab, { key: opened++ }));
    await settle();
    await user.mouse(button('演练测试'));
    assert.match(tid('routing-simulation-estimated').textContent, /^当前本地服务不支持演练接口/);
    tid('routing-simulation-results');
  } finally {
    globalThis.fetch = prevFetch;
  }
});
