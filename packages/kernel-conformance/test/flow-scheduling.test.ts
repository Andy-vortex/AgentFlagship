// Scheduling cases carried over from the deleted TypeScript kernel tests (5cd67ea): dispatch-slots,
// dispatch-workspaces, managed-run (AF15) and workbench. Each test name starts with the TS file it
// comes from. Workers are held with `waitForFile`, so every count is taken while they cannot move;
// nothing here measures how fast something is.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { after, afterEach, before, describe, it } from 'node:test';
import {
  approveAsShown, flowDiagnostics,
  onlyMembers, policyFor, requestPlan, startFlowKernel, task, TEST_SCRIPT, until, waitForDelivery, withFlowDiagnostics, WORKER, WORKING_REASONS,
  type FlowKernel, type PlanTask, type StubCall, type WorkerRule,
} from '../src/flow.js';
import type { EventSocket } from '../src/kernel.js';

/** Eight members besides the supervisor: more than the global limit of six. */
const MEMBERS = [WORKER, 'opencode', 'aider', 'grok', 'gemini', 'qwen', 'kimi', 'copilot'];

function git(cwd: string, ...args: string[]): string {
  return execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true }).trim();
}

/** A project like the flow fixture, with a file that names its owner. */
function gitProject(dir: string, owner: string): void {
  mkdirSync(dir, { recursive: true });
  writeFileSync(path.join(dir, 'package.json'), JSON.stringify({ name: 'flow-fixture', private: true, scripts: { test: TEST_SCRIPT } }, null, 2) + '\n');
  writeFileSync(path.join(dir, 'owner.txt'), owner + '\n');
  git(dir, 'init', '-q', '-b', 'main');
  git(dir, 'config', 'user.name', 'Fixture');
  git(dir, 'config', 'user.email', 'fixture@example.invalid');
  git(dir, 'config', 'commit.gpgsign', 'false');
  git(dir, 'add', '.');
  git(dir, 'commit', '-q', '-m', 'fixture');
}

/** A hang guard for a wait, not an expectation about speed. */
const WAIT_MS = 240_000;
/** For a failure only: how each task of the session came to its end, in the words of the kernel. */
async function endings(k: FlowKernel, sid: string): Promise<string> {
  try {
    const { threads } = (await k.api<any>('GET /api/sessions/{id}', { params: { id: sid } })).body.session;
    return '\nthreads:\n' + threads.map((t: any) => JSON.stringify({ title: t.title, status: t.status, attempt: t.attempt, latestLine: t.latestLine, receipt: t.receipt })).join('\n');
  } catch (error) {
    return '\nthreads: could not be read: ' + String(error);
  }
}
/** Waits until the run is over and checks why it ended, so a wrong end fails at once instead of timing out. */
async function endsWith(k: FlowKernel, sid: string, runId: string, reason: string): Promise<any> {
  const receipt = await waitForDelivery(k, sid, runId, d => !WORKING_REASONS.includes(d.reason), WAIT_MS);
  if (receipt.reason !== reason) assert.equal(receipt.reason, reason, JSON.stringify(receipt) + await endings(k, sid) + flowDiagnostics(k));
  return receipt;
}
const lf = (s: string) => s.replace(/\r\n/g, '\n');
const idOf = (c: StubCall) => /^\[执行单\] (\S+) $/.exec(String(c.match))?.[1] ?? '?';
/** A task whose worker writes `<id>.txt` and then waits for its own flag file. */
const held = (id: string): WorkerRule => ({ match: `[执行单] ${id} `, write: { [`${id}.txt`]: `delivered ${id}\n` }, waitForFile: `go/${id}` });

/** The workers running after each line of the stub log (started, not exited yet). */
function runningOverTime(calls: StubCall[]): StubCall[][] {
  const running = new Map<number, StubCall>();
  const out: StubCall[][] = [];
  for (const c of calls) {
    if (c.event === 'worker') running.set(c.pid!, c);
    else if (c.event === 'exit') running.delete(c.pid!);
    else continue;
    out.push([...running.values()]);
  }
  return out;
}

