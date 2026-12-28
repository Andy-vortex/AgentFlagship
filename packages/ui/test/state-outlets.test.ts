// What a member is at, in every place that says it: one table of all the places and all the states, with the words that each
// has to say, and the moments in which they used to differ. Real components on the small page of fixtures/miniPage.ts, over the
// real store. A new state does not compile here until its row is written.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, afterEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import { User, openMiniPage, settle, type PageElement } from './fixtures/miniPage.ts';
import type { ShownStatus } from '../src/utils/shownStatus.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
Object.defineProperty(globalThis, 'localStorage', { configurable: true, writable: true, value: { getItem: () => null, setItem() {}, removeItem() {}, clear() {} } });
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] }, ssr: { noExternal: [/^@xterm\//] },
  plugins: [{
    name: 'no-terminal', enforce: 'pre',
    resolveId: (id: string) => (id.startsWith('@xterm/') ? '\0no-terminal' : undefined),
    load: (id: string) => (id === '\0no-terminal' ? 'const none = () => new Proxy(() => none(), { get: (_, key) => (key === Symbol.toPrimitive ? () => 0 : none()) }); export class Terminal { constructor() { return none(); } } export class FitAddon { constructor() { return none(); } }' : undefined),
  }],
});
const load = (path: string) => vite.ssrLoadModule(path);
const { useOfficeStore } = await load('/src/store/useOfficeStore.ts');
const { window, document } = openMiniPage();
Object.assign(window, { setInterval, clearInterval, setTimeout, clearTimeout });
Object.assign(document.documentElement, { dataset: {}, classList: { toggle() {}, add() {}, remove() {}, contains: () => false } });
class Observer { observe() {} unobserve() {} disconnect() {} }
Object.assign(globalThis, { ResizeObserver: Observer, MutationObserver: Observer, IntersectionObserver: Observer });
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { userAgent: 'node', platform: 'node', language: 'zh-CN' } });
Object.assign(globalThis, { fetch: async () => new Response('{}', { status: 200, headers: { 'Content-Type': 'application/json' } }) });
const { createRoot } = await import('react-dom/client');
await load('/src/components/heldKeys.ts');
const { LeftRail } = await load('/src/components/LeftRail.tsx');
const { RunningWorkLine } = await load('/src/components/RunningWorkLine.tsx');
const { OfficeDirectoryView } = await load('/src/components/OfficeDirectoryView.tsx');
const { TeamUsage } = await load('/src/components/TeamUsage.tsx');
const { ConversationHeader } = await load('/src/components/ConversationHeader.tsx');
const { Flow2DView } = await load('/src/components/Flow2DView.tsx');
const { DockedWorkspacePanel } = await load('/src/components/FloatingWorkspaceWindow.tsx');
const { InspectorPane } = await load('/src/components/InspectorPane.tsx');
const { DeliveryCard } = await load('/src/components/DeliveryBoard.tsx');
const { useOfficeData } = await load('/src/office3d/hooks/useOfficeData.ts');
const { memberStatus } = await load('/src/office3d/logic/members.ts');

const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
const user = new User(async () => { for (let n = 0; n < 8; n++) await new Promise((done) => setImmediate(done)); });
const h = React.createElement;
const all = (sel: string) => document.body.querySelectorAll(sel);
const find = (id: string) => document.querySelector(`[data-testid="${id}"]`);
const text = (el: PageElement | null | undefined) => el?.textContent.trim() ?? null;
let opened = 0;
const show = async (what: React.FC<any>, props: object = {}) => { app.render(h(what, { key: opened++, ...props })); await settle(); };
after(async () => { app.unmount(); await settle(); await vite.close(); });
afterEach(async () => { app.render(null); await settle(); useOfficeStore.setState({ threads: [], agents: [], sessions: [], deliveries: [], messages: [], impactFocus: null, deliveryFocus: null }); });

