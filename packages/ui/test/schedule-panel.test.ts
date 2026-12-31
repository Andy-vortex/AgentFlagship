// Block O4f: the scheduled-task panel, the badge, the marks in the conversation and on the plan card. Real components on
// the small page of fixtures/miniPage.ts with the page's real keys; the kernel is a stand-in for fetch that keeps tasks
// and answers as crates/kernel/src/schedule/routes.rs does. With the real kernel: scripts/verify-schedule-browser.py.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, afterEach, beforeEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { ScheduleRunView, ScheduleView } from '@agent-office/shared';
import { PageElement, PageEvent, User, openMiniPage, settle } from './fixtures/miniPage.ts';
import { FIXTURE_SCHEDULE_RUNS, createFixtureSchedule } from '../src/schedule/fixture.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
const kept = new Map<string, string>();
Object.defineProperty(globalThis, 'localStorage', { configurable: true, writable: true, value: {
  getItem: (key: string) => kept.get(key) ?? null, setItem: (key: string, value: string) => { kept.set(key, value); }, removeItem: (key: string) => { kept.delete(key); }, clear: () => kept.clear(),
} });
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
const load = (path: string) => vite.ssrLoadModule(path);
const { PROTOCOL_VERSION } = await load('@agent-office/shared');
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
const { createRoot } = await import('react-dom/client');
await load('/src/components/heldKeys.ts');
const { kernelVersion, setKernelSession } = await load('/src/api/session.ts');
setKernelSession('A'.repeat(43));
const { useScheduleStore } = await load('/src/schedule/store.ts');
const { ScheduleEntry } = await load('/src/components/schedule/ScheduleEntry.tsx');
const { TimelineMessage } = await load('/src/components/ChatTimeline.tsx');
const { PlanApprovalCard } = await load('/src/components/PlanCards.tsx');

// ---- the kernel
interface Kernel { tasks: ScheduleView[]; runs: Record<string, ScheduleRunView[]>; sent: Array<[string, string, Record<string, unknown> | undefined]>; reads: number; refuse: [number, object] | null; hold: Array<() => void> | null }
let kernel: Kernel;
const session = { id: 's', title: '对话', workspacePath: '/w', supervisorAgentId: 'claude', requirePlanApproval: true, planStatus: 'IDLE', progress: 0, createdAt: 1, updatedAt: 1 };
const agents = [
  { id: 'claude', name: 'claude', displayName: 'Claude Code', kind: 'cli', installed: true, status: 'IDLE', isSupervisor: true, progress: 0 },
  { id: 'gpt', name: 'gpt', displayName: '在线甲', kind: 'api', installed: true, status: 'IDLE', isSupervisor: false, progress: 0 },
];
const ID = 'sch_3f9a0c1d2e4b5a61';
const one = (more: Partial<ScheduleView> = {}) => createFixtureSchedule({ sessionId: 's', ...more });
const row = (more: Partial<ScheduleRunView>): ScheduleRunView => ({ ...FIXTURE_SCHEDULE_RUNS[ID][1], ...more });

Object.assign(globalThis, { fetch: async (path: string, init: RequestInit = {}): Promise<Response> => {
  const json = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status, headers: { 'Content-Type': 'application/json' } });
  const method = init.method ?? 'GET', body = init.body ? JSON.parse(String(init.body)) as Record<string, unknown> : undefined;
  if (path === '/api/health') return json({ ok: true, protocolVersion: PROTOCOL_VERSION });
  if (method !== 'GET') {
    kernel.sent.push([method, path, body]);
    if (kernel.hold) await new Promise<void>((done) => kernel.hold!.push(done));
    if (kernel.refuse) return json(kernel.refuse[1], kernel.refuse[0]);
  }
  if (path === '/api/sessions/s/schedules') {
    if (method === 'GET') { kernel.reads += 1; return json({ schedules: kernel.tasks }); }
    const made = one({ ...(body as Partial<ScheduleView>), id: `sch_${String(kernel.tasks.length).padStart(16, 'f')}`, costAckAt: 5 });
    kernel.tasks.push(made); kernel.runs[made.id] = [];
    return json({ schedule: made }, 201);
  }
  const [, id, rest] = /^\/api\/schedules\/(\w+)(\/\w+)?/.exec(path) ?? [];
  const task = kernel.tasks.find((t) => t.id === id);
  if (id && !task) return json({ error: '定时任务不存在', code: 'SCHEDULE_NOT_FOUND' }, 404);
  if (task && rest === '/runs') {
    const cursor = Number(new URL(path, 'http://x').searchParams.get('cursor') ?? Infinity);
    const left = kernel.runs[id].filter((r) => r.runNumber < cursor), page = left.slice(0, 20);
    return json({ runs: page, nextCursor: left.length > 20 ? String(page.at(-1)!.runNumber) : null });
  }
  if (task && rest === '/run') { const run = kernel.runs[id][0]; return json({ run }); }
  if (task && method === 'DELETE') { kernel.tasks = kernel.tasks.filter((t) => t !== task); return json({ ok: true }); }
  if (task && method === 'PATCH') { const { costAck, ...plain } = body!; Object.assign(task, plain, costAck ? { costAckAt: 6 } : {}); return json({ schedule: task }); }
  if (path.includes('/card')) return json({ digest: 'what-was-shown', kind: 'git', project: null, volume: { writeBack: 'unknown', fileSystem: null }, cost: { workerConcurrency: 3 }, routes: {}, limits: null });
  if (path.startsWith('/api/messages/')) return json({ found: true, messages: [{ messageId: /messages\/(\w+)/.exec(path)![1], senderName: path.includes('m_far') ? '定时任务·远处的' : '我' }] });
  return json({});
} });