describe('scheduling across sessions and repositories', () => {
  let k: FlowKernel;
  let ev: EventSocket<any>;
  const cleanups: Array<() => unknown> = [];
  before(async () => {
    k = await startFlowKernel({ after: (fn: () => unknown) => { cleanups.push(fn); } }, {
      scriptedClis: [...MEMBERS, 'kiro-cli'],
      prepare({ bin, root }) {
        onlyMembers(bin, [...MEMBERS, 'kiro-cli']);
        mkdirSync(path.join(root, 'go'));
        gitProject(path.join(root, 'beta', 'repo'), 'beta');
        gitProject(path.join(root, 'gamma', 'repo'), 'gamma');
      },
    });
    ev = await k.ws<any>();
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });
  // A case that failed half way leaves members held; they would starve every later case.
  const planned = new Set<string>();
  afterEach(async () => {
    for (const id of planned) release(id);
    await until(() => running().length === 0 || undefined, 'the members of this case to finish', WAIT_MS);
  });

  const release = (id: string) => writeFileSync(path.join(k.root, 'go', id), '');
  const waiting = () => k.calls().filter(c => c.event === 'waiting-file').map(c => path.basename(String(c.file)));
  const running = () => runningOverTime(k.calls()).at(-1) ?? [];
  const reach = (n: number) => withFlowDiagnostics(k, () => until(() => waiting().length >= n || undefined, `${n} workers waiting`, WAIT_MS));
  /** Nobody beyond the `n` held members starts in the next seconds; a slow machine can only hide a breach, not cause one. */
  const stays = async (n: number): Promise<void> => {
    for (const end = Date.now() + 5_000; Date.now() < end; await new Promise(resolve => setTimeout(resolve, 100))) {
      assert.equal(waiting().length, n, 'one more member started');
    }
  };
  const session = async (workspacePath: string): Promise<string> => {
    const created = await k.api<any>('POST /api/sessions', { body: { workspacePath } });
    assert.equal(created.status, 201);
    return created.body.session.session.id;
  };
  const setPolicy = async (workerConcurrency?: number) => assert.equal((await k.api<any>('PUT /api/routing-policy', {
    body: policyFor(k.workspace, { checks: false, review: false, workerConcurrency }) })).status, 200);
  const threads = async (sid: string): Promise<any[]> => (await k.api<any>('GET /api/sessions/{id}', { params: { id: sid } })).body.session.threads;
  /** Plans and approves `tasks` in `sid`; the worker rules stay those of the last setScript. */
  const start = async (sid: string, tasks: PlanTask[], workers: WorkerRule[], edited?: PlanTask[]): Promise<string> => {
    for (const t of tasks) planned.add(t.id);
    k.setScript({ plan: { tasks }, workers });
    const card = await requestPlan(k, ev, sid);
    const planId = card.message.planPayload.planId;
    const res = await approveAsShown(k, sid, { planId, messageId: card.message.id, ...(edited ? { editedTasks: edited } : {}) });
    assert.equal(res.status, 200, JSON.stringify(res.body));
    return 'run_' + planId;
  };

  it('dispatch-workspaces: four sessions on three repositories share six slots, three per repository, one task per member', { timeout: 600_000 }, async () => {
    await setPolicy();
    const beta = path.join(k.root, 'beta', 'repo');
    const gamma = path.join(k.root, 'gamma', 'repo');
    // The first two sessions work in the same repository.
    const plan = [
      { cwd: k.workspace, ids: ['a1', 'a2', 'a3', 'a4'] },
      { cwd: k.workspace, ids: ['b1', 'b2', 'b3'] },
      { cwd: beta, ids: ['c1', 'c2', 'c3', 'c4'] },
      { cwd: gamma, ids: ['d1', 'd2', 'd3'] },
    ];
    const repoOf = (id: string) => 'ab'.includes(id[0]) ? 'shared' : id[0];
    const all = plan.flatMap(p => p.ids);
    const rules = all.map(held);
    const heads = plan.map(p => git(p.cwd, 'rev-parse', 'HEAD'));
    const runs: Array<{ sid: string; runId: string }> = [];
    const add = async (i: number) => {
      const sid = await session(plan[i].cwd);
      runs.push({ sid, runId: await start(sid, plan[i].ids.map(id => task(id, id + '.txt')), rules) });
    };

    await add(0);
    await add(1);
    await reach(3);
    await add(2);
    await reach(6);
    await add(3);
    await stays(6);
    const first = running();
    assert.equal(first.length, 6);
    assert.equal(new Set(first.map(c => c.name)).size, 6, 'six different members');
    assert.deepEqual(first.map(c => repoOf(idOf(c))).sort(), ['c', 'c', 'c', 'shared', 'shared', 'shared']);

    // Each finished task lets exactly one more start, in whichever run is next.
    const done: string[] = [];
    for (let i = 1; i <= 3; i++) {
      const next = waiting().find(id => !done.includes(id))!;
      done.push(next);
      release(next);
      await reach(6 + i);
      assert.equal(waiting().length, 6 + i, 'one finished, one started');
      assert.equal(running().length, 6);
    }
    for (const id of all) release(id);
    for (const { sid, runId } of runs) await endsWith(k, sid, runId, 'CHECK_PERMISSION');

    const calls = k.calls();
    const started = calls.filter(c => c.event === 'worker');
    assert.deepEqual(started.map(idOf).sort(), [...all].sort(), 'every task ran once');
    assert.equal(new Set(started.map(c => c.cwd)).size, all.length, 'each in a worktree of its own');
    const samples = runningOverTime(calls);
    assert.equal(Math.max(...samples.map(s => s.length)), 6);
    for (const s of samples) {
      assert.equal(new Set(s.map(c => c.name)).size, s.length, 'no member runs two tasks: ' + s.map(c => c.name + ':' + idOf(c)).join(' '));
      for (const repo of ['shared', 'c', 'd']) assert.ok(s.filter(c => repoOf(idOf(c)) === repo).length <= 3, repo);
    }
    for (const [i, { sid, runId }] of runs.entries()) {
      const { cwd, ids } = plan[i];
      const receipt = await endsWith(k, sid, runId, 'CHECK_PERMISSION');
      const base = git(cwd, 'ls-tree', '-r', '--name-only', heads[i]).split('\n');
      assert.deepEqual(git(cwd, 'ls-tree', '-r', '--name-only', String(receipt.candidate)).split('\n').sort(), [...base, ...ids.map(id => id + '.txt')].sort());
      for (const id of ids) assert.equal(git(cwd, 'show', `${receipt.candidate}:${id}.txt`), 'delivered ' + id);
      assert.deepEqual((await threads(sid)).map(x => [x.title, x.status]).sort(), ids.map(id => [`写入 ${id}.txt`, 'DONE']).sort());
      assert.equal(git(cwd, 'rev-parse', 'HEAD'), heads[i]);
      assert.equal(git(cwd, 'status', '--porcelain'), '');
    }
  });

  for (const limit of [1, 6]) it(`managed-run: workerConcurrency ${limit} is how many tasks of one repository run at once`, { timeout: 600_000 }, async () => {
    await setPolicy(limit);
    const sid = await session(k.workspace);
    const ids = Array.from({ length: limit + 1 }, (_, i) => `n${limit}x${i}`);
    const before = k.calls().length;
    const seen = waiting().length;
    const runId = await start(sid, ids.map(id => task(id, id + '.txt')), ids.map(held));
    for (let i = 0; i <= 1; i++) {
      await reach(seen + limit + i);
      await stays(seen + limit + i);
      assert.equal(running().length, limit);
      if (i < 1) release(waiting()[seen + i]);
    }
    for (const id of ids) release(id);
    await endsWith(k, sid, runId, 'CHECK_PERMISSION');
    const mine = k.calls().slice(before);
    assert.equal(Math.max(...runningOverTime(mine).map(s => s.length)), limit);
    assert.deepEqual(mine.filter(c => c.event === 'worker').map(idOf).sort(), [...ids].sort());
  });

  it('dispatch-slots: a free member of the matching trade is preferred to the one the plan names', { timeout: 600_000 }, async () => {
    await setPolicy();
    const sid = await session(k.workspace);
    const before = k.calls().length;
    const design = task('plan1', 'unused', { role: 'design', title: '设计', executionSpec: '阅读项目结构并给出一句设计结论，不要修改任何文件。', targetFiles: [], writeScope: [], agentId: WORKER, acceptanceCriteria: ['给出设计'] });
    const ids = ['impl1', 'impl2', 'plan1'];
    const runId = await start(sid, [task('impl1', 'impl1.txt', { agentId: 'grok' }), task('impl2', 'impl2.txt', { agentId: 'aider' }), design],
      [held('impl1'), held('impl2'), { match: '[执行单] plan1 ', waitForFile: 'go/plan1' }]);
    await withFlowDiagnostics(k, () => until(() => k.calls().slice(before).filter(c => c.event === 'waiting-file').length === 3 || undefined, 'all three waiting', WAIT_MS));
    const who = Object.fromEntries(k.calls().slice(before).filter(c => c.event === 'worker').map(c => [idOf(c), c.name]));
    for (const id of ids) release(id);
    // grok is no coder by its trade, codex is; aider is one, so the plan's choice stays; the design goes to kiro.
    assert.deepEqual(who, { impl1: WORKER, impl2: 'aider', plan1: 'kiro-cli' });
    await endsWith(k, sid, runId, 'CHECK_PERMISSION');
  });

  it('managed-run: overlapping write scopes need an order; the later task starts from the earlier version', { timeout: 600_000 }, async () => {
    await setPolicy();
    const sid = await session(k.workspace);
    const one = task('ord1', 'ord1.txt');
    const two = task('ord2', 'ord2.txt');
    const before = k.calls().length;
    planned.add('ord2');
    k.setScript({ plan: { tasks: [one, two] }, workers: [
      { match: '[执行单] ord1 ', write: { 'ord1.txt': 'first\n' } }, { match: '[执行单] ord2 ', write: { 'ord1.txt': 'second\n' }, waitForFile: 'go/ord2' }] });
    const card = await requestPlan(k, ev, sid);
    const approve = (editedTasks: PlanTask[]) => approveAsShown(k, sid, { planId: card.message.planPayload.planId, messageId: card.message.id, editedTasks });
    const clash = { ...two, targetFiles: ['ord1.txt'], writeScope: ['ord1.txt'] };
    const refused = await approve([one, clash]);
    assert.equal(refused.status, 404);
    assert.match(String(refused.body.error), /无依赖的任务写入范围重叠/);
    assert.equal(k.calls().slice(before).filter(c => c.event === 'worker').length, 0);
    const approved = await approve([one, { ...clash, dependsOn: ['ord1'] }]);
    assert.equal(approved.status, 200, JSON.stringify(approved.body));
    const second = await withFlowDiagnostics(k, () => until(() => k.calls().slice(before).find(c => c.event === 'waiting-file'), 'the second task', WAIT_MS));
    assert.equal(git(String(second.cwd), 'show', 'HEAD:ord1.txt'), 'first');
    release('ord2');
    const runId = 'run_' + card.message.planPayload.planId;
    const receipt = await endsWith(k, sid, runId, 'CHECK_PERMISSION');
    assert.equal(git(k.workspace, 'show', receipt.candidate + ':ord1.txt'), 'second');
    const mine = k.calls().slice(before);
    assert.deepEqual(mine.filter(c => c.event === 'worker').map(idOf), ['ord1', 'ord2']);
    assert.equal(Math.max(...runningOverTime(mine).map(s => s.length)), 1);
  });

  it('no event seen on the socket broke the schema', () => {
    assert.deepEqual(ev.invalid.map(e => e.message), []);
  });
});