const crew = ['claude', 'codex', 'gemini'].map((id) => ({ id, name: id, displayName: id, kind: 'cli', installed: true, status: 'IDLE', isSupervisor: id === 'claude' }));
const task = (id: string, agentId: string, status: string, more: object = {}) => ({
  id, sessionId: 's', taskId: id, runId: 'r', title: id, agentId, agentName: agentId, status, progress: 20, targetFiles: [], attachments: [], logSnapshot: '', latestLine: '', executionSpec: '',
  attempt: 1, maxAttempts: 3, createdAt: 10, updatedAt: 10, worktreePath: '/w', ...more,
});
type Task = ReturnType<typeof task>;
const receipt = (more: object = {}) => ({
  sessionId: 's', runId: 'r', revision: 1, reason: 'ACTIVE', execution: 'working', review: 'waiting', integration: 'none', completed: 0, total: 1, authorized: [], verified: [], canCheck: false, attention: false, ...more,
});
const RETURNED = receipt({ reason: 'RETURNED', execution: 'returned', completed: 1 });
const MERGE = receipt({ reason: 'AWAITING_MERGE', execution: 'returned', review: 'passed', integration: 'pending', completed: 1, attention: true });
interface Scene { plan?: string; lead?: object; threads: Task[]; deliveries?: object[]; more?: object }
function set({ plan = 'EXECUTING', lead = {}, threads, deliveries = [], more = {} }: Scene) {
  const session = { id: 's', title: '对话', workspacePath: '/w', supervisorAgentId: 'claude', requirePlanApproval: true, createdAt: 1, updatedAt: 1, status: 'IDLE', planStatus: plan };
  useOfficeStore.setState({
    activeSession: session, sessions: [session], agents: [{ ...crew[0], ...lead }, crew[1], crew[2]], threads, deliveries, messages: [], skills: [], wsStatus: 'connected', leftRailExpanded: true, selectedRunId: 'latest',
    selectedThreadId: threads.at(-1)?.id ?? null, inspectorTab: 'terminal', inspectorOpen: true, stageFloatOpen: true, stageDisplayMode: 'docked', viewMode: 'list', impactFocus: null, deliveryFocus: null, ...more,
  });
}

/** What each place says of codex and of the leader, now. */
async function outlets() {
  const { threads, deliveries } = useOfficeStore.getState();
  const last = threads.at(-1);
  const mark = (el: PageElement | null) => el?.querySelector('[role="img"]')?.getAttribute('aria-label') ?? null;
  const out: Record<string, unknown> = {};
  await show(LeftRail);
  out.rail = mark(find('rail-cli-slot-codex'));
  out.leaderRail = mark(find('rail-cli-slot-claude'));
  await show(RunningWorkLine, { onShowPendingPlan() {}, onShowDelivery() {} });
  out.line = [mark(document.body), text(all('p')[0])];
  await show(Flow2DView);
  out.node = last && text(find(`node-status-${last.id}`));
  out.turns = last && find(`agent-task-node-${last.id}`)?.querySelectorAll('svg').some((svg) => /animate-spin/.test(svg.getAttribute('class') ?? ''));
  out.leaderNode = text(find('supervisor-node-status'));
  out.footer = text(find('flow-run-summary'))?.match(/运行实例 \d+ · 执行成员 \d+/)?.[0];
  await show(OfficeDirectoryView);
  out.chip = text(find('directory-agent-status-codex'));
  out.leaderChip = text(find('directory-agent-status-claude'));
  out.busy = text(find('directory-roster-filter-busy'));
  out.row = last && text(find(`directory-thread-row-${last.id}`));
  let office: any[] = [];
  await show(() => { office = useOfficeData().members; return null; });
  const said = (id: string) => { const m = office.find((x) => x.id === id); return m && memberStatus(m).label; };
  out.office = said('codex');
  out.leaderOffice = said('claude');
  await show(TeamUsage);
  out.usage = text(find('footer-agents-popover-trigger'));
  await show(ConversationHeader);
  out.light = all('span').some((el) => /ao-breathe/.test(el.getAttribute('class') ?? ''));
  await show(DockedWorkspacePanel);
  out.title = document.body.textContent.match(/(断开前 )?\d+ (件(在做|已暂停|可能部分停着|部分停着)|个在跑)/)?.[0] ?? null;
  await show(InspectorPane);
  out.output = text(find('terminal-live-status'))?.split('·')[0].trim();
  out.outputTurns = find('terminal-live-status')?.querySelectorAll('svg').some((svg) => /animate-spin/.test(svg.getAttribute('class') ?? ''));
  if (deliveries[0]) {
    await show(DeliveryCard, { item: deliveries[0] });
    out.card = [text(find('delivery-title')), document.body.textContent.match(/执行(.+?) \d\/\d/)?.[1]];
  }
  return out;
}