// ---- the page
const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
const h = React.createElement;
const user = new User();
const all = (id: string) => document.body.querySelectorAll(`[data-testid="${id}"]`);
const tid = (id: string, nth = 0): PageElement => { const el = all(id)[nth]; assert.equal(!!el, true, `${id} #${nth} is there`); return el; };
const none = (id: string) => assert.equal(all(id).length, 0, `no ${id}`);
const press = (id: string, nth = 0) => user.mouse(tid(id, nth));
let pointerSeq = 0;
const deliberatePress = async (id: string, nth = 0) => {
  await advanceGuard(600);
  const el = tid(id, nth);
  const x = ++pointerSeq % 2 === 0 ? 20 : 80;
  document.body.dispatchEvent(new PageEvent('pointermove', { pointerType: 'mouse', clientX: x - 10, clientY: 10, screenX: x - 10, screenY: 10 }));
  await user.move(x, 12);
  el.dispatchEvent(new PageEvent('pointermove', { pointerType: 'mouse', clientX: x, clientY: 12, screenX: x, screenY: 12 }));
  await press(id, nth);
};
const focused = () => (document.activeElement as PageElement).getAttribute('data-testid');
/** What a click on a box or a radio does in a browser. */
async function tick(id: string) {
  const box = tid(id) as PageElement & { checked?: boolean };
  box.checked = box.type === 'radio' ? true : !box.checked;
  box.dispatchEvent(new PageEvent('click', { detail: 1, button: 0 }));
  await settle();
}
const field = (name: string): PageElement => { const el = document.body.querySelector(`[data-field="${name}"]`); assert.equal(!!el, true, `field ${name}`); return el!; };
const sent = (): Kernel['sent'] => kernel.sent;
const writes = () => sent().map(([method, path]) => `${method} ${path}`);

async function start(tasks: ScheduleView[] = [], runs: Kernel['runs'] = {}, how: { approval?: boolean; supervisor?: string } = {}) {
  kernel = { tasks, runs: { ...Object.fromEntries(tasks.map((t) => [t.id, []])), ...runs }, sent: [], reads: 0, refuse: null, hold: null };
  await kernelVersion.matches();
  useOfficeStore.setState({ activeSession: { ...session, requirePlanApproval: how.approval ?? true, supervisorAgentId: how.supervisor ?? 'claude' }, agents, wsStatus: 'connected', messages: [], errorBanner: null });
  app.render(h(ScheduleEntry));
  await settle();
}
const openPanel = async (...how: Parameters<typeof start>) => { await start(...how); await press('schedule-entry'); };

beforeEach(() => { kept.clear(); useScheduleStore.setState({ sessionId: null, status: 'idle', schedules: [], runs: {}, seen: {}, error: null }); });
afterEach(async () => {
  for (const key of ['Enter', ' ']) await user.up(key);
  kernel.hold?.forEach((go) => go());
  app.render(null);
  await settle();
});
after(async () => { app.unmount(); await settle(); await vite.close(); });

// ---- line 1 and 4: no yes on the user's behalf, no way around a limit
test('line 1: the whole panel, list and form, offers no way to let a plan through, and sends nothing that would', async () => {
  await openPanel([one(), one({ id: 'sch_0000000000000002', name: '停着的', enabled: false, nextRunAt: null })]);
  const words = () => tid('schedule-panel').querySelectorAll('button').concat(tid('schedule-panel').querySelectorAll('label'), tid('schedule-panel').querySelectorAll('option'))
    .map((el) => el.textContent.trim() || el.getAttribute('aria-label') || '');
  const list = words();
  await press('schedule-new');
  const form = words();
  for (const said of [...list, ...form]) assert.doesNotMatch(said, /批准|确认方案|不用问|跳过方案|忽略|绕过|提高|上限/, said);
  assert.match(tid('schedule-cost').textContent, /方案每次都等你亲自确认/);
  await user.write(field('name'), '早会');
  await user.write(field('content'), '汇总进展');
  await tick('schedule-cost-ack');
  await press('schedule-form-save');
  assert.deepEqual(sent(), [['POST', '/api/sessions/s/schedules', { name: '早会', content: '汇总进展', spec: { kind: 'daily', time: '09:00' }, missedPolicy: 'skip', graceMinutes: 0, costAck: true }]]);
  none('schedule-form');
  assert.equal(all('schedule-card').length, 3);
  assert.match(tid('schedule-rules').textContent, /没有“到点自动批准”/);
});

