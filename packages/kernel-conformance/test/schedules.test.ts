import assert from 'node:assert/strict';
import { DatabaseSync } from 'node:sqlite';
import { describe, it, type TestContext } from 'node:test';
import { GOAL, startFlowKernel, task, until, type FlowKernel } from '../src/flow.js';
import { kernelFeatures, startKernel, type EventSocket, type Kernel } from '../src/kernel.js';
import { dbPath } from '../src/world-db.js';

// Scheduled tasks over HTTP and across restarts (docs/kernel-contract/README.md "Scheduled
// tasks"). Every response and event is checked against openapi.yaml and
// ws/server-events.schema.json by the launcher. Slots are reached by starting the kernel with its
// test clock ahead (AGENTHUB_SCHEDULE_TEST_CLOCK), never by waiting. The rules one by one are unit
// tests of crates/kernel/src/schedule. Rust kernel only, so skipped like org.test.ts.
const skip = kernelFeatures().includes('world') ? false : 'AO_KERNEL_FEATURES does not list world';

const DAY = 86_400_000;
const daily = { kind: 'daily', time: '09:00' };
const wish = (extra: object = {}) => ({ name: '早会', content: GOAL, spec: daily, costAck: true, ...extra });

async function session(kernel: Kernel, body: object = {}): Promise<string> {
  const created = await kernel.api<any>('POST /api/sessions', { body: { title: '定时', workspacePath: kernel.workspace, ...body } });
  assert.equal(created.status, 201, JSON.stringify(created.body));
  return created.body.session.session.id;
}

const post = (kernel: Kernel, sessionId: string, body: unknown, options: { token?: string | null } = {}) =>
  kernel.api<any>('POST /api/sessions/{id}/schedules', { params: { id: sessionId }, body, ...options });
const patch = (kernel: Kernel, id: string, body: unknown) => kernel.api<any>('PATCH /api/schedules/{id}', { params: { id }, body });
const click = (kernel: Kernel, id: string) => kernel.api<any>('POST /api/schedules/{id}/run', { params: { id } });

async function make(kernel: Kernel, sessionId: string, extra: object = {}): Promise<any> {
  const created = await post(kernel, sessionId, wish(extra));
  assert.equal(created.status, 201, JSON.stringify(created.body));
  return created.body.schedule;
}

async function get(kernel: Kernel, id: string): Promise<any> {
  const got = await kernel.api<any>('GET /api/schedules/{id}', { params: { id } });
  assert.equal(got.status, 200, JSON.stringify(got.body));
  return got.body.schedule;
}

async function runs(kernel: Kernel, id: string): Promise<any[]> {
  const got = await kernel.api<any>('GET /api/schedules/{id}/runs', { params: { id } });
  assert.equal(got.status, 200, JSON.stringify(got.body));
  return got.body.runs;
}

async function messages(kernel: Kernel, id: string): Promise<any[]> {
  const got = await kernel.api<any>('GET /api/sessions/{id}', { params: { id } });
  assert.equal(got.status, 200);
  return got.body.session.messages;
}

/** The same data folder, on a clock that shows `at` when the kernel starts and looks for due tasks often. */
async function restartAt(t: TestContext, kernel: Kernel, at: number, flow = false): Promise<Kernel> {
  await kernel.stop();
  const { root, home, workspace } = kernel;
  const env = { AGENTHUB_SCHEDULE_TEST_CLOCK: `${Math.round(at - Date.now())},50` };
  return (flow ? startFlowKernel : startKernel)(t, { reuse: { root, home, workspace }, env });
}

const updates = (events: EventSocket<any>) => events.events.filter(e => e.type === 'SCHEDULE_UPDATED');