/** Of a member with one task in a run that is not over. The leader waits, or has nothing to do any more. */
interface Row {
  is: object; rail: string | null; line: RegExp; node: string; row: string; office: string; work: 0 | 1; title: string | null; output: string; card: string; word: string; leader: string;
}
const NAMED = '等待指定成员 codex（未就绪或不具备所需执行能力），请检查设置后恢复或取消';
const PART = { pids: [12], reason: '没放开' };
const LIVE = '实时输出传输中';
const TABLE: Record<ShownStatus, Row> = {
  PENDING: { is: { status: 'PENDING' }, rail: '等同事', line: /^「接口」排着队，还没开始/, node: '排队', row: '队列中', office: '等同事', work: 0, title: null, output: '还没开始', card: '还没开始，在排队', word: '排队中', leader: '等同事' },
  ASKING: { is: { status: 'PENDING', latestLine: NAMED }, rail: '等你', line: /^「接口」没有开始，等你决定/, node: '等你', row: '等你决定', office: '等你', work: 0, title: null, output: '还没开始，等你决定', card: '有任务等你决定', word: '等你决定', leader: '等同事' },
  DISPATCHING: { is: { status: 'DISPATCHING' }, rail: '在做', line: /^codex 正要开始「接口」/, node: '派发', row: '派发中', office: '在做', work: 1, title: '1 件在做', output: LIVE, card: '成员正在工作', word: '进行中', leader: '等同事' },
  RUNNING: { is: { status: 'RUNNING' }, rail: '在做', line: /^codex 在做「接口」/, node: '在做', row: '执行中', office: '在做', work: 1, title: '1 件在做', output: LIVE, card: '成员正在工作', word: '进行中', leader: '等同事' },
  REVIEWING: { is: { status: 'REVIEWING' }, rail: '等同事', line: /^codex 交了「接口」，在等验收/, node: '验收', row: '验收中', office: '验收中', work: 0, title: null, output: '做完了，在等验收', card: '活已交回，在等验收', word: '等验收', leader: '等同事' },
  REWORKING: { is: { status: 'REWORKING', attempt: 2 }, rail: '在做', line: /^codex 在重做「接口」/, node: '返工', row: '返工中', office: '返工中', work: 1, title: '1 件在做', output: LIVE, card: '成员正在工作', word: '进行中', leader: '等同事' },
  PAUSED: { is: { status: 'RUNNING', paused: true }, rail: '已暂停', line: /^codex 已暂停，「接口」停在半路/, node: '已暂停', row: '已暂停', office: '已暂停', work: 0, title: '1 件已暂停', output: '已暂停，没有新输出', card: '成员已暂停', word: '已暂停', leader: '等同事' },
  PARTLY: { is: { status: 'RUNNING', partlyPaused: PART }, rail: '部分停着', line: /^codex 的「接口」有一部分还停着/, node: '部分停着', row: '部分停着', office: '部分停着', work: 0, title: '1 件部分停着', output: '有一部分还停着，输出可能不全', card: '有成员部分停着', word: '部分停着', leader: '等同事' },
  MAYBE_PARTLY: { is: { status: 'RUNNING', partlyPaused: { ...PART, pids: [] } }, rail: '可能部分停着', line: /^codex 的「接口」可能有一部分还停着/, node: '可能部分停着', row: '可能部分停着', office: '可能部分停着', work: 0, title: '1 件可能部分停着', output: '可能有一部分还停着，输出可能不全', card: '有成员可能部分停着', word: '可能部分停着', leader: '等同事' },
  DONE: { is: { status: 'DONE' }, rail: null, line: /^这一轮还没结束，眼下没有人在做具体的事/, node: '完成', row: '已落地', office: '歇着', work: 0, title: null, output: '执行完成', card: '这一轮还没结束', word: '未结束', leader: '就绪' },
  ENDED: { is: { status: 'FAILED', reworkReason: '用户手动终止' }, rail: null, line: /^这一轮还没结束，眼下没有人在做具体的事/, node: '中止', row: '已中止', office: '歇着', work: 0, title: null, output: '已中止，没有新输出', card: '这一轮还没结束', word: '未结束', leader: '就绪' },
  FAILED: { is: { status: 'FAILED', reworkReason: '退出码 1' }, rail: '出错了', line: /^codex 的「接口」没做成/, node: '出错', row: '已失败', office: '出错了', work: 0, title: null, output: '执行异常结束', card: '有任务没做成', word: '有没做成的', leader: '就绪' },
};
const SIGN: Partial<Record<ShownStatus, null>> = { DONE: null, ENDED: null };