test('line 1: a plan a task began waits like any other; the yes is a click on the card and carries what it showed', async () => {
  await start();
  const origin = { id: 'm_origin', sessionId: 's', senderId: 'user', senderName: '定时任务·早会', type: 'USER_TEXT', content: '汇总进展', timestamp: 1, source: { kind: 'schedule', scheduleId: ID, name: '早会' } };
  const card = (originMessageId?: string) => {
    const plan = { planId: 'p', planMarkdown: '', revisionCount: 0, status: 'PENDING', originMessageId, proposedTasks: [{ id: 't', title: '汇总', agentId: 'claude', targetFiles: [], executionSpec: '' }] };
    return h(PlanApprovalCard, { plan, message: { id: 'm_card', sessionId: 's', senderId: 'claude', senderName: '主控', type: 'PLAN_APPROVAL_CARD', content: '', timestamp: 2, planPayload: plan } });
  };
  useOfficeStore.setState({ messages: [origin, { ...origin, id: 'm_own', source: undefined, senderName: '我' }] });
  app.render(card('m_origin'));
  await settle();
  assert.match(tid('plan-scheduled').textContent, /^定时发起 · 早会$/);
  assert.match(document.body.textContent, /等你点头/);
  assert.deepEqual(sent(), [], 'nothing is agreed to without a click');
  const yes = document.body.querySelectorAll('button').find((b) => b.textContent.includes('确认方案，立即派发'))!;
  assert.equal(document.activeElement === yes, false);
  await advanceGuard(600);
  const b = yes.getBoundingClientRect();
  const x = b.left + b.width / 2, y = b.top + b.height / 2;
  document.body.dispatchEvent(new PageEvent('pointermove', { pointerType: 'mouse', clientX: 500, clientY: 500, screenX: 500, screenY: 500 }));
  await user.move(x, y);
  yes.dispatchEvent(new PageEvent('pointermove', { pointerType: 'mouse', clientX: x, clientY: y, screenX: x, screenY: y }));
  await user.mouse(yes);
  assert.equal(sent().length, 1);
  assert.match(sent()[0][1], /\/plan\/approve$/);
  assert.equal(sent()[0][2]!.shown, 'what-was-shown');

  app.render(card('m_own'));
  await settle();
  none('plan-scheduled');
  // The sentence is in a part of the history that is not loaded.
  app.render(card('m_far'));
  await settle();
  assert.match(tid('plan-scheduled').textContent, /远处的/);
  app.render(card('m_other'));
  await settle();
  none('plan-scheduled');
});

test('line 4: with plan approval off the panel says that nothing will be sent and how to change that; it does not offer to go on without', async () => {
  await openPanel([one()], {}, { approval: false });
  assert.match(tid('schedule-approval-off').textContent, /关着“先给我看方案”.*不会在这里发送.*打开“先给我看方案”/);
  assert.equal(tid('schedule-standing').textContent, '到点会跳过');
  assert.match(tid('schedule-next').textContent, /会跳过/);
  assert.doesNotMatch(tid('schedule-next').textContent, /发出/);
});

test('line 4: at the limit of a conversation the button is off and the words say why', async () => {
  await openPanel(Array.from({ length: 5 }, (_, i) => one({ id: `sch_000000000000000${i}` })));
  assert.equal(tid('schedule-new').hasAttribute('disabled'), true);
  assert.match(tid('schedule-panel').textContent, /已经有 5 个，到上限了/);
});

// ---- line 2: not the user's words of now
test('line 2: a scheduled message is marked with the task and the time, never as 「你」; the user\'s own stays as it was', async () => {
  await start();
  const message = { id: 'm1', sessionId: 's', senderId: 'user', senderName: '定时任务·早会', type: 'USER_TEXT', content: '汇总进展', timestamp: new Date(2026, 11, 29, 9, 0, 7).getTime() };
  app.render(h(TimelineMessage, { msg: { ...message, source: { kind: 'schedule', scheduleId: ID, name: '早会' } } }));
  await settle();
  const said = tid('scheduled-message');
  assert.equal(tid('scheduled-chip').textContent, '定时发起 · 早会');
  assert.equal(said.querySelectorAll('span').some((s) => s.textContent === '你'), false);
  assert.equal(said.querySelector('time')!.getAttribute('title'), '2026-12-29 09:00:07');
  // Deleted, or without a name: still marked.
  app.render(h(TimelineMessage, { msg: { ...message, source: { kind: 'schedule', scheduleId: 'gone', name: '' } } }));
  await settle();
  assert.equal(tid('scheduled-chip').textContent, '定时发起');
  app.render(h(TimelineMessage, { msg: message }));
  await settle();
  none('scheduled-message');
  assert.equal(container.querySelectorAll('span').some((s) => s.textContent === '你'), true);
});