describe('workbench: two projects of the same name', () => {
  it('workbench: same task and file names in two projects never cross; switching, closing and a restart keep each project\'s own state', { timeout: 900_000 }, async t => {
    let k = await startFlowKernel(t, {
      scriptedClis: MEMBERS,
      prepare({ bin, root }) {
        onlyMembers(bin, [WORKER, 'gemini']);
        for (const name of ['alpha', 'beta']) gitProject(path.join(root, name, 'repo'), name);
      },
    });
    let ev = await k.ws<any>();
    const projects = ['alpha', 'beta'].map(name => ({ name, dir: path.join(k.root, name, 'repo'), sid: '' }));
    const policy = policyFor(k.workspace);
    for (const { dir } of projects) {
      policy.approvedVerificationChecksByWorkspace[dir] = ['test'];
      policy.cliReviewByWorkspace[dir] = true;
    }
    assert.equal((await k.api<any>('PUT /api/routing-policy', { body: policy })).status, 200);
    for (const p of projects) p.sid = (await k.api<any>('POST /api/sessions', { body: { workspacePath: p.dir } })).body.session.session.id;
    const out = (name: string) => task('out', 'out.txt', { executionSpec: `项目标记<${name}>：在工作区根目录创建 out.txt。` });
    const rules = (flag?: string) => projects.map(({ name }): WorkerRule => ({ match: `项目标记<${name}>`, write: { 'out.txt': name + '\n' }, ...(flag ? { waitForFile: flag } : {}) }));
    const card = async (p: { name: string; sid: string }, flag?: string) => {
      k.setScript({ plan: { tasks: [out(p.name)] }, workers: rules(flag) });
      return requestPlan(k, ev, p.sid);
    };
    const approve = async (sid: string, c: Awaited<ReturnType<typeof card>>) => {
      const res = await approveAsShown(k, sid, { planId: c.message.planPayload.planId, messageId: c.message.id });
      assert.equal(res.status, 200, JSON.stringify(res.body));
      return 'run_' + c.message.planPayload.planId;
    };
    const board = async () => (await k.api<any>('GET /api/workbench')).body;
    const change = async (body: Record<string, unknown>) => assert.equal((await k.api<any>('PATCH /api/workbench', { body, unchecked: true })).status, 200);
    const of = (view: any, dir: string) => view.projects.find((x: any) => x.path === dir);

    // The first run of each project only collects the consent for its test command.
    for (const p of projects) {
      await endsWith(k, p.sid, await approve(p.sid, await card(p)), 'CHECK_PERMISSION');
      const pending = (await k.api<any>('GET /api/workspace-commands', { query: { workspacePath: p.dir } })).body.requests.filter((r: any) => r.status === 'pending');
      assert.equal(pending.length, 1);
      assert.equal((await k.api<any>('POST /api/workspace-commands/{id}/decision', { params: { id: pending[0].id }, body: { decision: 'approve', contentHash: pending[0].contentHash } })).status, 200);
      await change({ type: 'focus', sessionId: p.sid });
    }
    const cards = [];
    for (const p of projects) cards.push(await card(p, 'both.flag'));
    const listed = await board();
    for (const p of projects) assert.deepEqual(of(listed, p.dir).approvals.map((a: any) => a.sessionId), [p.sid]);
    const before = k.calls().length;
    const runs: string[] = [];
    for (const [i, p] of projects.entries()) runs.push(await approve(p.sid, cards[i]));
    await withFlowDiagnostics(k, () => until(() => k.calls().slice(before).filter(c => c.event === 'waiting-file').length === 2 || undefined, 'both workers', WAIT_MS));
    const names = k.calls().slice(before).filter(c => c.event === 'worker').map(c => c.name).sort();
    assert.deepEqual(names, [WORKER, 'gemini']);
    await change({ type: 'focus', sessionId: projects[0].sid });
    await change({ type: 'close', path: projects[1].dir });
    const during = await board();
    for (const p of projects) {
      assert.equal(of(during, p.dir).activeRuns, 1);
      assert.deepEqual(of(during, p.dir).approvals, []);
    }
    writeFileSync(path.join(k.root, 'both.flag'), '');
    for (const [i, p] of projects.entries()) {
      await endsWith(k, p.sid, runs[i], 'MERGED');
      assert.equal(lf(readFileSync(path.join(p.dir, 'out.txt'), 'utf8')), p.name + '\n');
      assert.equal(lf(readFileSync(path.join(p.dir, 'owner.txt'), 'utf8')), p.name + '\n');
      const detail = (await k.api<any>('GET /api/sessions/{id}', { params: { id: p.sid } })).body.session;
      assert.equal(detail.threads.length, 2);
      assert.ok(detail.threads.every((x: any) => x.sessionId === p.sid && x.status === 'DONE'));
    }
    // The board lists the project touched last first, and a run sets its session back after its receipt says MERGED.
    const status = (sid: string, planStatus: string) => until(async () =>
      (await k.api<any>('GET /api/sessions/{id}', { params: { id: sid } })).body.session.session.planStatus === planStatus || undefined, sid + ' ' + planStatus, WAIT_MS);
    for (const p of projects) await status(p.sid, 'COMPLETED');
    await card(projects[1]);
    await status(projects[1].sid, 'AWAITING_PLAN_APPROVAL');
    const last = await board();
    assert.deepEqual(last.projects.map((x: any) => x.path).slice(0, 2), [projects[1].dir, projects[0].dir]);
    for (const p of projects) assert.equal(of(last, p.dir).returned, 2);
    assert.deepEqual(of(last, projects[1].dir).approvals.map((a: any) => a.sessionId), [projects[1].sid]);
    assert.deepEqual(of(last, projects[0].dir).approvals, []);
    assert.ok(!last.tabs.includes(projects[1].dir));
    const invalid = ev.invalid.map(e => e.message);
    await k.stop();
    k = await startFlowKernel(t, { reuse: { root: k.root, home: k.home, workspace: k.workspace } });
    ev = await k.ws<any>();
    assert.deepEqual(await board(), last);
    assert.deepEqual([...invalid, ...ev.invalid.map(e => e.message)], []);
  });
});
