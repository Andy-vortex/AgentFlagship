// Interruption, recovery and handover drills carried over from the deleted TypeScript kernel tests
// (5cd67ea): dispatch-slots, delivery-drills and exit-checkpoint. Each test name starts with the TS
// file it comes from. Every case starts its own kernel; a run snapshot is read from the database only
// after the kernel that wrote it stopped.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync, rmSync, unlinkSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { describe, it, type TestContext } from 'node:test';
import {
  approveAsShown,
  grantTestCommand, policyFor, receiptOf, requestPlan, seenOn, startFlowKernel, task, until, waitForDelivery, WORKER,
  type FlowKernel, type PlanTask, type WorkerRule,
} from '../src/flow.js';
import { type EventSocket } from '../src/kernel.js';
import { stepSync, traced } from '../src/steps.js';
import { dbPath } from '../src/world-db.js';

/** A member whose stub is removed from the kernel's bin folder: not installed. */
const OFFLINE = 'aider';

function runSnapshot(home: string, runId: string): any {
  const db = new DatabaseSync(dbPath(home), { readOnly: true });
  try {
    const row = db
      .prepare('SELECT value_json FROM app_settings WHERE key = ?')
      .get('orchestration_run:' + runId) as { value_json?: string } | undefined;
    return row?.value_json ? JSON.parse(row.value_json) : undefined;
  } finally {
    db.close();
  }
}

async function threads(k: FlowKernel, sid: string): Promise<any[]> {
  const detail = await k.api<any>('GET /api/sessions/{id}', { params: { id: sid } });
  assert.equal(detail.status, 200);
  return detail.body.session.threads;
}

async function messages(k: FlowKernel, sid: string): Promise<any[]> {
  const detail = await k.api<any>('GET /api/sessions/{id}', { params: { id: sid } });
  assert.equal(detail.status, 200);
  return detail.body.session.messages;
}

async function previewOf(k: FlowKernel, sid: string, runId: string): Promise<any> {
  const r = await k.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sid } });
  assert.equal(r.status, 200);
  return (r.body as any[]).find(p => p.runId === runId);
}

function offered(k: FlowKernel, sid: string, runId: string, action: string, timeoutMs = 60_000): Promise<any> {
  let last: unknown;
  return until(async () => {
    const p = await previewOf(k, sid, runId);
    last = p;
    return p?.actions?.includes(action) ? p : undefined;
  }, action + ' offered', timeoutMs).catch(e => {
    throw new Error(e.message + ': ' + JSON.stringify(last), { cause: e });
  });
}

function recover(k: FlowKernel, sid: string, runId: string, body: Record<string, unknown>) {
  return k.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: sid, runId }, body });
}

const req = (p: any, action: string, key = action + '-' + p.revision, agentId?: string) => ({
  action,
  revision: p.revision,
  expectedSha: p.expectedSha,
  idempotencyKey: key,
  ...seenOn(p, action, agentId),
});