// ---- line 3: refusals
test('line 3: a run that was skipped says why, as the kernel said it, and what to do', async () => {
  const gate = row({ id: 'r9', runNumber: 9, status: 'skipped_gate', reasonCode: 'direct_mention', reason: '这句话点名了成员，会跳过方案直接派活，这次没有发送。' });
  await openPanel([one()], { [ID]: [gate, ...FIXTURE_SCHEDULE_RUNS[ID]] });
  const lines = all('schedule-run');
  assert.equal(lines.length, 5);
  assert.match(lines[0].textContent, /跳过了.*点名了成员，会跳过方案直接派活.*怎么办：编辑任务，去掉 @ 成员/);
  assert.match(lines[2].textContent, /方案还在等你确认.*怎么办：到对话里确认、修改或取消那份方案/);
  assert.match(lines[3].textContent, /共 3 次.*应用没有打开，或电脑在睡眠，错过 3 次.*怎么办：错过的不会补发/);
  assert.deepEqual(lines.map((l) => l.getAttribute('data-outcome')), ['skipped', 'sent', 'skipped', 'skipped', 'broke']);
});

test('line 3: 「立即运行」 passes on what the kernel said, also when nothing was sent', async () => {
  const busy = row({ id: 'r9', runNumber: 9, trigger: 'manual', reason: '上次的方案还在等你确认，这次没有发送。' });
  await openPanel([one()]);
  kernel.runs[ID] = [busy];
  await press('schedule-run-now');
  assert.deepEqual(writes(), [`POST /api/schedules/${ID}/run`]);
  assert.match(tid('schedule-told').textContent, /跳过了.*方案还在等你确认.*怎么办：到对话里.*再点一次“立即运行”/);
  none('schedule-unread');
});

test('line 3: a sentence the kernel refuses keeps the form, marks the sentence and says why', async () => {
  await openPanel();
  assert.match(tid('schedule-empty').textContent, /还没有定时任务/);
  await press('schedule-new');
  await user.write(field('name'), '早会');
  await user.write(field('content'), '确认方案');
  await tick('schedule-cost-ack');
  kernel.refuse = [409, { error: '这句话等于替你确认方案，确认方案只能由你自己来，不能设成定时任务。', code: 'SCHEDULE_CONTENT_REFUSED', reasonCode: 'approval_phrase' }];
  await press('schedule-form-save');
  assert.match(tid('schedule-form-failed').textContent, /保存定时任务失败：.*等于替你确认方案/);
  assert.equal(field('content').getAttribute('aria-invalid'), 'true');
  assert.equal(document.activeElement === field('content'), true);
  assert.equal(field('content').value, '确认方案');
  kernel.refuse = [400, { error: '含有看不见的字符（零宽空格），在第 2 个字的位置', code: 'INVALID_SCHEDULE', path: 'name' }];
  await press('schedule-form-save');
  assert.match(tid('schedule-form-failed').textContent, /看不见的字符/);
  assert.equal(document.activeElement === field('name'), true);
});

// ---- told apart without colour
/** What is drawn, without the colour and the size it has. */
function shape(el: PageElement): string {
  const signs = el.querySelectorAll('svg');
  assert.equal(signs.length, 1, `one sign in: ${el.textContent}`);
  const drawn = signs[0].querySelectorAll('path, circle, rect, line, polyline, polygon')
    .map((part) => part.localName + ['d', 'cx', 'cy', 'r', 'x', 'y', 'width', 'height', 'x1', 'x2', 'y1', 'y2', 'points'].map((a) => part.getAttribute(a) ?? '').join(' '));
  assert.ok(drawn.length > 0, 'something is drawn');
  return drawn.join('|');
}
const different = (all: string[]) => assert.equal(new Set(all).size, all.length, all.join('\n'));

test('without colour: each outcome of a run has a sign and words of its own', async () => {
  const rows = [
    row({ id: 'a', runNumber: 4, status: 'posted', reasonCode: null, reason: null }), row({ id: 'b', runNumber: 3, status: 'posted', reasonCode: 'turn_failed', reason: '断了' }),
    row({ id: 'c', runNumber: 2 }), row({ id: 'd', runNumber: 1, status: 'failed', reasonCode: 'post_failed', reason: '没写进去' }),
  ];
  await openPanel([one()], { [ID]: rows });
  const lines = all('schedule-run');
  assert.deepEqual(lines.map((l) => l.getAttribute('data-outcome')), ['sent', 'broke', 'skipped', 'failed']);
  different(lines.map(shape));
  different(lines.map((l) => l.querySelectorAll('span')[0].textContent));
});