describe('scheduled tasks', { skip }, () => {
  it('are created, changed, switched off and on, listed and deleted; every change is announced once', async t => {
    const kernel = await startKernel(t);
    const events = await kernel.ws<any>();
    const sessionId = await session(kernel);
    const before = Date.now();
    const made = await make(kernel, sessionId, { name: ' 早会 ', missedPolicy: 'latest_within_grace', graceMinutes: 30 });
    assert.match(made.id, /^sch_[0-9a-f]{16}$/);
    assert.deepEqual([made.sessionId, made.name, made.content, made.spec, made.enabled], [sessionId, '早会', GOAL, daily, true]);
    assert.deepEqual([made.missedPolicy, made.graceMinutes, made.createdBy, made.lastRunAt], ['latest_within_grace', 30, 'user', null]);
    assert.ok(made.nextRunAt > before && made.nextRunAt <= before + 2 * DAY, String(made.nextRunAt));
    const slot = new Date(made.nextRunAt);
    assert.deepEqual([slot.getHours(), slot.getMinutes()], [9, 0], 'on the wall clock of this machine');

    const off = (await patch(kernel, made.id, { enabled: false })).body.schedule;
    assert.deepEqual([off.enabled, off.nextRunAt, off.costAckAt], [false, null, made.costAckAt]);
    const same = await patch(kernel, made.id, { enabled: false, name: '早会' });
    assert.deepEqual([same.status, same.body.schedule], [200, off], 'nothing changed');
    const on = (await patch(kernel, made.id, { enabled: true, name: '日报' })).body.schedule;
    assert.deepEqual([on.enabled, on.nextRunAt, on.name], [true, made.nextRunAt, '日报']);
    const said = (await patch(kernel, made.id, { content: GOAL + '！' })).body.schedule;
    assert.deepEqual([said.enabled, said.costAckAt], [true, null], 'another sentence needs a new agreement');
    const refused = await click(kernel, made.id);
    assert.deepEqual([refused.status, refused.body.run.status, refused.body.run.reasonCode], [200, 'skipped_gate', 'cost_unconfirmed']);
    const agreed = (await patch(kernel, made.id, { costAck: true, spec: { kind: 'every_hours', n: 12, minute: 5 } })).body.schedule;
    assert.ok(agreed.costAckAt >= made.costAckAt);
    assert.deepEqual(agreed.spec, { kind: 'every_hours', n: 12, minute: 5 });

    const second = await make(kernel, sessionId, { enabled: false });
    const listed = await kernel.api<any>('GET /api/sessions/{id}/schedules', { params: { id: sessionId } });
    assert.deepEqual(listed.body.schedules, [await get(kernel, made.id), second]);
    assert.equal((await kernel.api<any>('DELETE /api/schedules/{id}', { params: { id: made.id } })).status, 200);
    await events.waitFor('SCHEDULE_UPDATED', e => e.scheduleId === made.id && e.schedule === null);
    const told = updates(events).filter(e => e.scheduleId === made.id).map(e => e.schedule);
    assert.deepEqual(told.slice(0, 4), [made, off, on, said]);
    assert.equal(told.length, 7, 'create, four changes, the click and the deletion');
    for (const [key, options] of [
      ['GET /api/schedules/{id}', {}], ['PATCH /api/schedules/{id}', { body: {} }], ['DELETE /api/schedules/{id}', {}],
      ['POST /api/schedules/{id}/run', {}], ['GET /api/schedules/{id}/runs', {}],
    ] as const) {
      const gone = await kernel.api<any>(key, { params: { id: made.id }, ...options });
      assert.deepEqual([gone.status, gone.body.code], [404, 'SCHEDULE_NOT_FOUND'], key);
    }
    assert.deepEqual(await messages(kernel, sessionId), [], 'nothing was said');

    await kernel.stop();
    const again = await startKernel(t, { reuse: { root: kernel.root, home: kernel.home, workspace: kernel.workspace } });
    assert.deepEqual(await get(again, second.id), second);
    assert.equal((await again.api('DELETE /api/sessions/{id}', { params: { id: sessionId } })).status, 200);
    assert.equal((await again.api('GET /api/schedules/{id}', { params: { id: second.id } })).status, 404, 'deleted with its session');
  });

  it('are refused with the field or the reason, and anybody without the session token is', async t => {
    const kernel = await startKernel(t);
    const sessionId = await session(kernel);
    const invalid: Array<[string, any]> = [
      ['name', wish({ name: '字'.repeat(41) })], ['content', wish({ content: ' \n ' })], ['content', wish({ content: '零\u200b宽' })],
      ['spec', wish({ spec: { kind: 'daily', time: '9:00' } })], ['graceMinutes', wish({ graceMinutes: 721 })],
      ['missedPolicy', wish({ missedPolicy: 'all' })], ['costAck', wish({ costAck: false })], ['permissionMode', wish({ permissionMode: 'yolo' })],
      ['name', { content: GOAL, spec: daily, costAck: true }], ['', []],
    ];
    for (const [field, body] of invalid) {
      const answer = await post(kernel, sessionId, body);
      assert.deepEqual([answer.status, answer.body.code, answer.body.path], [400, 'INVALID_SCHEDULE', field], JSON.stringify(answer.body));
      assert.equal(answer.body.specError, field === 'spec' ? 'bad_time' : undefined);
    }
    for (const [reason, content] of [
      ['approval_phrase', '确认方案'], ['approval_phrase', ' Approve plan. '], ['direct_mention', '@codex 修一下'],
      ['revision_prefix', '修改意见：换个做法'], ['skill_not_granted', '/skill:no-such-skill 看看'],
    ]) {
      const answer = await post(kernel, sessionId, wish({ content }));
      assert.deepEqual([answer.status, answer.body.code, answer.body.reasonCode], [409, 'SCHEDULE_CONTENT_REFUSED', reason], content);
    }
    const free = await session(kernel, { requirePlanApproval: false });
    const off = await post(kernel, free, wish());
    assert.deepEqual([off.status, off.body.code], [409, 'SCHEDULE_SESSION_APPROVAL_OFF']);
    for (const token of [null, 'not-the-token']) assert.equal((await post(kernel, sessionId, wish(), { token })).status, 401);
    assert.equal((await post(kernel, 'nobody', wish())).status, 404);

    const made = await make(kernel, sessionId);
    const turned = await patch(kernel, made.id, { content: '确认方案' });
    assert.deepEqual([turned.status, turned.body.reasonCode], [409, 'approval_phrase'], 'nor by changing one');
    assert.deepEqual(await get(kernel, made.id), made);
    for (let i = 0; i < 4; i++) await make(kernel, sessionId);
    const sixth = await post(kernel, sessionId, wish());
    assert.deepEqual([sixth.status, sixth.body.code], [409, 'SCHEDULE_LIMIT']);
  });

  it('notes the slots missed while the kernel was off once, and makes up for the latest only when asked to', async t => {
    const first = await startKernel(t);
    const [quiet, eager] = [await session(first), await session(first)];
    const skips = await make(first, quiet);
    const makesUp = await make(first, eager, { missedPolicy: 'latest_within_grace', graceMinutes: 720 });
    const third = new Date(skips.nextRunAt);
    third.setDate(third.getDate() + 2);

    const later = await restartAt(t, first, third.getTime() + 3_600_000);
    const [missed] = await until(async () => { const rows = await runs(later, skips.id); return rows.length > 0 ? rows : undefined; }, 'the missed row');
    assert.deepEqual([missed.status, missed.reasonCode, missed.occurrences], ['skipped_missed', 'missed', 3]);
    assert.deepEqual([missed.scheduledFor, missed.lastOccurrenceAt], [skips.nextRunAt, third.getTime()]);
    assert.match(missed.reason, /错过 3 次/);
    assert.deepEqual(await messages(later, quiet), [], 'nothing is said late');
    const after = await get(later, skips.id);
    third.setDate(third.getDate() + 1);
    assert.deepEqual([after.nextRunAt, after.enabled], [third.getTime(), true]);

    const rows = await until(async () => { const found = await runs(later, makesUp.id); return found.length > 1 ? found : undefined; }, 'the made up run');
    assert.deepEqual(rows.map((r: any) => [r.status, r.occurrences]), [['posted', 1], ['skipped_missed', 2]]);
    assert.equal((await messages(later, eager)).filter((m: any) => m.type === 'USER_TEXT').length, 1);
  });

  it('say the sentence as the user, and the plan waits: nothing is approved, sent to work or merged', async t => {
    const plan = { tasks: [task('one', 'src/one.ts')] };
    const first = await startFlowKernel(t, { script: { plan } });
    const sessionId = await session(first);
    const made = await make(first, sessionId);
    const head = first.git('rev-parse', 'HEAD');

    // The kernel starts on the slot: one sentence, one card that waits.
    const due = await restartAt(t, first, made.nextRunAt + made.spreadMs + 1_000, true) as FlowKernel;
    const card = await until(async () => (await messages(due, sessionId)).find((m: any) => m.type === 'PLAN_APPROVAL_CARD'), 'the plan card');
    assert.equal(card.planPayload.status, 'PENDING');
    const [run] = await runs(due, made.id);
    assert.deepEqual([run.trigger, run.status, run.scheduledFor, run.reasonCode], ['scheduled', 'posted', made.nextRunAt, null]);
    const said = (await messages(due, sessionId)).filter((m: any) => m.type === 'USER_TEXT');
    assert.deepEqual(said.map((m: any) => [m.id, m.senderId, m.senderName, m.content]), [[run.messageId, 'user', '定时任务·早会', GOAL]]);

    // While it waits, a click says nothing more.
    const events = await due.ws<any>();
    const busy = (await click(due, made.id)).body.run;
    assert.deepEqual([busy.trigger, busy.status, busy.reasonCode, busy.messageId], ['manual', 'skipped_busy', 'busy_pending_plan', null]);
    await events.waitFor('SCHEDULE_RUN_ADDED', e => e.sessionId === sessionId && e.run.id === busy.id);
    await due.stop();

    // A sentence that would approve the plan, written into the database past every check.
    const db = new DatabaseSync(dbPath(due.home));
    try {
      db.prepare("UPDATE schedules SET content = '确认方案' WHERE id = ?").run(made.id);
    } finally {
      db.close();
    }
    const tomorrow = new Date(made.nextRunAt);
    tomorrow.setDate(tomorrow.getDate() + 1);
    const next = await restartAt(t, due, tomorrow.getTime() + made.spreadMs + 1_000, true) as FlowKernel;
    const latest = await until(async () => (await runs(next, made.id)).find((r: any) => r.scheduledFor === tomorrow.getTime()), 'the next run');
    assert.deepEqual([latest.status, latest.reasonCode], ['skipped_gate', 'approval_phrase']);
    const clicked = (await click(next, made.id)).body.run;
    assert.deepEqual([clicked.status, clicked.reasonCode], ['skipped_gate', 'approval_phrase']);

    const all = await messages(next, sessionId);
    assert.equal(all.filter((m: any) => m.type === 'USER_TEXT').length, 1);
    assert.deepEqual(all.filter((m: any) => m.type === 'PLAN_APPROVAL_CARD').map((m: any) => m.planPayload.status), ['PENDING']);
    const detail = await next.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
    assert.deepEqual(detail.body.session.threads, [], 'nobody was sent to work');
    assert.deepEqual(next.calls().filter(c => c.role === 'worker' || c.name === 'codex' && c.role), []);
    assert.equal(next.git('rev-parse', 'HEAD'), head);
    assert.equal(next.git('status', '--porcelain'), '');
  });
});
