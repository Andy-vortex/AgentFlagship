import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { kernelLogTail, policyFor, requestPlan, startFlowKernel, task, TEST_SCRIPT, until, WORKER, type FlowKernel, type PlanCardEvent } from '../src/flow.js';
import { startKernel, type EventSocket } from '../src/kernel.js';

// The project workbench across sessions and restarts, through HTTP and WebSocket only (moved from
// the TypeScript kernel's workbench unit tests): open tabs, the active session and drafts survive a
// restart, closing a tab keeps its sessions, a draft refuses another session's attachment and a
// stale revision, pending approvals are listed per project without the plan text, stop-all stops
// only its own session, a reviewed candidate of a background project is listed as a merge without
// being merged, and the first selection stays fixed until the user switches.

// New black-box cases are required of the Rust kernel only. They run against the kernel AO_KERNEL_CMD
// names (pnpm test:kernel-rs) and are skipped when the suite falls back to this repository's
// TypeScript kernel.
const skip = process.env.AO_KERNEL_CMD ? false : 'new black-box case, required of the kernel named by AO_KERNEL_CMD only';

const SECRET_PLAN = 'unique-body-must-not-leak';
const OFFLINE = 'aider';

function git(cwd: string, ...args: string[]): string {
  return execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
}

/** A second project like the flow fixture: a git repository with one commit and a trivial `test` script. */
function gitProject(dir: string): void {
  mkdirSync(dir, { recursive: true });
  writeFileSync(path.join(dir, 'package.json'), JSON.stringify({ name: 'flow-fixture', private: true, scripts: { test: TEST_SCRIPT } }, null, 2) + '\n');
  git(dir, 'init', '-q', '-b', 'main');
  git(dir, 'config', 'user.name', 'Fixture');
  git(dir, 'config', 'user.email', 'fixture@example.invalid');
  git(dir, 'config', 'commit.gpgsign', 'false');
  git(dir, 'add', '.');
  git(dir, 'commit', '-q', '-m', 'fixture');
}

interface Project { path: string; lastSessionId: string; sessions: number; activeRuns: number; approvals: Array<{ sessionId: string; planId: string }>;
  merges: Array<{ sessionId: string; runId: string; candidate: string }> }
interface Board { activeSessionId: string; tabs: string[]; projects: Project[] }