test('without colour: on, off and "will be skipped" each have a sign and words of their own', async () => {
  await openPanel([one(), one({ id: 'sch_0000000000000002', enabled: false, nextRunAt: null }), one({ id: 'sch_0000000000000003', costAckAt: null })]);
  const standings = all('schedule-standing');
  assert.deepEqual(standings.map((s) => s.textContent), ['已启用', '已停用', '到点会跳过']);
  different(standings.map(shape));
});

test('without colour: the marks on a scheduled message and on its plan have a sign and words, and a frame', async () => {
  await start();
  const origin = { id: 'm_origin', sessionId: 's', senderId: 'user', senderName: '定时任务·早会', type: 'USER_TEXT', content: '汇总进展', timestamp: 1, source: { kind: 'schedule', scheduleId: ID, name: '早会' } };
  const plan = { planId: 'p', planMarkdown: '', revisionCount: 0, status: 'PENDING', originMessageId: 'm_origin', proposedTasks: [] };
  useOfficeStore.setState({ messages: [origin] });
  app.render(h('div', null, h(TimelineMessage, { msg: origin }), h(PlanApprovalCard, { plan, message: { id: 'm_card', sessionId: 's', senderId: 'claude', senderName: '主控', type: 'PLAN_APPROVAL_CARD', content: '', timestamp: 2, planPayload: plan } })));
  await settle();
  const marks = [tid('scheduled-chip'), tid('plan-scheduled')];
  assert.equal(shape(marks[0]), shape(marks[1]), 'the same sign in both places');
  for (const mark of marks) {
    assert.equal(mark.textContent, '定时发起 · 早会');
    assert.match(mark.getAttribute('class')!, /(^| )border( |$)/);
  }
});

// ---- what will happen, truthfully
const card = (status: string) => ({ id: 'm_card', sessionId: 's', senderId: 'claude', senderName: '主控', type: 'PLAN_APPROVAL_CARD', content: '', timestamp: 2, planPayload: { planId: 'p', planMarkdown: '', revisionCount: 0, status, proposedTasks: [] } });

test('truth: while a plan waits for the user no run is promised, and the panel says why and when it goes on', async () => {
  for (const nextRunAt of [Date.now() - 1000, Date.now() + 3_600_000]) {
    await openPanel([one({ nextRunAt })]);
    assert.equal(tid('schedule-standing').textContent, '已启用');
    assert.match(tid('schedule-next').textContent, /分钟内发出$/);
    useOfficeStore.setState({ messages: [card('PENDING')] });
    await settle();
    assert.equal(tid('schedule-standing').textContent, '到点会跳过');
    assert.match(tid('schedule-next').textContent, /会跳过/);
    assert.doesNotMatch(tid('schedule-next').textContent, /发出/);
    assert.match(tid('schedule-plan-waits').textContent, /有方案在等你确认.*不发，也不补发.*之后到点的才会发/);
    useOfficeStore.setState({ messages: [card('APPROVED')], activeSession: { ...session, planStatus: 'EXECUTING' } });
    await settle();
    none('schedule-plan-waits');
    assert.match(tid('schedule-next').textContent, /手上的事还没做完就跳过$/);
    app.render(null);
    await settle();
  }
});

test('truth: a run made up for a missed slot says that, and when it was sent', async () => {
  const day = (hour: number, minute: number) => new Date(2026, 11, 20, hour, minute).getTime();
  await openPanel([one()], { [ID]: [row({ id: 'a', status: 'posted', reasonCode: null, reason: null, occurrences: 1, scheduledFor: day(10, 0), createdAt: day(11, 30) })] });
  await press('schedule-history');
  assert.match(tid('schedule-run').textContent, /已发送 · .*10:00 · 错过后补发，实际 .*11:30 发出/);
});

test('truth: another supervisor while the edit form is open takes the yes to the cost back there too', async () => {
  await openPanel([one()]);
  await press('schedule-edit');
  assert.match(tid('schedule-cost').textContent, /你已经确认过费用/);
  const reads = kernel.reads;
  // The kernel: the yes was about the one before.
  kernel.tasks = [one({ costAckAt: null })];
  useOfficeStore.setState({ activeSession: { ...session, supervisorAgentId: 'gpt' } });
  await settle();
  assert.equal(kernel.reads, reads + 1, 'the tasks are read again');
  assert.doesNotMatch(tid('schedule-cost').textContent, /已经确认过/);
  assert.equal(!!(tid('schedule-cost-ack') as PageElement & { checked?: boolean }).checked, false);
  await user.write(field('name'), '新名字');
  await press('schedule-form-save');
  assert.deepEqual(kernel.sent, []);
  assert.equal(focused(), 'schedule-cost-ack');
});