for (const [state, row] of Object.entries(TABLE) as [ShownStatus, Row][]) test(`${state}: every place says it, each in its words`, async () => {
  set({ threads: [task('接口', 'codex', 'RUNNING', row.is)], deliveries: [receipt()] });
  const o = await outlets();
  const [sign, line] = o.line as [string | null, string];
  assert.match(line, row.line);
  assert.match(String(o.row), new RegExp(`${row.row}`));
  assert.deepEqual({ ...o, line: sign, row: null }, {
    rail: row.rail, leaderRail: row.leader === '就绪' ? null : row.leader, line: state in SIGN ? null : row.rail, node: row.node, turns: row.work === 1, leaderNode: row.leader,
    footer: `运行实例 ${row.work} · 执行成员 ${row.work}`, chip: row.office, leaderChip: row.leader === '就绪' ? '歇着' : row.leader, busy: `执行中 (${row.work})`, row: null, office: row.office, leaderOffice: row.leader === '就绪' ? '歇着' : row.leader,
    usage: row.work ? '1 人在忙 · 3 人可用' : '3 人可用', light: row.work === 1, title: row.title, output: row.output, outputTurns: row.work === 1, card: [row.card, row.word],
  });
});

/** The three counts of who is at work, and the leader wherever it is named. */
const leaderOf = (o: Record<string, unknown>) => [o.leaderRail, o.leaderNode, o.leaderChip, o.leaderOffice];

test('the kernel leaves 等批准 and 规划中 on the leader: once the conversation is further, nobody says so any more', async () => {
  for (const left of ['AWAITING_PLAN_APPROVAL', 'PLANNING']) for (const plan of ['EXECUTING', 'IDLE', 'COMPLETED']) {
    const lead = { status: left, currentTaskTitle: '等待方案确认' }, what = `${plan}, ${left}`;
    set({ plan, lead, threads: [task('接口', 'codex', 'RUNNING')] });
    let o = await outlets();
    assert.deepEqual(leaderOf(o), ['等同事', '等同事', '等同事', '等同事'], what);
    assert.deepEqual([o.busy, o.usage, o.title], ['执行中 (1)', '1 人在忙 · 3 人可用', '1 件在做'], what);
    assert.match(String(o.line), /^在做,codex 在做「接口」/, what);
    // Merged, or handed in and not closed: nobody works.
    set({ plan, lead, threads: [task('接口', 'codex', 'DONE')], deliveries: [{ ...MERGE, reason: 'MERGED', integration: 'merged', attention: false }] });
    o = await outlets();
    assert.deepEqual(leaderOf(o), [null, plan === 'COMPLETED' ? '完成' : '就绪', '歇着', '歇着'], what);
    assert.deepEqual([o.busy, o.usage, o.title], ['执行中 (0)', '3 人可用', null], what);
    assert.doesNotMatch(String(o.line), /等你点头|在想怎么拆/, what);
    // What does wait for the user is not covered by it.
    set({ plan, lead, threads: [task('接口', 'codex', 'DONE')], deliveries: [receipt({ reason: 'CHECK_PERMISSION', execution: 'returned', review: 'blocked', completed: 1, attention: true })] });
    o = await outlets();
    assert.deepEqual([o.line, o.rail, o.node, o.office, o.output], [['等你', '有一步需要你处理一下'], '等你', '等你', '等你', '等你处理：待授权验证'], what);
  }
  // As long as the plan does wait, or is made, it is said.
  set({ plan: 'AWAITING_PLAN_APPROVAL', threads: [] });
  assert.deepEqual([...leaderOf(await outlets())], ['等你', '等你', '等你', '等你']);
  set({ plan: 'PLANNING', threads: [] });
  const o = await outlets();
  assert.deepEqual([...leaderOf(o), o.busy], ['在做', '规划', '在做', '在做', '执行中 (1)']);
});