describe('project workbench', { skip }, () => {
  let kernel: FlowKernel;
  let events: EventSocket<any>;
  let home: string;
  let alpha: string;
  let beta: string;
  let s0: string;
  let a: string;
  let a2: string;
  let b: string;
  const cleanups: Array<() => unknown> = [];
  const t = { after: (fn: () => unknown) => { cleanups.push(fn); } };
  before(async () => {
    kernel = await startFlowKernel(t, {
      prepare({ bin, root }) {
        // gemini runs the same scripted stub as codex: a second worker that can be busy at the same time.
        const stub = (name: string) => process.platform === 'win32' ? path.join(bin, 'node_modules', 'af-stubs', name + '.mjs') : path.join(bin, name);
        writeFileSync(stub('gemini'), readFileSync(stub(WORKER)));
        // A member that is not installed.
        rmSync(process.platform === 'win32' ? path.join(bin, OFFLINE + '.cmd') : path.join(bin, OFFLINE));
        // Two projects with the same folder name, as two clones of one repository.
        gitProject(path.join(root, 'alpha', 'repo'));
        gitProject(path.join(root, 'beta', 'repo'));
      },
    });
    home = kernel.home;
    alpha = path.join(kernel.root, 'alpha', 'repo');
    beta = path.join(kernel.root, 'beta', 'repo');
    events = await kernel.ws<any>();
    s0 = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    const policy = policyFor(kernel.workspace);
    for (const dir of [alpha, beta]) {
      policy.approvedVerificationChecksByWorkspace[dir] = ['test'];
      policy.cliReviewByWorkspace[dir] = true;
    }
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policy })).status, 200);
    const create = async (workspacePath: string) => {
      const created = await kernel.api<any>('POST /api/sessions', { body: { workspacePath } });
      assert.equal(created.status, 201);
      return created.body.session.session.id as string;
    };
    a = await create(alpha);
    a2 = await create(alpha);
    b = await create(beta);
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  const board = async (): Promise<Board> => {
    const res = await kernel.api<any>('GET /api/workbench');
    assert.equal(res.status, 200);
    return res.body;
  };
  const change = (body: Record<string, unknown>) => kernel.api<any>('PATCH /api/workbench', { body, unchecked: true });
  const focus = async (sessionId: string) => {
    const res = await change({ type: 'focus', sessionId });
    assert.equal(res.status, 200, JSON.stringify(res.body));
    return res.body as Board;
  };
  const draft = (id: string) => kernel.api<any>('GET /api/sessions/{id}/draft', { params: { id } });
  const saveDraft = (id: string, body: Record<string, unknown>) => kernel.api<any>('PUT /api/sessions/{id}/draft', { params: { id }, body });
  const restart = async () => {
    await kernel.stop();
    kernel = await startFlowKernel(t, { reuse: { root: kernel.root, home, workspace: kernel.workspace } });
    events = await kernel.ws<any>();
  };
  const project = (view: Board, dir: string) => view.projects.find(p => p.path === dir);
  const deliveries = async (id: string): Promise<Array<Record<string, unknown>>> =>
    (await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id }, headers: { 'X-Delivery-View': '1' } })).body.deliveries;
  const approve = async (sessionId: string, card: PlanCardEvent, extra: Record<string, unknown> = {}) => {
    const res = await kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId }, body: { planId: card.message.planPayload.planId, messageId: card.message.id, ...extra } });
    assert.equal(res.status, 200, JSON.stringify(res.body));
    return 'run_' + card.message.planPayload.planId;
  };

  it('open tabs, the active session, each project\'s last session and drafts survive a restart', { timeout: 120_000 }, async () => {
    await focus(a);
    await focus(a2);
    await focus(b);
    await focus(a);
    assert.equal((await saveDraft(a, { revision: 0, text: 'A', attachmentIds: [] })).status, 200);
    assert.equal((await saveDraft(b, { revision: 0, text: 'B', attachmentIds: [] })).status, 200);
    const saved = await board();
    assert.equal(saved.activeSessionId, a);
    assert.ok(saved.tabs.includes(alpha) && saved.tabs.includes(beta));
    assert.equal(project(saved, alpha)?.sessions, 2);
    assert.equal(project(saved, alpha)?.lastSessionId, a);
    assert.equal(project(saved, beta)?.lastSessionId, b);
    await restart();
    assert.deepEqual(await board(), saved);
    assert.equal((await draft(a)).body.text, 'A');
    assert.equal((await draft(b)).body.text, 'B');
  });

  it('closing a tab keeps its sessions; a draft refuses another session\'s attachment, a stale revision and a deleted session', { timeout: 60_000 }, async () => {
    await focus(a);
    await focus(b);
    const closeActive = await change({ type: 'close', path: beta });
    assert.equal(closeActive.status, 409);
    assert.match(closeActive.body.error, /切换/);
    const gone = await change({ type: 'focus', sessionId: 'no-such-session' });
    assert.equal(gone.status, 409);
    assert.match(gone.body.error, /不存在/);
    assert.equal((await change({ type: 'focus', sessionId: a, path: beta })).status, 400, 'an action with an extra field');

    const form = new FormData();
    form.append('file', new File([new Uint8Array([0x89, 0x50, 0x4e, 0x47])], 'img.png', { type: 'image/png' }));
    const uploaded = await kernel.api<any>('POST /api/sessions/{id}/uploads', { params: { id: a }, rawBody: form });
    assert.equal(uploaded.status, 201);
    const img = uploaded.body.attachment.id as string;
    const current = (await draft(a)).body.revision as number;
    const foreign = await saveDraft(b, { revision: (await draft(b)).body.revision, text: 'only A', attachmentIds: [img] });
    assert.equal(foreign.status, 409);
    assert.match(foreign.body.error, /附件/);
    const saved = await saveDraft(a, { revision: current, text: 'only A', attachmentIds: [img] });
    assert.equal(saved.status, 200);
    assert.equal(saved.body.revision, current + 1);
    const stale = await saveDraft(a, { revision: current, text: 'only A', attachmentIds: [img] });
    assert.equal(stale.status, 409);
    assert.match(stale.body.error, /更新/);

    const closed = await change({ type: 'close', path: alpha });
    assert.equal(closed.status, 200);
    assert.ok(!closed.body.tabs.includes(alpha));
    assert.ok(project(closed.body, alpha), 'the closed project is still listed');
    assert.equal((await kernel.api<any>('GET /api/sessions/{id}', { params: { id: a } })).status, 200, 'its session still exists');
    const kept = (await draft(a)).body;
    assert.equal(kept.text, 'only A');
    assert.deepEqual(kept.attachments.map((x: { id: string; sessionId: string }) => [x.id, x.sessionId]), [[img, a]]);
    assert.equal((await draft(b)).body.text, 'B', 'the other session\'s draft is untouched');

    assert.equal((await kernel.api<any>('DELETE /api/sessions/{id}', { params: { id: b } })).status, 200);
    const after = await board();
    assert.notEqual(after.activeSessionId, b);
    assert.equal(after.activeSessionId, project(after, after.tabs[0])?.lastSessionId, 'the first open tab\'s session is shown');
    const vanished = await saveDraft(b, { revision: 0, text: 'x', attachmentIds: [] });
    assert.equal(vanished.status, 409);
    assert.match(vanished.body.error, /不存在/);
  });

  it('pending approvals are listed per project without the plan text', { timeout: 120_000 }, async () => {
    kernel.setScript({ plan: { markdown: SECRET_PLAN, tasks: [task('out', 'out.txt')] } });
    const cards = [await requestPlan(kernel, events, s0), await requestPlan(kernel, events, a)];
    const view = await board();
    assert.deepEqual(project(view, kernel.workspace)?.approvals.map(x => [x.sessionId, x.planId]), [[s0, cards[0].message.planPayload.planId]]);
    assert.deepEqual(project(view, alpha)?.approvals.map(x => [x.sessionId, x.planId]), [[a, cards[1].message.planPayload.planId]]);
    assert.doesNotMatch(JSON.stringify(view), new RegExp(SECRET_PLAN));
    for (const [sessionId, card] of [[s0, cards[0]], [a, cards[1]]] as const) {
      const cancelled = await kernel.api<any>('POST /api/sessions/{id}/plan/cancel', { params: { id: sessionId },
        body: { planId: card.message.planPayload.planId, messageId: card.message.id } });
      assert.equal(cancelled.status, 200);
    }
    assert.deepEqual((await board()).projects.flatMap(p => p.approvals), []);
  });

  it('a reviewed candidate of a background project is listed as a merge without being merged, also after a restart', { timeout: 420_000 }, async () => {
    const done = (id: string, runId: string, reason: string) => until(async () => (await deliveries(id)).find(d => d.runId === runId && d.reason === reason),
      `${runId} ${reason}`, 120_000).catch(async error => {
      const detail = (await kernel.api<any>('GET /api/sessions/{id}', { params: { id } })).body.session;
      throw new Error(error.message + ': ' + JSON.stringify((await deliveries(id)).find(d => d.runId === runId)) + ' threads: ' +
        JSON.stringify(detail.threads.map((x: any) => [x.agentId, x.status, x.latestLine])) + kernelLogTail(kernel), { cause: error });
    });
    // A first run asks for the project's commands; approving them lets the next one be reviewed.
    kernel.setScript({ plan: { tasks: [task('warmup', 'warmup.txt')] }, workers: [{ match: '[执行单] warmup ', write: { 'warmup.txt': 'warm\n' } }] });
    await done(s0, await approve(s0, await requestPlan(kernel, events, s0)), 'CHECK_PERMISSION');
    const request = (await kernel.api<any>('GET /api/workspace-commands', { query: { workspacePath: kernel.workspace } })).body.requests
      .find((r: { status: string }) => r.status === 'pending');
    assert.equal((await kernel.api<any>('POST /api/workspace-commands/{id}/decision', {
      params: { id: request.id }, body: { decision: 'approve', contentHash: request.contentHash } })).status, 200);

    // A run resumed after a restart is reviewed but not merged on its own. Its second task is moved
    // to a member that is not installed, so the run waits; after the restart the task is moved to
    // the scripted worker and the run resumed.
    const baseline = git(kernel.workspace, 'rev-parse', 'HEAD');
    const tasks = [task('api', 'api.txt'), task('docs', 'docs.txt', { dependsOn: ['api'] })];
    kernel.setScript({ plan: { tasks }, workers: [{ match: '[执行单] api ', write: { 'api.txt': 'api\n' } },
      { match: '[执行单] docs ', write: { 'docs.txt': 'docs\n' } }] });
    const runId = await approve(s0, await requestPlan(kernel, events, s0), { editedTasks: [tasks[0], { ...tasks[1], agentId: OFFLINE }] });
    const threads = async () => (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: s0 } })).body.session.threads as
      Array<{ title: string; latestLine?: string }>;
    await until(async () => (await threads()).find(x => x.title === '写入 docs.txt' && /等待指定成员/.test(x.latestLine ?? '')),
      'the second task waits for its member', 90_000);
    await restart();
    const offered = async (action: string) => {
      let listed: unknown;
      return until(async () => {
        const list = (await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: s0 } })).body as any[];
        listed = list.find(x => x.runId === runId);
        return list.find(x => x.runId === runId && x.actions.includes(action));
      }, action + ' offered').catch(error => { throw new Error(error.message + ': ' + JSON.stringify(listed) + kernelLogTail(kernel), { cause: error }); });
    };
    const confirm = async (action: string, extra: Record<string, unknown> = {}) => {
      const p = await offered(action);
      const res = await kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: s0, runId },
        body: { action, revision: p.revision, expectedSha: p.expectedSha, idempotencyKey: action + '-' + p.revision, ...extra } });
      assert.equal(res.status, 200, JSON.stringify(res.body));
    };
    await confirm('reassign', { taskId: 'docs', agentId: WORKER });
    await confirm('resume');
    const receipt = await until(async () => (await deliveries(s0)).find(d => d.runId === runId && d.integration === 'pending'),
      'reviewed candidate awaiting merge', 180_000).catch(async error => {
      throw new Error(error.message + ': ' + JSON.stringify((await deliveries(s0)).find(d => d.runId === runId)) + kernelLogTail(kernel), { cause: error });
    });

    const view = await focus(a);
    assert.equal(view.activeSessionId, a);
    assert.deepEqual(view.projects.flatMap(p => p.merges), [{ sessionId: s0, runId, candidate: receipt.candidate }]);
    assert.equal(git(kernel.workspace, 'rev-parse', 'HEAD'), baseline, 'nothing was merged implicitly');
    await restart();
    assert.deepEqual(await board(), view);
    assert.equal(git(kernel.workspace, 'rev-parse', 'HEAD'), baseline);
  });

  it('stop-all stops only its own session\'s worker', { timeout: 180_000 }, async () => {
    kernel.setScript({ plan: { tasks: [task('hold', 'hold.txt')] }, workers: [{ match: '[执行单] hold ', hang: true, lines: ['等待中'] }] });
    const first = await approve(s0, await requestPlan(kernel, events, s0));
    // The second session's task is moved to gemini on approval, which binds it to that member.
    const second = await approve(a, await requestPlan(kernel, events, a), { editedTasks: [task('hold', 'hold.txt', { agentId: 'gemini' })] });
    await until(() => kernel.calls().filter(c => c.event === 'hang').length >= 2, 'both workers waiting', 90_000);
    const running = (id: string) => events.waitFor('THREAD_UPDATED', e => e.thread.sessionId === id && e.thread.status === 'RUNNING', 30_000);
    const [mine, theirs] = await Promise.all([running(s0), running(a)]);
    const stopped = await kernel.api<any>('POST /api/sessions/{id}/stop-all', { params: { id: s0 } });
    assert.equal(stopped.status, 200);
    await events.waitFor('THREAD_UPDATED', e => e.thread.id === mine.thread.id && e.thread.status !== 'RUNNING', 30_000);
    const threads = async (id: string) => (await kernel.api<any>('GET /api/sessions/{id}', { params: { id } })).body.session.threads as Array<{ id: string; status: string }>;
    assert.equal((await threads(a)).find(x => x.id === theirs.thread.id)?.status, 'RUNNING', 'the other session\'s worker keeps running');
    const pid = kernel.calls().find(c => c.event === 'hang' && c.name === 'gemini')?.pid;
    assert.ok(pid);
    assert.doesNotThrow(() => process.kill(pid, 0), 'its process is alive');
    assert.notEqual((await deliveries(s0)).find(d => d.runId === first)?.reason, 'ACTIVE');
    assert.equal((await deliveries(a)).find(d => d.runId === second)?.reason, 'ACTIVE');
    assert.equal((await kernel.api<any>('POST /api/sessions/{id}/stop-all', { params: { id: a } })).status, 200);
    await events.waitFor('THREAD_UPDATED', e => e.thread.id === theirs.thread.id && e.thread.status !== 'RUNNING', 30_000);
  });

  it('no event seen on the socket broke the schema', () => {
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});