test('a double click in the panel presses once: the second one does not fall on what has come under the pointer', async () => {
  await openPanel([one()]);
  // The list gives way to the form; what stands in the button's place then gets the second click.
  await user.mouse(tid('schedule-new'), 1);
  await user.mouse(tid('schedule-form-cancel'), 2);
  assert.equal(all('schedule-form').length, 1);
});

// ---- line 5: questions
for (const [what, opener, sends] of [['删除', 'schedule-delete', 'DELETE'], ['停用', 'schedule-disable', 'PATCH']] as const) {
  test(`line 5: ${what} asks first, with the focus on the button that changes nothing; a held Enter does not say yes`, async () => {
    await openPanel([one()]);
    tid(opener).focus();
    await user.down('Enter');
    assert.equal(focused(), 'schedule-confirm-no');
    await user.keep('Enter', true);
    await user.keep('Enter', false);
    assert.deepEqual(sent(), [], 'still held');
    assert.equal(all('schedule-confirm').length, 1, 'and the question still stands');
    await user.up('Enter');
    await user.tap('Enter');
    none('schedule-confirm');
    assert.deepEqual(sent(), [], 'Enter changed nothing');
    assert.equal(all('schedule-card').length, 1);

    await press(opener);
    await deliberatePress('schedule-confirm-yes');
    assert.deepEqual(sent().map(([method, , body]) => [method, body]), [[sends, sends === 'PATCH' ? { enabled: false } : undefined]]);
    none('schedule-confirm');
    if (sends === 'DELETE') none('schedule-card');
    else assert.equal(tid('schedule-standing').textContent, '已停用');
  });
}

test('line 5: a question the kernel does not follow stays open and says what still holds', async () => {
  await openPanel([one()]);
  await press('schedule-disable');
  kernel.refuse = [500, { error: 'boom', code: 'INTERNAL_ERROR' }];
  await deliberatePress('schedule-confirm-yes');
  assert.match(tid('refusal').textContent, /停用定时任务失败.*任务还启用着/);
  assert.equal(tid('schedule-standing').textContent, '已启用');
});

// ---- a sentence that was not begun (O4h)
const held = (status = 'PENDING', trigger = 'scheduled') => {
  const plan = { planId: 'p', planMarkdown: '', revisionCount: 0, status, originMessageId: 'm_origin', originalGoal: '今天怎么样', proposedTasks: [], heldTurn: { reason: 'supervisor_not_read_only', trigger, supervisorId: 'codex', supervisorName: 'Codex' } };
  return { id: 'm_card', sessionId: 's', senderId: 'codex', senderName: 'Codex', type: 'PLAN_APPROVAL_CARD', content: '', timestamp: 2, planPayload: plan };
};
const showHeld = async (status?: string, trigger?: string) => {
  const message = held(status, trigger);
  const origin = { id: 'm_origin', sessionId: 's', senderId: 'user', senderName: '定时任务·早会', type: 'USER_TEXT', content: '今天怎么样', timestamp: 1, source: { kind: 'schedule', scheduleId: ID, name: '早会' } };
  useOfficeStore.setState({ messages: [origin, message] });
  app.render(h('div', null, h(ScheduleEntry), h(PlanApprovalCard, { plan: message.planPayload, message })));
  await settle();
};

test('held: the card says what fell due, why nothing began and where to begin; only a click begins it, once', async () => {
  await start();
  await showHeld();
  const card = tid('held-turn');
  assert.match(card.textContent, /定时发起 · 早会/);
  assert.match(card.textContent, /到点了.*今天怎么样.*没法保证「Codex」只读.*没有调用它.*现在开始.*都会跳过/);
  assert.equal(/重新规划|确认方案|提交修订/.test(card.textContent), false, 'it is no plan');
  assert.match(tid('held-turn-state').textContent, /没有自动开始，等你点/);
  assert.equal(tid('held-turn-state').querySelectorAll('svg').length, 1, 'a sign beside the words');
  assert.equal(document.activeElement === tid('held-turn-start'), false);
  assert.deepEqual(sent(), []);

  // A key that is held since before the focus came here begins nothing.
  await user.down('Enter');
  tid('held-turn-start').focus();
  await user.keep('Enter', true);
  await user.up('Enter');
  assert.deepEqual(sent(), []);

  kernel.hold = [];
  await deliberatePress('held-turn-start');
  await press('held-turn-start');
  assert.deepEqual(sent(), [['POST', '/api/sessions/s/plan/approve', { planId: 'p', messageId: 'm_card', revisionCount: 0 }]]);
});