test('all is handed in and the leader checks it: 在等验收 over the composer, 在验收 at the leader', async () => {
  for (const lead of [{}, { status: 'PLANNING' }, { status: 'AWAITING_PLAN_APPROVAL' }]) for (const item of [RETURNED, { ...RETURNED, reason: 'ACTIVE' }]) {
    set({ lead, threads: [task('接口', 'codex', 'DONE')], deliveries: [item] });
    const o = await outlets();
    assert.deepEqual(leaderOf(o), ['在验收', '在验收', '在验收', '在验收']);
    assert.deepEqual([o.line, o.card, o.busy, o.title, o.light], [['等同事', '活都交回来了，在等验收'], ['已回传，等待验收', '已回传'], '执行中 (1)', null, false]);
  }
});

test('what the kernel tells of a task while it runs does not name the run: its receipt and its round are found all the same', async () => {
  const plan = (id: string, titles: string[], timestamp: number, more: object = {}) => ({ id, sessionId: 's', type: 'PLAN_APPROVAL_CARD', content: '', timestamp,
    planPayload: { planId: id, status: 'APPROVED', runId: `run_${id}`, revisionCount: 0, proposedTasks: titles.map((title) => ({ id: title, title })), ...more } });
  const told = (thread: Task) => useOfficeStore.getState().handleWsEvent({ type: 'THREAD_UPDATED', thread });
  const bare = (id: string, status: string, more: object = {}) => ({ ...task(id, 'codex', status, { runId: undefined, createdAt: 50, ...more }) });
  const runs = () => useOfficeStore.getState().threads.map((t: Task) => t.runId);
  const messages = [plan('one', ['接口'], 5), plan('two', ['接口', '文档'], 40), plan('three', ['接口'], 60), plan('wait', ['别的'], 45, { status: 'PENDING', runId: undefined }), { ...plan('else', ['接口'], 49), sessionId: 'x' }];
  set({ threads: [], deliveries: [{ ...RETURNED, runId: 'run_two' }], more: { messages, scheduleRecoveryRefresh() {} } });
  told(bare('接口', 'RUNNING'));
  told(bare('别的', 'RUNNING'));
  assert.deepEqual(runs(), ['run_two', undefined], 'the last approved plan before it that has the task; for no plan, nothing is guessed');
  // What the conversation said when it was read stays, whatever the plans in view say.
  set({ threads: [task('接口', 'codex', 'RUNNING')], deliveries: [RETURNED], more: { messages: messages.slice(0, 3) } });
  told(bare('接口', 'DONE'));
  assert.deepEqual(runs(), ['r']);
  const said = await outlets();
  assert.deepEqual([(said.line as string[])[1], said.leaderChip], ['活都交回来了，在等验收', '在验收']);
});

test('without the kernel nothing turns, and what is shown is called from before', async () => {
  set({ threads: [task('接口', 'codex', 'RUNNING')], deliveries: [receipt()], more: { wsStatus: 'disconnected' } });
  const o = await outlets();
  assert.deepEqual([o.turns, o.outputTurns, o.light, o.rail, o.leaderRail], [false, false, false, null, null]);
  assert.deepEqual([o.node, o.leaderNode, o.output, o.title, o.usage], ['断开前：在做', '断开前：等同事', '断开前：在做', '断开前 1 个在跑', '断开前：1 人在忙']);
  assert.deepEqual([o.line, o.office, (o.card as string[])[0]], [[null, '断开前：codex 在做「接口」1 件事做完 0 件'], '离线', '断开前：成员正在工作']);
  await show(Flow2DView);
  assert.match(text(find('flow-run-summary'))!, /^断开前：任务 1/);
  assert.equal(all('animateMotion').length, 0, 'nothing runs along the edges');
  useOfficeStore.setState({ wsStatus: 'connected' });
  await settle();
  assert.match(text(find('node-status-接口'))!, /^在做$/);
  // Its receipt waits: also then.
  set({ plan: 'COMPLETED', threads: [task('接口', 'codex', 'DONE')], deliveries: [MERGE], more: { wsStatus: 'disconnected' } });
  assert.equal((await outlets()).output, '断开前：等你处理：待合入');
});