describe('workbench: the first selection', { skip }, () => {
  it('stays fixed when another project gets a session before the first switch', { timeout: 120_000 }, async t => {
    const first = await startKernel(t);
    // The app's first load pins the session it shows.
    const bootstrap = await first.api<any>('GET /api/bootstrap', { query: { timeline: '1' } });
    assert.equal(bootstrap.status, 200);
    const shown = bootstrap.body.activeSession.session.id as string;
    assert.equal((await first.api<any>('GET /api/workbench')).body.activeSessionId, shown);
    const other = path.join(first.root, 'other');
    mkdirSync(other);
    const created = await first.api<any>('POST /api/sessions', { body: { workspacePath: other } });
    assert.equal(created.status, 201);
    const otherId = created.body.session.session.id as string;
    assert.equal((await first.api<any>('GET /api/bootstrap', { query: { timeline: '1' } })).body.activeSession.session.id, shown,
      'a newer session in another project does not take over the first selection');
    assert.equal((await first.api<any>('GET /api/workbench')).body.activeSessionId, shown);
    await first.stop();
    const second = await startKernel(t, { reuse: { root: first.root, home: first.home, workspace: first.workspace } });
    const reopened = (await second.api<any>('GET /api/workbench')).body as Board;
    assert.equal(reopened.activeSessionId, shown, 'a restart shows the same session');
    const switched = await second.api<any>('PATCH /api/workbench', { body: { type: 'focus', sessionId: otherId } });
    assert.equal(switched.status, 200);
    assert.deepEqual(switched.body.tabs, [first.workspace, other]);
  });
});