test('held: 立即运行 is told as the click of the user, not as a time that came', async () => {
  await start();
  await showHeld('PENDING', 'manual');
  const { textContent } = tid('held-turn');
  assert.match(textContent, /你点了“立即运行”，这句话还没有开始.*今天怎么样.*你点“现在开始”之前没有调用它/);
  assert.equal(textContent.includes('到点了'), false, textContent);
});

test('held: it can be put away; what became of it is told by a sign and words, without buttons', async () => {
  await start();
  await showHeld();
  await press('held-turn-drop');
  assert.deepEqual(writes(), ['POST /api/sessions/s/plan/cancel']);
  const signs = [shape(tid('held-turn-state'))];
  for (const [status, words] of [['APPROVED', '你点了开始'], ['CANCELLED', '没有开始，你收起了']] as const) {
    await showHeld(status);
    assert.equal(tid('held-turn-state').textContent, words);
    none('held-turn-start');
    none('held-turn-drop');
    signs.push(shape(tid('held-turn-state')));
  }
  assert.notEqual(signs[0], signs[1]);
});

test('held: a refused click is told in the words of the card', async () => {
  await start();
  await showHeld();
  kernel.refuse = [409, { error: '这句话已经收起，不会开始。要做的话请重新发一次。', code: 'CONFLICT' }];
  for (const [button, words] of [['held-turn-start', '开始这句话失败'], ['held-turn-drop', '收起这句话失败']] as const) {
    if (button === 'held-turn-start') await deliberatePress(button);
    else await press(button);
    const said = useOfficeStore.getState().errorBanner ?? '';
    assert.ok(said.startsWith(words) && !said.includes('方案'), said);
  }
  assert.deepEqual(sent()[1][2], { planId: 'p', messageId: 'm_card' }, 'the kernel has its own words for it');
});

test('held: while it waits no run is promised', async () => {
  await start([one()]);
  await press('schedule-entry');
  useOfficeStore.setState({ messages: [held()] });
  await settle();
  assert.equal(tid('schedule-standing').textContent, '到点会跳过');
  assert.match(tid('schedule-plan-waits').textContent, /没有自动开始/);
});

// ---- the cost
test('cost: the form names the supervisor and what it costs; the tick is empty, needed, and gone with another supervisor', async () => {
  await openPanel([], {}, { supervisor: 'gpt' });
  await press('schedule-new');
  assert.match(tid('schedule-cost').textContent, /「在线甲」是在线模型.*计费/);
  assert.equal(!!(tid('schedule-cost-ack') as PageElement & { checked?: boolean }).checked, false);
  await user.write(field('name'), '早会');
  await user.write(field('content'), '汇总进展');
  await press('schedule-form-save');
  assert.deepEqual(sent(), []);
  assert.equal(focused(), 'schedule-cost-ack');
  assert.match(tid('schedule-problem').textContent, /请先勾选/);
  await tick('schedule-cost-ack');
  none('schedule-problem');
  useOfficeStore.setState({ activeSession: { ...session, supervisorAgentId: 'claude' } });
  await settle();
  assert.match(tid('schedule-cost').textContent, /「Claude Code」是本机编程工具/);
  assert.match(tid('schedule-cost').textContent, /我知道：到点后会调用模型，可能不止一次，可能产生费用/);
  await press('schedule-form-save');
  assert.deepEqual(sent(), [], 'the yes was about the other one');
});

test('cost: a task whose yes does not hold says so and asks again; switching it on asks too', async () => {
  await openPanel([one({ costAckAt: null }), one({ id: 'sch_0000000000000002', costAckAt: null, enabled: false, nextRunAt: null })]);
  assert.equal(tid('schedule-standing').textContent, '到点会跳过');
  await press('schedule-enable');
  assert.deepEqual(sent(), []);
  assert.equal(focused(), 'schedule-confirm-no');
  await deliberatePress('schedule-confirm-yes');
  assert.deepEqual(sent(), [['PATCH', '/api/schedules/sch_0000000000000002', { enabled: true, costAck: true }]]);
  await press('schedule-cost-confirm');
  // Another supervisor while the question stands: this yes would be about somebody else.
  useOfficeStore.setState({ activeSession: { ...session, supervisorAgentId: 'gpt' } });
  await settle();
  assert.equal(tid('schedule-confirm-yes').hasAttribute('disabled'), true);
  assert.match(tid('schedule-confirm').textContent, /主控刚刚换了/);
});