test('a task whose receipt waits for the user: 等你 over its output too', async () => {
  set({ plan: 'COMPLETED', threads: [task('接口', 'codex', 'DONE')], deliveries: [MERGE] });
  const o = await outlets();
  assert.deepEqual([o.rail, o.node, o.chip, o.office, o.output, o.busy], ['等你', '等你', '等你', '等你', '等你处理：待合入', '执行中 (0)']);
  assert.equal(find('terminal-live-status') === null, true);
  await show(InspectorPane);
  assert.equal(find('terminal-live-status')!.querySelector('[data-node-mark]')?.getAttribute('data-node-mark'), 'waiting');
  assert.doesNotMatch(document.body.textContent, /已落地|执行完成/);
});

test('an older run is looked at: what somebody is at now stays that of the newest, and the older one says that it is old', async () => {
  const old = { runId: 'old', createdAt: 1, updatedAt: 1 };
  const threads = [task('旧活', 'codex', 'FAILED', old), task('旧领', 'claude', 'DONE', old), task('旧问', 'nobody', 'PENDING', { ...old, latestLine: NAMED }), task('旧停', 'gemini', 'RUNNING', { ...old, paused: true }), task('接口', 'codex', 'RUNNING')];
  const now = async () => { const { rail, leaderRail, line, chip, leaderChip, busy, office, leaderOffice, usage, light, title } = await outlets(); return { rail, leaderRail, line, chip, leaderChip, busy, office, leaderOffice, usage, light, title }; };
  set({ threads });
  const newest = await now();
  assert.deepEqual([newest.rail, newest.leaderRail, newest.chip, newest.office, newest.busy, newest.title], ['在做', '等同事', '在做', '在做', '执行中 (1)', '1 件在做'], 'not the task of nobody that an older run left');
  for (const selectedRunId of ['old', 'all', 'r', 'gone']) { useOfficeStore.setState({ selectedRunId }); assert.deepEqual(await now(), newest, selectedRunId); }
  await show(DockedWorkspacePanel);
  assert.doesNotMatch(document.body.textContent, /件已暂停/, 'the title over the chart counts the newest run alone');
  // The chart of the older one.
  useOfficeStore.setState({ selectedRunId: 'old' });
  await show(Flow2DView);
  assert.deepEqual([text(find('node-status-旧活')), text(find('node-status-旧问')), text(find('supervisor-node-status'))], ['那一轮：出错', '那一轮：等你', '那一轮：完成']);
  assert.match(text(find('past-round'))!, /^第 1 轮（不是最新一轮）回到最新一轮$/);
  assert.equal(find('past-round')!.querySelectorAll('svg').length, 2, 'a sign of its own, not only words and the one of the button');
  await user.mouse(find('past-round-back')!);
  assert.deepEqual([useOfficeStore.getState().selectedRunId, find('past-round') === null, text(find('node-status-接口')), text(find('supervisor-node-status'))], ['latest', true, '在做', '等同事']);
  // All of them: only the newest is now, and the leader is at what it is at now.
  useOfficeStore.setState({ selectedRunId: 'all' });
  await settle();
  assert.deepEqual([text(find('node-status-旧活')), text(find('node-status-接口')), text(find('supervisor-node-status'))], ['第 1 轮：出错', '在做', '等同事']);
  // Chosen by name, it is still the newest.
  useOfficeStore.setState({ selectedRunId: 'r' });
  await settle();
  assert.deepEqual([find('past-round') === null, text(find('node-status-接口'))], [true, '在做']);
  // The leader of an older run who had no task there; one whose receipt still waits.
  set({ threads: [threads[0], threads.at(-1)!], more: { selectedRunId: 'old' } });
  await show(Flow2DView);
  assert.equal(text(find('supervisor-node-status')), '那一轮：带队');
  set({ threads: [task('旧活', 'codex', 'DONE', old), threads.at(-1)!], deliveries: [{ ...MERGE, runId: 'old' }], more: { selectedRunId: 'old' } });
  await show(Flow2DView);
  assert.deepEqual([text(find('node-status-旧活')), text(find('supervisor-node-status'))], ['那一轮：等你', '那一轮：等你']);
  // The receipt that led there, and the output of its task.
  await show(DeliveryCard, { item: { ...MERGE, runId: 'old' } });
  assert.match(text(find('past-round'))!, /^第 1 轮（不是最新一轮）回到最新一轮$/);
  await show(DeliveryCard, { item: { ...MERGE, runId: 'r' } });
  assert.equal(find('past-round') === null, true);
  useOfficeStore.setState({ selectedThreadId: '旧活' });
  await show(InspectorPane);
  assert.equal(text(find('past-round')), '第 1 轮（不是最新一轮）');
  assert.match(document.body.textContent, /那一轮：等你/);
});

