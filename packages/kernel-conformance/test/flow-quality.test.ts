// Review, quality gate and self-repair cases carried over from the deleted TypeScript kernel tests
// (5cd67ea): quality-gate, managed-run and delivery-stress. Each test name starts with the TS file it
// comes from. One kernel serves all cases; the project's `test` script (check.cjs) reacts to the
// files a candidate holds, so one consent covers every case.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import {
  approveAsShown,
  grantTestCommand, policyFor, requestPlan, seenOn, startFlowKernel, SUPERVISOR, task, until, waitForDelivery, withFlowDiagnostics, WORKER, WORKING_REASONS,
  type FlowKernel, type PlanTask, type WorkerRule,
} from '../src/flow.js';
import { STUB_CLI_NAMES, type EventSocket } from '../src/kernel.js';

/** A hang guard for a wait, not an expectation about speed. */
const WAIT_MS = 240_000;
/** Waits until the run is over and checks why it ended, so a wrong end fails at once instead of timing out. */
async function endsWith(k: FlowKernel, sid: string, runId: string, reason: string): Promise<any> {
  const receipt = await waitForDelivery(k, sid, runId, d => !WORKING_REASONS.includes(d.reason), WAIT_MS);
  assert.equal(receipt.reason, reason, JSON.stringify(receipt));
  return receipt;
}
const MISSING = 'af-not-installed';
const CHECK = [
  "const fs = require('node:fs');",
  `if (fs.existsSync('need-dep.txt')) require('${MISSING}');`,
  "if (fs.existsSync('plain-fail.txt')) require('node:assert/strict').equal(2, 3);",
  "if (fs.existsSync('mod.cjs')) require('./mod.cjs')();",
  '',
].join('\n');