// ---- the list, the badge, the events
test('badge: counts what did not work and was not looked at, in a number and in words; opening the panel shows it and takes it away', async () => {
  await start([one()], { [ID]: FIXTURE_SCHEDULE_RUNS[ID] });
  assert.equal(tid('schedule-unread').textContent, '3');
  assert.match(tid('schedule-entry').getAttribute('aria-label')!, /有 3 条没看过的跳过或失败/);
  await press('schedule-entry');
  assert.equal(all('schedule-run').length, 4, 'the history stands open');
  none('schedule-unread');
  // Remembered by this browser.
  assert.equal(kept.has('ao-schedule-seen'), true);
  useScheduleStore.setState({ seen: JSON.parse(kept.get('ao-schedule-seen')!) });
  await settle();
  none('schedule-unread');
  await press('schedule-history');
  // One more skip for the same reason: the same row, news again.
  useOfficeStore.getState().handleWsEvent({ type: 'SCHEDULE_RUN_ADDED', sessionId: 's', run: row({ occurrences: 2, lastOccurrenceAt: Date.now(), reason: '上次的方案还在等你确认，这次没有发送。' }) });
  await settle();
  assert.equal(tid('schedule-unread').textContent, '1');
  assert.equal(tid('schedule-card-unread').textContent, '1 条没看过');
});

test('events: a run that broke off later changes its row; a deleted task goes; another conversation does not come in', async () => {
  const posted = row({ id: 'r9', runNumber: 9, status: 'posted', reasonCode: null, reason: null, messageId: 'm9' });
  await openPanel([one()], { [ID]: [posted] });
  await press('schedule-history');
  assert.equal(all('schedule-run')[0].getAttribute('data-outcome'), 'sent');
  const ws = useOfficeStore.getState().handleWsEvent;
  ws({ type: 'SCHEDULE_RUN_ADDED', sessionId: 's', run: { ...posted, reasonCode: 'turn_failed', reason: '已经发出，但主控没能完成规划：断了。请到会话里重新发送。' } });
  await settle();
  assert.deepEqual(all('schedule-run').map((l) => l.getAttribute('data-outcome')), ['broke']);
  assert.match(tid('schedule-run').textContent, /已发送，没做成.*断了/);
  ws({ type: 'SCHEDULE_UPDATED', sessionId: 'other', scheduleId: 'sch_0000000000000009', schedule: one({ id: 'sch_0000000000000009', sessionId: 'other' }) });
  ws({ type: 'SCHEDULE_UPDATED', sessionId: 's', scheduleId: ID });
  await settle();
  assert.equal(all('schedule-card').length, 1, 'neither another conversation nor half an event');
  ws({ type: 'SCHEDULE_UPDATED', sessionId: 's', scheduleId: ID, schedule: null });
  await settle();
  none('schedule-card');
});

test('reading: after a reconnect everything is read again, and an event on the way is not lost to an older answer', async () => {
  await start([one()]);
  kernel.tasks = [one({ name: '改过的' })];
  useOfficeStore.setState({ wsStatus: 'disconnected' });
  await settle();
  useOfficeStore.setState({ wsStatus: 'connected' });
  await settle();
  assert.equal(useScheduleStore.getState().schedules[0].name, '改过的');
  const reading = useScheduleStore.getState().load('s');
  useScheduleStore.getState().receive({ type: 'SCHEDULE_UPDATED', sessionId: 's', scheduleId: ID, schedule: one({ name: '更新的' }) });
  await reading;
  assert.equal(useScheduleStore.getState().schedules[0].name, '更新的');
});

test('edit: closing the panel keeps what was written; only what changed is sent; a doubtful answer is not called a failure', async () => {
  await openPanel([one()]);
  await press('schedule-edit');
  await user.write(field('name'), '新名字');
  await user.down('Escape');
  none('schedule-panel');
  await press('schedule-entry');
  assert.equal(field('name').value, '新名字');
  none('schedule-cost-ack');
  kernel.refuse = [504, { error: 'late' }];
  await press('schedule-form-save');
  assert.match(tid('schedule-form-failed').textContent, /没有等到结果.*可能已经保存了/);
  kernel.refuse = null;
  await press('schedule-form-save');
  assert.deepEqual(sent().at(-1), ['PATCH', `/api/schedules/${ID}`, { name: '新名字' }]);
  none('schedule-form');
});

test('focus: from the list into the form and back to the button that opened it, never to nowhere', async () => {
  await openPanel([one()]);
  for (const opener of ['schedule-new', 'schedule-edit']) {
    await press(opener);
    assert.equal(document.activeElement === field('name'), true, opener);
    await press('schedule-form-cancel');
    assert.equal(focused(), opener);
  }
});

test('history: older rows come page by page, each once', async () => {
  const runs = Array.from({ length: 30 }, (_, i) => row({ id: `r${i}`, runNumber: 30 - i, status: 'posted', reasonCode: null, reason: null, messageId: `m${i}` }));
  await openPanel([one()], { [ID]: runs });
  await press('schedule-history');
  assert.equal(all('schedule-run').length, 5);
  await press('schedule-runs-more');
  assert.equal(all('schedule-run').length, 20);
  await press('schedule-runs-more');
  assert.equal(all('schedule-run').length, 30);
  none('schedule-runs-more');
});