test('the receipt of a run that goes on says what goes on', async () => {
  const done = task('文档', 'gemini', 'DONE');
  for (const [threads, title, word] of [
    [[done, task('接口', 'codex', 'PENDING', { latestLine: NAMED })], '有任务等你决定', '等你决定'],
    [[task('接口', 'codex', 'FAILED'), task('文档', 'gemini', 'RUNNING')], '有任务没做成', '有没做成的'],
    [[task('接口', 'codex', 'RUNNING', { paused: true }), task('文档', 'gemini', 'RUNNING')], '成员正在工作', '进行中'],
    [[done, task('别的', 'codex', 'RUNNING', { runId: 'other' })], '这一轮还没结束', '未结束'],
    [[], '这一轮还没结束', '未结束'],
  ] as [Task[], string, string][]) {
    set({ threads });
    await show(DeliveryCard, { item: receipt({ completed: 1, total: 2 }) });
    assert.deepEqual([text(find('delivery-title')), document.body.textContent.match(/执行(.+?) 1\/2/)?.[1]], [title, word]);
  }
});

test('counts: a paused one, one that waits for its turn, a member of whom a part may stand, one who is not there', async () => {
  set({ threads: [task('接口', 'codex', 'RUNNING', { paused: true }), task('文档', 'gemini', 'RUNNING')] });
  await show(DockedWorkspacePanel);
  assert.match(document.body.textContent, /1 件在做 · 1 件已暂停/);
  set({ threads: [task('接口', 'codex', 'PENDING'), task('文档', 'gemini', 'RUNNING')] });
  await show(Flow2DView);
  assert.match(text(find('flow-run-summary'))!, /^任务 2 · 运行实例 1 · 执行成员 1 · 等待 1/);
  // The plan is over and something is left: the leader is not called done.
  set({ plan: 'COMPLETED', threads: [task('接口', 'claude', 'FAILED')] });
  await show(Flow2DView);
  assert.equal(text(find('supervisor-node-status')), '出错了');
  set({ threads: [task('接口', 'codex', 'RUNNING', { partlyPaused: { ...PART, pids: [] } }), task('文档', 'gemini', 'DONE')] });
  useOfficeStore.setState({ agents: [crew[0], crew[1], { ...crew[2], installed: false, status: 'OFFLINE' }, { ...crew[2], id: 'web', name: 'web', displayName: 'web', kind: 'api', installed: false, status: 'OFFLINE' }] });
  await show(TeamUsage);
  await user.mouse(find('footer-agents-popover-trigger')!);
  assert.match(text(find('footer-agent-quota-codex'))!, /可能部分停着/);
  assert.equal(find('footer-agent-quota-codex')!.querySelector('[role="img"]')?.getAttribute('aria-label'), '可能部分停着');
  assert.deepEqual(['codex', 'gemini'].map((id) => !!find(`footer-agent-quota-${id}`)!.querySelector('[data-absent]')), [false, true], 'whose tool is gone, and who has worked');
  await show(LeftRail);
  assert.deepEqual(['codex', 'web'].map((id) => !!find(`rail-cli-slot-${id}`)!.querySelector('[data-absent]')), [false, true], 'an online model that is not set up');
});