describe('review, quality gate and self-repair', () => {
  let k: FlowKernel;
  let ev: EventSocket<any>;
  const invalid: string[] = [];
  const cleanups: Array<() => unknown> = [];
  const t = { after: (fn: () => unknown) => { cleanups.push(fn); } };
  const git = (...args: string[]) => k.git(...args);
  const setPolicy = async (options: { checks?: boolean } = {}) =>
    assert.equal((await k.api<any>('PUT /api/routing-policy', { body: policyFor(k.workspace, options) })).status, 200);

  before(async () => {
    k = await startFlowKernel(t, {
      script: { plan: { tasks: [task('seed', 'seed.txt')] }, workers: [
        // The member names a free model: a task may only be handed to a member that costs no more than the one before it.
        { match: '[执行单] seed ', write: { 'seed.txt': 'seed\n' }, lines: ['model: stub-mini/free', '已写入 seed.txt'] }] },
      prepare({ bin, workspace }) {
        // One member that writes, one that is installed but has no write adapter.
        for (const name of STUB_CLI_NAMES) if (![SUPERVISOR, WORKER, 'goose'].includes(name)) rmSync(process.platform === 'win32' ? path.join(bin, name + '.cmd') : path.join(bin, name));
        const run = (...args: string[]) => execFileSync('git', args, { cwd: workspace, stdio: 'ignore', windowsHide: true });
        const devDependencies = { [MISSING]: '1.0.0' };
        writeFileSync(path.join(workspace, 'package.json'), JSON.stringify({ name: 'quality', private: true, scripts: { test: 'node check.cjs' }, devDependencies }, null, 2) + '\n');
        writeFileSync(path.join(workspace, 'package-lock.json'), JSON.stringify({ name: 'quality', lockfileVersion: 3, requires: true, packages: {
          '': { name: 'quality', devDependencies },
          ['node_modules/' + MISSING]: { version: '1.0.0', resolved: `https://registry.npmjs.org/${MISSING}/-/${MISSING}-1.0.0.tgz`, integrity: 'sha512-' + Buffer.alloc(64, 7).toString('base64'), dev: true },
        } }, null, 2) + '\n');
        writeFileSync(path.join(workspace, '.gitignore'), 'node_modules/\n');
        writeFileSync(path.join(workspace, 'check.cjs'), CHECK);
        writeFileSync(path.join(workspace, 'old.cjs'), 'module.exports = 0;\n');
        run('add', '.');
        run('commit', '-q', '-m', 'quality fixture');
      },
    });
    ev = await k.ws<any>();
    await setPolicy();
    await grantTestCommand(k, ev, await session());
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  const session = async (): Promise<string> => {
    const created = await k.api<any>('POST /api/sessions', { body: { workspacePath: k.workspace } });
    assert.equal(created.status, 201);
    return created.body.session.session.id;
  };
  const detail = async (sid: string): Promise<any> => (await k.api<any>('GET /api/sessions/{id}', { params: { id: sid } })).body.session;
  const thread = async (sid: string, title: string): Promise<any> => (await detail(sid)).threads.find((x: any) => x.title === title);
  const feedback = async (sid: string): Promise<any[]> => (await detail(sid)).messages.filter((m: any) => m.type === 'EXECUTION_FEEDBACK');
  const preview = async (sid: string, runId: string): Promise<any> =>
    ((await k.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sid } })).body as any[]).find(p => p.runId === runId);
  const approve = async (sid: string, tasks: PlanTask[], workers: WorkerRule[], extra: Record<string, unknown> = {}, before?: (planId: string, messageId: string) => Promise<void>): Promise<string> => {
    k.setScript({ plan: { tasks }, workers });
    const card = await requestPlan(k, ev, sid);
    const planId = card.message.planPayload.planId;
    await before?.(planId, card.message.id);
    const res = await approveAsShown(k, sid, { planId, messageId: card.message.id, ...extra });
    assert.equal(res.status, 200, JSON.stringify(res.body));
    return 'run_' + planId;
  };
  /** Stub calls since `from` that match `event`. */
  const since = (from: number, event: string) => k.calls().slice(from).filter(c => c.event === event);
  const HALF = ['只有一个名额', '重复请求不会扣减名额'];

  it('quality-gate: a run the supervisor worked on is never reviewed by it, nor merged', { timeout: 900_000 }, async () => {
    const sid = await session();
    const head = git('rev-parse', 'HEAD');
    const from = k.calls().length;
    const self = task('self', 'self.txt');
    const runId = await approve(sid, [self], [{ match: '[执行单] self ', write: { 'self.txt': 'mine\n' } }], { editedTasks: [{ ...self, agentId: SUPERVISOR }] });
    const receipt = await endsWith(k, sid, runId, 'REVIEW_UNAVAILABLE');
    assert.deepEqual(since(from, 'worker').map(c => c.name), [SUPERVISOR]);
    assert.equal(receipt.execution, 'returned');
    assert.equal(receipt.quality.state, 'conflict');
    assert.equal(receipt.canCheck, false);
    assert.equal(since(from, 'review').length, 0);
    assert.match((await feedback(sid))[0].content, /主控参与过本轮执行，不能复核自己的交付/);
    assert.equal(git('rev-parse', 'HEAD'), head);
  });

  it('quality-gate: without approved checks nothing is checked or reviewed and no criterion counts as passed', { timeout: 900_000 }, async () => {
    const sid = await session();
    const head = git('rev-parse', 'HEAD');
    const from = k.calls().length;
    await setPolicy({ checks: false });
    try {
      const runId = await approve(sid, [task('open', 'open.txt', { acceptanceCriteria: HALF })], [{ match: '[执行单] open ', write: { 'open.txt': 'open\n' } }]);
      const receipt = await endsWith(k, sid, runId, 'CHECK_PERMISSION');
      assert.equal(receipt.quality.state, 'unchecked');
      assert.deepEqual(receipt.quality.rows.map((r: any) => [r.label, r.status]), HALF.map(label => [label, 'missing']));
      assert.deepEqual(receipt.verified, []);
      assert.equal(receipt.preflight.results, undefined);
      assert.equal(since(from, 'review').length, 0);
      const [message] = await feedback(sid);
      assert.match(message.content, /未授权自动验证，未合入/);
      assert.equal(message.senderId, 'system');
      // The session is set back right after the result message.
      await until(async () => (await detail(sid)).session.planStatus === 'IDLE' || undefined, 'the session is idle again', WAIT_MS);
      assert.equal(git('rev-parse', 'HEAD'), head);
    } finally {
      await setPolicy();
    }
  });

  it('managed-run: a solo team runs one member, is reviewed outside the project and merged', { timeout: 900_000 }, async () => {
    const sid = await session();
    const from = k.calls().length;
    k.setScript({ plan: { tasks: [task('solo', 'solo.txt')] }, workers: [{ match: '[执行单] solo ', write: { 'solo.txt': 'solo\n' } }] });
    const card = await requestPlan(k, ev, sid);
    const planId = card.message.planPayload.planId;
    const catalog = await k.api<any>('GET /api/sessions/{id}/plan/{planId}/teams', { params: { id: sid, planId } });
    const solo = catalog.body.builtins.find((b: any) => b.template.mode === 'solo');
    const shown = await k.api<any>('POST /api/sessions/{id}/plan/{planId}/teams', { params: { id: sid, planId }, body: solo.template });
    assert.equal(shown.status, 200, JSON.stringify(shown.body));
    const res = await approveAsShown(k, sid, { planId, messageId: card.message.id, revisionCount: 0, teamChoice: { stamp: shown.body.stamp, template: shown.body.template } });
    assert.equal(res.status, 200, JSON.stringify(res.body));
    const receipt = await endsWith(k, sid, 'run_' + planId, 'MERGED');
    const stored = (await detail(sid)).messages.find((m: any) => m.planPayload?.planId === planId).planPayload.team;
    assert.equal(stored.template.mode, 'solo');
    assert.equal(stored.reviewer, SUPERVISOR);
    assert.deepEqual(since(from, 'worker').map(c => c.name), [stored.template.members[0].id]);
    assert.notEqual(stored.template.members[0].id, SUPERVISOR);
    assert.equal(git('rev-parse', 'HEAD'), receipt.candidate);
    // The reviewer runs in an empty folder of its own (gone by now), not in the project or a worktree.
    const [review] = since(from, 'review');
    assert.match(path.basename(String(review.cwd)), /^agentflagship-review-/);
  });

  it('managed-run: a task that never delivers ends after 6/6 attempts and blocks its dependant; independent work stays in the candidate, and no earlier evidence leaks in', { timeout: 900_000 }, async () => {
    const sid = await session();
    const good = await approve(sid, [task('good', 'good.txt')], [{ match: '[执行单] good ', write: { 'good.txt': 'good\n' } }]);
    await endsWith(k, sid, good, 'MERGED');
    const head = git('rev-parse', 'HEAD');
    const from = k.calls().length;
    const runId = await approve(sid, [task('stuck', 'stuck.txt'), task('child', 'child.txt', { dependsOn: ['stuck'] }), task('alone', 'alone.txt')], [
      { match: '[执行单] stuck ', lines: ['我已经写好了。'] }, { match: '[执行单] child ', write: { 'child.txt': 'child\n' } }, { match: '[执行单] alone ', write: { 'alone.txt': 'kept\n' } }]);
    const receipt = await endsWith(k, sid, runId, 'WORK_INCOMPLETE');
    assert.deepEqual(since(from, 'worker').map(c => c.match).sort(), ['[执行单] alone ', ...Array(6).fill('[执行单] stuck ')]);
    assert.equal(since(from, 'review').length, 0);
    assert.equal(git('show', receipt.candidate + ':alone.txt'), 'kept');
    assert.throws(() => git('cat-file', '-e', receipt.candidate + ':child.txt'));
    assert.equal((await thread(sid, '写入 child.txt')).latestLine, '前置任务未交付，本任务未派发');
    assert.equal(git('rev-parse', 'HEAD'), head);
    const messages = await feedback(sid);
    assert.equal(messages.length, 2);
    assert.match(messages[1].content, /stuck 已用尽 6\/6 次尝试/);
    assert.doesNotMatch(messages[1].content, /主控验收通过|已合入目标工作区|good\.txt/);
  });

  it('managed-run: a delivery that only succeeds on the fifth attempt is accepted', { timeout: 900_000 }, async () => {
    const sid = await session();
    const from = k.calls().length;
    const runId = await approve(sid, [task('late', 'late.txt')], [{ match: '[执行单] late ', attempts: [{}, {}, {}, {}, { write: { 'late.txt': 'ready\n' } }] }]);
    const receipt = await endsWith(k, sid, runId, 'MERGED');
    assert.equal(since(from, 'worker').length, 5);
    const done = await thread(sid, '写入 late.txt');
    assert.deepEqual([done.status, done.attempt, done.maxAttempts, done.receipt.status], ['DONE', 5, 6, 'PASSED']);
    assert.equal(receipt.quality.tasks[0].attempts, 5);
    assert.equal(git('show', 'HEAD:late.txt'), 'ready');
  });

  it('managed-run: an untouched old file and a second file never written are both sent back by name', { timeout: 900_000 }, async () => {
    const sid = await session();
    const from = k.calls().length;
    const reasons: Record<string, string> = {};
    const runId = await approve(sid, [
      task('stale', 'old.cjs', { targetFiles: ['old.cjs', 'stale-note.txt'], writeScope: ['old.cjs', 'stale-note.txt'] }),
      task('other', 'new.cjs', { targetFiles: ['new.cjs', 'other-note.txt'], writeScope: ['new.cjs', 'other-note.txt'], dependsOn: ['stale'] }),
    ], [
      { match: '[执行单] stale ', attempts: [{ write: { 'stale-note.txt': 'report\n' } }, { write: { 'stale-note.txt': 'report\n', 'old.cjs': 'module.exports = 1;\n' } }] },
      { match: '[执行单] other ', attempts: [{ write: { 'new.cjs': 'module.exports = 1;\n' } }, { write: { 'new.cjs': 'module.exports = 1;\n', 'other-note.txt': 'report\n' } }] },
    ]);
    await endsWith(k, sid, runId, 'MERGED');
    for (const e of ev.events) if (e.type === 'THREAD_UPDATED' && e.thread.sessionId === sid && e.thread.status === 'REWORKING') reasons[e.thread.title] = e.thread.receipt?.summary ?? '';
    assert.deepEqual(since(from, 'worker').map(c => c.match), ['[执行单] stale ', '[执行单] stale ', '[执行单] other ', '[执行单] other ']);
    assert.match(reasons['写入 old.cjs'], /old\.cjs/);
    assert.doesNotMatch(reasons['写入 old.cjs'], /stale-note\.txt/);
    assert.match(reasons['写入 new.cjs'], /other-note\.txt/);
    assert.doesNotMatch(reasons['写入 new.cjs'], /new\.cjs/);
    assert.equal(git('show', 'HEAD:old.cjs'), 'module.exports = 1;');
  });

  it('managed-run: a diff too large to read is not reviewed: INCOMPLETE_DIFF, nothing merged', { timeout: 900_000 }, async () => {
    const sid = await session();
    const head = git('rev-parse', 'HEAD');
    const from = k.calls().length;
    const runId = await approve(sid, [task('big', 'big.txt')], [{ match: '[执行单] big ', write: { 'big.txt': 'new data\n'.repeat(8100) } }]);
    const receipt = await endsWith(k, sid, runId, 'INCOMPLETE_DIFF');
    assert.equal(receipt.execution, 'returned');
    assert.equal(receipt.coverage.readable, false);
    assert.equal(receipt.coverage.blocks.length, 3);
    assert.deepEqual(receipt.preflight.results, []);
    assert.deepEqual([since(from, 'worker').length, since(from, 'review').length], [1, 0]);
    assert.equal(git('rev-parse', 'HEAD'), head);
  });

  it('managed-run: a failing check nobody can be blamed for ends as REWORK, without a review or a second try', { timeout: 900_000 }, async () => {
    const sid = await session();
    const head = git('rev-parse', 'HEAD');
    const from = k.calls().length;
    const runId = await approve(sid, [task('plain', 'plain-fail.txt')], [{ match: '[执行单] plain ', write: { 'plain-fail.txt': 'x\n' } }]);
    const receipt = await endsWith(k, sid, runId, 'REWORK');
    assert.equal(receipt.review, 'rework');
    assert.deepEqual(receipt.preflight.results, [{ name: 'test', exitCode: 1, status: 'failed' }]);
    assert.deepEqual([since(from, 'worker').length, since(from, 'review').length], [1, 0]);
    assert.equal(git('rev-parse', 'HEAD'), head);
  });

  it('managed-run: a real test failure goes back to the one file it names, with the place but not the log text', { timeout: 900_000 }, async () => {
    const sid = await session();
    const from = k.calls().length;
    const runId = await approve(sid, [task('mod', 'mod.cjs'), task('docs', 'mod-docs.txt')], [
      { match: '[执行单] mod ', attempts: [{ write: { 'mod.cjs': "module.exports = () => {\n  throw new TypeError('PRIVATE_OUTPUT');\n};\n" } }, { write: { 'mod.cjs': 'module.exports = () => true;\n' } }] },
      { match: '[执行单] docs ', write: { 'mod-docs.txt': 'docs\n' } }]);
    const receipt = await endsWith(k, sid, runId, 'MERGED');
    assert.deepEqual(since(from, 'worker').map(c => c.match).sort(), ['[执行单] docs ', '[执行单] mod ', '[执行单] mod ']);
    assert.deepEqual(since(from, 'review').map(c => c.candidateSha), [receipt.candidate]);
    const reworked = await thread(sid, '写入 mod.cjs');
    assert.match(reworked.reworkReason, /test 退出码 1；TypeError，位置 mod\.cjs:2/);
    assert.doesNotMatch(reworked.reworkReason, /PRIVATE_OUTPUT|[A-Za-z]:\\|\/(?:tmp|var|home)\//);
    assert.equal(git('rev-parse', 'HEAD'), receipt.candidate);
  });

  it('managed-run: nobody is agreed to where the named member cannot write files; one that is not there waits, the user hands the task to an offered member and it runs there', { timeout: 900_000 }, async () => {
    const sid = await session();
    const from = k.calls().length;
    const named = task('named', 'named.txt');
    const runId = await approve(sid, [named], [{ match: '[执行单] named ', write: { 'named.txt': 'named\n' } }], { editedTasks: [{ ...named, agentId: 'opencode' }] }, async (planId, messageId) => {
      const refused = await approveAsShown(k, sid, { planId, messageId, editedTasks: [{ ...named, agentId: 'goose' }] });
      assert.deepEqual([refused.status, refused.body.code], [404, undefined], JSON.stringify(refused.body));
      assert.match(refused.body.error, /没有派工：现在没有能做“写入 named\.txt”的成员和模型/);
      assert.equal((await detail(sid)).messages.find((m: any) => m.id === messageId).planPayload.status, 'PENDING');
      assert.equal((await detail(sid)).threads.length, 0);
    });
    const line = '等待指定成员 opencode（未就绪或不具备所需执行能力），请检查设置后恢复或取消';
    const waits = await withFlowDiagnostics(k, () => until(async () => { const x = await thread(sid, '写入 named.txt'); return x?.latestLine?.startsWith('等待指定成员') ? x : undefined; }, 'the wait line', WAIT_MS));
    assert.deepEqual([waits.status, waits.latestLine], ['PENDING', line]);
    const p = await until(async () => (await preview(sid, runId)) ?? undefined, 'the recovery entry', WAIT_MS);
    assert.equal(since(from, 'worker').length, 0);
    assert.ok(p.actions.includes('reassign'));
    assert.deepEqual(p.suggestion.alternatives.map((a: any) => a.id), [WORKER]);
    const body = { action: 'reassign', revision: p.revision, expectedSha: p.expectedSha, idempotencyKey: 'named', taskId: 'named' };
    const reassign = (agentId: string) => k.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: sid, runId }, body: { ...body, agentId, ...seenOn(p, 'reassign', agentId) } });
    assert.equal((await reassign(SUPERVISOR)).status, 409, 'only an offered member can take it over');
    assert.equal(since(from, 'worker').length, 0);
    const changed = await reassign(WORKER);
    assert.equal(changed.status, 200, JSON.stringify(changed.body));
    await endsWith(k, sid, runId, 'MERGED');
    assert.deepEqual(since(from, 'worker').map(c => c.name), [WORKER]);
  });

  it('managed-run: a member named with @ whose CLI crashes is not run again, and its half-done work stays', { timeout: 900_000 }, async () => {
    const sid = await session();
    const head = git('rev-parse', 'HEAD');
    const from = k.calls().length;
    k.setScript({ workers: [{ match: 'half.txt', write: { 'half.txt': 'partial\n' }, lines: ['开始写入 half.txt'], exit: 17 }] });
    const sent = await k.api<any>('POST /api/sessions/{id}/messages', { params: { id: sid }, body: { content: `@${WORKER} 在工作区根目录写入 half.txt` } });
    assert.equal(sent.status, 201);
    const failed = await withFlowDiagnostics(k, () => until(async () => (await detail(sid)).threads.find((x: any) => x.status === 'FAILED'), 'the task to fail', WAIT_MS));
    // The session is set back once the run is over, so a second attempt would have started by then.
    await until(async () => (await detail(sid)).session.planStatus !== 'EXECUTING' || undefined, 'the run to end', WAIT_MS);
    assert.equal(since(from, 'worker').length, 1);
    assert.equal(failed.receipt.summary, 'CLI 已退出（退出码 17），未交付，已保留现场。');
    assert.equal(readFileSync(path.join(failed.worktreePath, 'half.txt'), 'utf8').trim(), 'partial');
    assert.equal(git('rev-parse', 'HEAD'), head);
  });

  it('delivery-stress: a missing dependency keeps the candidate; doing nothing and restarting installs and runs nothing', { timeout: 900_000 }, async () => {
    const sid = await session();
    const head = git('rev-parse', 'HEAD');
    const from = k.calls().length;
    const runId = await approve(sid, [task('dep', 'need-dep.txt')], [{ match: '[执行单] dep ', write: { 'need-dep.txt': 'x\n' } }]);
    const receipt = await endsWith(k, sid, runId, 'MISSING_DEPENDENCY');
    assert.deepEqual(receipt.preflight.results, [{ name: 'test', exitCode: 1, status: 'missing' }]);
    const p = await until(async () => { const x = await preview(sid, runId); return x?.actions.includes('prepare') ? x : undefined; }, 'prepare offered', WAIT_MS);
    invalid.push(...ev.invalid.map(e => e.message));
    await k.stop();
    k = await startFlowKernel(t, { reuse: { root: k.root, home: k.home, workspace: k.workspace } });
    ev = await k.ws<any>();
    const again = await preview(sid, runId);
    assert.deepEqual([again.expectedSha, again.actions], [receipt.candidate, p.actions]);
    const later = await endsWith(k, sid, runId, 'MISSING_DEPENDENCY');
    assert.equal(later.candidate, receipt.candidate);
    assert.deepEqual([since(from, 'worker').length, since(from, 'review').length], [1, 0]);
    const trees = git('worktree', 'list', '--porcelain').split('\n').filter(l => l.startsWith('worktree ')).map(l => l.slice(9));
    for (const dir of trees) assert.ok(!existsSync(path.join(dir, 'node_modules', MISSING)), dir);
    assert.equal(git('rev-parse', 'HEAD'), head);
  });

  it('no event seen on the socket broke the schema', () => {
    assert.deepEqual([...invalid, ...ev.invalid.map(e => e.message)], []);
  });
});