async function boot(k: FlowKernel, policy: object): Promise<{ ev: EventSocket<any>; sid: string }> {
  const ev = await k.ws<any>();
  const sid = (await k.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
  assert.equal((await k.api<any>('PUT /api/routing-policy', { body: policy })).status, 200);
  return { ev, sid };
}

async function approve(k: FlowKernel, ev: EventSocket<any>, sid: string, edited?: PlanTask[]): Promise<string> {
  const card = await requestPlan(k, ev, sid);
  const planId = card.message.planPayload.planId;
  const res = await approveAsShown(k, sid, { planId, messageId: card.message.id, ...(edited ? { editedTasks: edited } : {}) });
  assert.equal(res.status, 200, JSON.stringify(res.body));
  return 'run_' + planId;
}

const stubFile = (bin: string, name: string) =>
  process.platform === 'win32' ? path.join(bin, name + '.cmd') : path.join(bin, name);
const lf = (s: string) => s.replace(/\r\n/g, '\n');
const WAIT_LINE = '等待指定成员 aider（未就绪或不具备所需执行能力），请检查设置后恢复或取消';

// ---------------------------------------------------------------------------------------------
describe('locked member offline', () => {
  it("dispatch-slots: a task locked to an offline member waits; aborting another run's waiting task ends only that one; after install, resume runs it on the same member", { timeout: 180_000 }, traced(async t => {
    let saved = Buffer.alloc(0);
    let stub = '';
    const k = await startFlowKernel(t, {
      scriptedClis: [OFFLINE],
      prepare({ bin }) {
        stub = stubFile(bin, OFFLINE);
        saved = readFileSync(stub);
        rmSync(stub);
      },
    });
    const { ev, sid: sA } = await boot(k, policyFor(k.workspace, { checks: false, review: false }));
    const sessB = await k.api<any>('POST /api/sessions', { body: { workspacePath: k.workspace } });
    assert.equal(sessB.status, 201);
    const sB = sessB.body.session.session.id as string;
    const la = task('la', 'src/la.ts');
    const lb = task('lb', 'src/lb.ts');
    const workers: WorkerRule[] = [
      { match: '[执行单] la ', write: { 'src/la.ts': 'export const la = 1;\n' } },
      { match: '[执行单] lb ', write: { 'src/lb.ts': 'export const lb = 1;\n' } },
    ];
    k.setScript({ plan: { tasks: [la] }, workers });
    const runA = await approve(k, ev, sA, [{ ...la, agentId: OFFLINE }]);
    const thA = await until(
      async () => (await threads(k, sA)).find(x => x.title === '写入 src/la.ts' && x.latestLine === WAIT_LINE),
      'la waits',
      60_000,
    );
    k.setScript({ plan: { tasks: [lb] }, workers });
    const runB = await approve(k, ev, sB, [{ ...lb, agentId: OFFLINE }]);
    const thB = await until(
      async () => (await threads(k, sB)).find(x => x.title === '写入 src/lb.ts' && x.latestLine === WAIT_LINE),
      'lb waits',
      60_000,
    );
    assert.equal(thA.status, 'PENDING');
    assert.equal(thA.agentId, OFFLINE);
    assert.equal(thB.status, 'PENDING');
    // Nobody is at work on it yet: a line reaches nobody, and there is nothing to pause.
    for (const [body, code] of [[{ action: 'input', input: '先看测试' }, 'THREAD_NOT_RECEIVING'], [{ action: 'pause' }, 'THREAD_NOT_RUNNING']] as const) {
      const early = await k.api<any>('POST /api/threads/{id}/intervene', { params: { id: thA.id }, body });
      assert.deepEqual([early.status, early.body.code], [409, code], JSON.stringify(early.body));
    }

    const aborted = await k.api<any>('POST /api/threads/{id}/intervene', {
      params: { id: thB.id },
      body: { action: 'abort' },
    });
    assert.equal(aborted.status, 200);
    assert.equal(aborted.body.thread.status, 'FAILED');
    assert.equal(aborted.body.thread.latestLine, '已由用户取消（未开始）');
    const aMid = (await threads(k, sA)).find(x => x.id === thA.id);
    assert.equal(aMid.status, 'PENDING');
    assert.equal(aMid.latestLine, WAIT_LINE);
    assert.deepEqual(k.calls().filter(c => c.event === 'worker'), []);

    writeFileSync(stub, saved, { mode: 0o755 });
    const scan = await k.api<any>('POST /api/agents/scan');
    assert.equal(scan.status, 200);
    assert.equal(scan.body.agents.find((a: any) => a.id === OFFLINE)?.installed, true);
    const resumed = await k.api<any>('POST /api/threads/{id}/intervene', {
      params: { id: thA.id },
      body: { action: 'resume' },
    });
    assert.equal(resumed.status, 200);
    const call = await until(
      () => k.calls().find(c => c.event === 'worker' && c.match === '[执行单] la '),
      'la dispatched',
      60_000,
    );
    await waitForDelivery(k, sA, runA, ['CHECK_PERMISSION'], 60_000);
    const dB = await receiptOf(k, sB, runB);
    const finalA = (await threads(k, sA)).find(x => x.id === thA.id);
    const finalB = (await threads(k, sB)).find(x => x.id === thB.id);
    assert.equal(call.name, OFFLINE);
    assert.equal(finalA.agentId, OFFLINE);
    assert.equal(finalA.status, 'DONE');
    assert.equal(finalB.status, 'FAILED');
    assert.deepEqual(
      k.calls().filter(c => c.event === 'worker').map(c => [c.name, c.match]),
      [[OFFLINE, '[执行单] la ']],
    );
    assert.equal(dB?.reason, 'TASK_ENDED');
    const invalid = ev.invalid.map(e => e.message);
    await k.stop();
    const snapA = runSnapshot(k.home, runA);
    assert.equal(snapA.cancelled, undefined);
    assert.deepEqual(snapA.attempts.map((a: any) => [a.taskId, a.agentId]), [['la', OFFLINE]]);
    assert.deepEqual(invalid, []);
  }));
});

// ---------------------------------------------------------------------------------------------
type Route = 'restart' | 'manual' | 'draft-new' | 'draft-tracked';

const DRILL_TITLES: Record<Route, string> = {
  restart: 'delivery-drills: restart — reassign, restart again, resume, publish, and a repeated publish after a restart is a duplicate',
  manual: 'delivery-drills: manual — the user fast-forwards, the check refuses the baseline, deduplicates, and stays a duplicate after a restart',
  'draft-new': 'delivery-drills: draft-new — an untracked draft blocks publish and the check, and survives stash and pop byte for byte',
  'draft-tracked': 'delivery-drills: draft-tracked — a changed tracked file counts as a draft the same way',
};

async function drill(t: TestContext, route: Route): Promise<void> {
  let k = await startFlowKernel(t, {
    prepare({ bin, workspace }) {
      rmSync(stubFile(bin, OFFLINE));
      writeFileSync(path.join(workspace, 'notes.txt'), 'notes ' + route + '\n');
      execFileSync('git', ['add', 'notes.txt'], { cwd: workspace, stdio: 'ignore' });
      execFileSync('git', ['commit', '-qm', 'notes'], { cwd: workspace, stdio: 'ignore' });
    },
  });
  const invalid: string[] = [];
  let ev: EventSocket<any>;
  const restart = async () => {
    invalid.push(...ev.invalid.map(e => e.message));
    await k.stop();
    k = await startFlowKernel(t, { reuse: { root: k.root, home: k.home, workspace: k.workspace } });
    ev = await k.ws<any>();
  };
  const booted = await boot(k, policyFor(k.workspace));
  ev = booted.ev;
  const sid = booted.sid;
  k.setScript({
    plan: { tasks: [task('warmup', 'warmup.txt')] },
    workers: [{ match: '[执行单] warmup ', write: { 'warmup.txt': 'ok\n' } }],
  });
  await grantTestCommand(k, ev, sid);
  const api = task('api', 'api.txt');
  const docs = task('docs', 'docs.txt', { dependsOn: ['api'] });
  k.setScript({
    plan: { tasks: [api, docs] },
    review: { verdict: 'PASS' },
    workers: [
      { match: '[执行单] api ', write: { 'api.txt': 'api verified\n' } },
      { match: '[执行单] docs ', write: { 'docs.txt': 'docs verified\n' } },
    ],
  });
  const runId = await approve(k, ev, sid, [api, { ...docs, agentId: OFFLINE }]);
  await until(
    async () => (await threads(k, sid)).find(x => x.title === '写入 docs.txt' && x.latestLine === WAIT_LINE),
    'docs waits for its member',
    90_000,
  );
  const git = (...a: string[]) =>
    stepSync('git ' + a[0], () => execFileSync('git', a, { cwd: k.workspace, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim());
  const base = git('rev-parse', 'HEAD');
  const history = () => git('reflog', 'show', '--format=%H', 'main');
  const baseHistory = history();
  const cardsBefore = (await messages(k, sid)).filter(m => m.type === 'PLAN_APPROVAL_CARD').length;

  invalid.push(...ev.invalid.map(e => e.message));
  await k.stop();
  const saved = runSnapshot(k.home, runId).attempts[0];
  assert.equal(saved.taskId, 'api');
  assert.match(saved.after, /^[0-9a-f]{40}$/);
  k = await startFlowKernel(t, { reuse: { root: k.root, home: k.home, workspace: k.workspace } });
  ev = await k.ws<any>();

  const p = await offered(k, sid, runId, 'reassign');
  assert.equal(p.phase, 'INTERRUPTED');
  assert.deepEqual(p.tasks.map((x: any) => x.status), ['reuse', 'pending']);
  const re = await recover(k, sid, runId, { ...req(p, 'reassign', undefined, WORKER), taskId: 'docs', agentId: WORKER });
  assert.equal(re.status, 200, JSON.stringify(re.body));
  assert.deepEqual(re.body, { ok: true, duplicate: false });
  if (route === 'restart') await restart();
  const r = req(await offered(k, sid, runId, 'resume'), 'resume');
  const pair = await Promise.all([recover(k, sid, runId, r), recover(k, sid, runId, r)]);
  assert.deepEqual(pair.map(x => x.status), [200, 200], JSON.stringify(pair.map(x => x.body)));
  assert.deepEqual(pair.map(x => x.body.duplicate).sort(), [false, true]);
  const outdated = await recover(k, sid, runId, { ...r, idempotencyKey: 'outdated' });
  assert.equal(outdated.status, 409);
  assert.equal(outdated.body.code, 'RECOVERY_CONFLICT');

  const ready = await offered(k, sid, runId, 'publish', 180_000);
  const sha = ready.expectedSha as string;
  assert.equal(ready.phase, 'REVIEWED');
  assert.deepEqual(ready.actions, ['end', 'publish']);
  assert.match(sha, /^[0-9a-f]{40}$/);
  assert.notEqual(sha, base);
  assert.notEqual(sha, saved.after);
  assert.equal(git('rev-parse', 'HEAD'), base);
  assert.equal(history(), baseHistory);
  assert.equal((await messages(k, sid)).filter(m => m.type === 'PLAN_APPROVAL_CARD').length, cardsBefore);

  const publish = req(ready, 'publish');
  const hasDraft = route === 'draft-new' || route === 'draft-tracked';
  const draftPath = path.join(k.workspace, route === 'draft-tracked' ? 'notes.txt' : 'draft.txt');
  const bytes = Buffer.from('本地草稿\r\n' + route + '\n \t');
  if (hasDraft) {
    writeFileSync(draftPath, bytes);
    const refused = await recover(k, sid, runId, publish);
    assert.equal(refused.status, 409, JSON.stringify(refused.body));
    assert.equal(refused.body.code, 'RECOVERY_CONFLICT');
    assert.equal(refused.body.error, '现场需核对，已暂停操作。Original Git worktree has uncommitted changes');
    assert.equal(git('rev-parse', 'HEAD'), base);
    assert.deepEqual(readFileSync(draftPath), bytes);
  }
  if (route === 'restart') {
    const pub = await recover(k, sid, runId, publish);
    assert.equal(pub.status, 200, JSON.stringify(pub.body));
    assert.deepEqual(pub.body, { ok: true, duplicate: false });
    await restart();
    const again = await recover(k, sid, runId, publish);
    assert.equal(again.status, 200);
    assert.deepEqual(again.body, { ok: true, duplicate: true });
  } else {
    await restart();
    const receipt = await receiptOf(k, sid, runId);
    assert.equal(receipt?.reason, 'AWAITING_MERGE');
    const check = () =>
      k.api<any>('POST /api/sessions/{id}/deliveries/{runId}/check', {
        params: { id: sid, runId },
        body: { revision: receipt!.revision, candidate: sha },
      });
    if (hasDraft) {
      const withDraft = await check();
      assert.equal(withDraft.status, 409);
      assert.equal(withDraft.body.code, 'DELIVERY_CONFLICT');
      assert.equal(withDraft.body.error, '原目录有草稿，请先自行保存并清理。');
      assert.deepEqual(readFileSync(draftPath), bytes);
      git('-c', 'core.autocrlf=false', 'stash', 'push', '-u', '-m', 'manual draft');
    }
    const atBase = await check();
    assert.equal(atBase.status, 409);
    assert.equal(atBase.body.code, 'DELIVERY_CONFLICT');
    assert.equal(atBase.body.error, '目标仍在基线，请先手动快进到候选提交。');
    assert.equal(history(), baseHistory);
    git('merge', '--ff-only', sha);
    const both = await Promise.all([check(), check()]);
    assert.deepEqual(both.map(x => x.status), [200, 200], JSON.stringify(both.map(x => x.body)));
    assert.deepEqual(both.map(x => x.body.duplicate).sort(), [false, true]);
    if (hasDraft) git('-c', 'core.autocrlf=false', 'stash', 'pop');
    await restart();
    const again = await check();
    assert.equal(again.status, 200);
    assert.deepEqual(again.body, { ok: true, duplicate: true });
  }

  assert.equal(git('rev-parse', 'HEAD'), sha);
  assert.equal(history(), sha + '\n' + baseHistory);
  for (const id of ['api', 'docs']) {
    assert.equal(git('show', sha + ':' + id + '.txt'), id + ' verified');
    assert.equal(lf(readFileSync(path.join(k.workspace, id + '.txt'), 'utf8')), id + ' verified\n');
  }
  if (hasDraft) assert.deepEqual(readFileSync(draftPath), bytes);
  if (route !== 'draft-tracked') {
    assert.equal(lf(readFileSync(path.join(k.workspace, 'notes.txt'), 'utf8')), 'notes ' + route + '\n');
  }
  assert.deepEqual(
    k.calls().filter(c => c.event === 'worker').map(c => [c.name, c.match]),
    [[WORKER, '[执行单] warmup '], [WORKER, '[执行单] api '], [WORKER, '[执行单] docs ']],
  );
  assert.deepEqual(k.calls().filter(c => c.event === 'review').map(c => c.candidateSha), [sha]);
  assert.equal((await receiptOf(k, sid, runId))?.reason, 'MERGED');
  assert.equal((await messages(k, sid)).filter(m => m.type === 'PLAN_APPROVAL_CARD').length, cardsBefore);
  invalid.push(...ev.invalid.map(e => e.message));
  await k.stop();
  const end = runSnapshot(k.home, runId);
  assert.equal(end.phase, 'PUBLISHED');
  assert.equal(end.candidateSha, sha);
  assert.equal(end.attempts.length, 2);
  assert.deepEqual(end.attempts[0], saved);
  assert.deepEqual(invalid, []);
}

describe('delivery drills after a restart', () => {
  for (const route of ['restart', 'manual', 'draft-new', 'draft-tracked'] as const) {
    it(DRILL_TITLES[route], { timeout: 240_000 }, traced(t => drill(t, route)));
  }
});

// ---------------------------------------------------------------------------------------------
describe('exit checkpoints', () => {
  it('exit-checkpoint: previews leave the snapshot alone, and the resumed attempt starts from the verified candidate without the draft', { timeout: 240_000 }, traced(async t => {
    let k = await startFlowKernel(t);
    const { ev, sid } = await boot(k, policyFor(k.workspace, { checks: false, review: false }));
    const invalid: string[] = [];
    k.setScript({
      plan: { tasks: [task('api', 'api.txt'), task('docs', 'docs.txt', { dependsOn: ['api'] })] },
      workers: [
        { match: '[执行单] api ', write: { 'api.txt': 'verified\n' } },
        {
          match: '[执行单] docs ',
          attempts: [
            { write: { 'docs.txt': 'UNVERIFIED_DRAFT' }, exit: 17, lines: ['写入草稿后退出 17'] },
            { waitForFile: 'c1-go.flag', write: { 'docs.txt': 'verified\n' } },
          ],
        },
      ],
    });
    const runId = await approve(k, ev, sid);
    const first = await offered(k, sid, runId, 'resume', 120_000);
    assert.equal(first.phase, 'INTERRUPTED');
    assert.deepEqual(first.tasks.map((x: any) => x.status), ['reuse', 'retry']);
    assert.deepEqual(first.tasks[1].checkpoint, { agentId: WORKER, exitCode: 17 });
    assert.equal(first.tasks[0].sha, first.expectedSha);
    invalid.push(...ev.invalid.map(e => e.message));
    await k.stop();
    const before = runSnapshot(k.home, runId);

    k = await startFlowKernel(t, { reuse: { root: k.root, home: k.home, workspace: k.workspace } });
    let ev2 = await k.ws<any>();
    const views = [];
    for (let i = 0; i < 3; i++) views.push(await previewOf(k, sid, runId));
    assert.deepEqual(
      views.map(v => [v.revision, v.expectedSha, v.actions]),
      Array(3).fill([first.revision, first.expectedSha, ['end', 'resume', 'reassign']]),
    );
    invalid.push(...ev2.invalid.map(e => e.message));
    await k.stop();
    assert.deepEqual(runSnapshot(k.home, runId), before);

    k = await startFlowKernel(t, { reuse: { root: k.root, home: k.home, workspace: k.workspace } });
    ev2 = await k.ws<any>();
    const p = await offered(k, sid, runId, 'resume');
    const res = await recover(k, sid, runId, req(p, 'resume'));
    assert.equal(res.status, 200, JSON.stringify(res.body));
    const held = await until(() => k.calls().find(c => c.event === 'waiting-file'), 'second docs attempt waits', 60_000);
    const cwd = String(held.cwd);
    const g = (...a: string[]) =>
      stepSync('git ' + a[0], () => execFileSync('git', a, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim());
    assert.notEqual(path.resolve(cwd), path.resolve(first.tasks[1].worktree));
    assert.equal(g('rev-parse', 'HEAD'), first.tasks[0].sha);
    assert.equal(lf(readFileSync(path.join(cwd, 'api.txt'), 'utf8')), 'verified\n');
    assert.throws(() => g('cat-file', '-e', 'HEAD:docs.txt'));
    assert.equal(readFileSync(path.join(first.tasks[1].worktree, 'docs.txt'), 'utf8'), 'UNVERIFIED_DRAFT');
    writeFileSync(path.join(k.root, 'c1-go.flag'), 'go');
    await waitForDelivery(k, sid, runId, ['CHECK_PERMISSION'], 90_000);
    assert.deepEqual(
      k.calls().filter(c => c.event === 'worker').map(c => c.match),
      ['[执行单] api ', '[执行单] docs ', '[执行单] docs '],
    );
    invalid.push(...ev2.invalid.map(e => e.message));
    assert.deepEqual(invalid, []);
  }));

  it('exit-checkpoint: three failed attempts keep three worktrees with their drafts and never move the candidate', { timeout: 240_000 }, traced(async t => {
    const k = await startFlowKernel(t, {
      script: {
        plan: { tasks: [task('solo', 'solo.txt')] },
        workers: [{ match: '[执行单] solo ', write: { 'solo.txt': 'UNVERIFIED_DRAFT' }, exit: 17, lines: ['退出 17'] }],
      },
    });
    const { ev, sid } = await boot(k, policyFor(k.workspace, { checks: false, review: false }));
    const runId = await approve(k, ev, sid);
    let last: any;
    for (let i = 1; i <= 3; i++) {
      last = await until(
        async () => {
          const p = await previewOf(k, sid, runId);
          return p && p.tasks[0]?.remaining === 3 - i ? p : undefined;
        },
        'checkpoint after attempt ' + i,
        120_000,
      );
      if (i < 3) assert.equal((await recover(k, sid, runId, req(last, 'resume'))).status, 200);
    }
    assert.deepEqual(last.actions, ['end']);
    assert.deepEqual(last.tasks.map((x: any) => x.status), ['blocked']);
    const invalid = ev.invalid.map(e => e.message);
    await k.stop();
    const snap = runSnapshot(k.home, runId);
    assert.equal(snap.phase, 'INTERRUPTED');
    assert.equal(snap.attempts.length, 3);
    assert.equal(new Set(snap.attempts.map((a: any) => a.path)).size, 3);
    for (const a of snap.attempts) assert.equal(readFileSync(path.join(a.path, 'solo.txt'), 'utf8'), 'UNVERIFIED_DRAFT');
    assert.deepEqual(snap.attempts.map((a: any) => [a.receipt, a.exitCode]), [['FAILED', 17], ['FAILED', 17], ['FAILED', 17]]);
    assert.equal(snap.candidateSha, snap.originalSha);
    assert.equal(last.expectedSha, snap.originalSha);
    assert.deepEqual(invalid, []);
  }));

  it('exit-checkpoint: a drifted candidate and a revoked check approval leave only end and refuse stale confirmations', { timeout: 240_000 }, traced(async t => {
    const k = await startFlowKernel(t, {
      script: {
        plan: { tasks: [task('api', 'api.txt')] },
        workers: [{ match: '[执行单] api ', write: { 'api.txt': 'UNVERIFIED_DRAFT' }, exit: 17, lines: ['退出 17'] }],
      },
    });
    const { ev, sid } = await boot(k, policyFor(k.workspace));
    const runId = await approve(k, ev, sid);
    const original = await offered(k, sid, runId, 'resume', 120_000);
    assert.deepEqual(original.actions, ['end', 'resume', 'reassign']);
    const alt = original.suggestion.alternatives[0].id as string;
    const porcelain = execFileSync('git', ['worktree', 'list', '--porcelain'], { cwd: k.workspace, encoding: 'utf8' }).split(/\r?\n\r?\n/);
    const block = porcelain.find(b => b.split(/\r?\n/).includes('branch refs/heads/' + original.candidateBranch));
    assert.ok(block, 'candidate worktree listed: ' + porcelain.join(' | '));
    const candidatePath = block.split(/\r?\n/)[0].replace(/^worktree /, '');
    const foreign = path.join(candidatePath, 'foreign.txt');
    writeFileSync(foreign, 'keep');
    const drifted = await previewOf(k, sid, runId);
    assert.deepEqual(drifted.actions, ['end']);
    assert.equal(drifted.reason, '现场需核对，已暂停操作。Git candidate HEAD or worktree changed since the last integration');
    for (const body of [{ ...req(drifted, 'reassign'), taskId: 'api', agentId: alt }, req(drifted, 'resume', 'resume-drift')]) {
      const r = await recover(k, sid, runId, body);
      assert.equal(r.status, 409);
      assert.equal(r.body.code, 'RECOVERY_CONFLICT');
    }
    assert.equal(readFileSync(foreign, 'utf8'), 'keep');
    unlinkSync(foreign);
    const back = await previewOf(k, sid, runId);
    assert.deepEqual(back.actions, ['end', 'resume', 'reassign']);
    assert.equal(back.revision, original.revision);

    assert.equal(
      (await k.api<any>('PUT /api/routing-policy', {
        body: { ...policyFor(k.workspace), approvedVerificationChecksByWorkspace: { [k.workspace]: [] } },
      })).status,
      200,
    );
    const revoked = await previewOf(k, sid, runId);
    assert.deepEqual(revoked.actions, ['end']);
    assert.equal(revoked.reason, '现场需核对，已暂停操作。原验证或复核授权已撤销，请重新审批');
    for (const body of [
      { ...req(revoked, 'reassign'), taskId: 'api', agentId: alt },
      req(original, 'resume', 'resume-old'),
      req(revoked, 'resume', 'resume-revoked'),
    ]) {
      const r = await recover(k, sid, runId, body);
      assert.equal(r.status, 409);
      assert.equal(r.body.code, 'RECOVERY_CONFLICT');
    }
    assert.equal(k.calls().filter(c => c.event === 'worker').length, 1);
    const invalid = ev.invalid.map(e => e.message);
    await k.stop();
    assert.equal(runSnapshot(k.home, runId).attempts.length, 1);
    assert.deepEqual(invalid, []);
  }));
});
