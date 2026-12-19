import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { kernelLogTail, policyFor, requestPlan, startFlowKernel, task, until, WORKER, type FlowKernel } from '../src/flow.js';
import type { EventSocket } from '../src/kernel.js';

// The workspace-command gate in real runs, through HTTP and WebSocket only (moved from the
// TypeScript kernel's workspace-command-consent unit tests): a run stops before an unapproved
// package.json script and names it, a stale view cannot decide, an approved script runs, a changed
// script asks again, a refused one ends the run without running it, withdrawing a decision asks
// again, a run resumed after a restart is held by the same gate, and a script with an invisible
// character stops the run with the reason instead of asking.
//
// The project's `test` script appends a line to a file outside the repository, so every time it
// ran is visible without changing the repository.

// New black-box cases are required of the Rust kernel only. They run against the kernel AO_KERNEL_CMD
// names (pnpm test:kernel-rs) and are skipped when the suite falls back to this repository's
// TypeScript kernel.
const skip = process.env.AO_KERNEL_CMD ? false : 'new black-box case, required of the kernel named by AO_KERNEL_CMD only';

const CHECK = 'node check.cjs';
const OFFLINE = 'aider';

interface CommandRequest { id: string; status: string; source: string; contentHash: string; commands: Array<{ name: string; command: string }> }

describe('workspace commands gate real runs', { skip }, () => {
  let kernel: FlowKernel;
  let events: EventSocket<any>;
  let sessionId: string;
  let marker: string;
  let home: string;
  let runs = 0;
  const cleanups: Array<() => unknown> = [];
  const t = { after: (fn: () => unknown) => { cleanups.push(fn); } };
  before(async () => {
    kernel = await startFlowKernel(t, {
      prepare({ root, workspace, bin }) {
        const mark = path.join(root, 'check-ran.txt');
        writeFileSync(path.join(workspace, 'check.cjs'), `require('node:fs').appendFileSync(${JSON.stringify(mark)}, 'ran\\n');\n`);
        setScript(workspace, CHECK);
        // A member that is not installed (see the resume case).
        rmSync(process.platform === 'win32' ? path.join(bin, OFFLINE + '.cmd') : path.join(bin, OFFLINE));
      },
    });
    home = kernel.home;
    marker = path.join(kernel.root, 'check-ran.txt');
    events = await kernel.ws<any>();
    sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  function setScript(workspace: string, command: string, extra: Record<string, string> = {}): void {
    const file = path.join(workspace, 'package.json');
    const pkg = JSON.parse(readFileSync(file, 'utf8'));
    pkg.scripts.test = command;
    writeFileSync(file, JSON.stringify(pkg, null, 2) + '\n');
    for (const [name, content] of Object.entries(extra)) writeFileSync(path.join(workspace, name), content);
    const git = (...args: string[]) => execFileSync('git', args, { cwd: workspace, stdio: 'ignore' });
    git('add', '-A');
    git('commit', '-qm', 'scripts: ' + command);
  }
  const ran = () => existsSync(marker) ? readFileSync(marker, 'utf8') : '';
  const requests = async (): Promise<CommandRequest[]> =>
    (await kernel.api<any>('GET /api/workspace-commands', { query: { workspacePath: kernel.workspace } })).body.requests;
  const decide = (request: CommandRequest, decision: string, contentHash = request.contentHash) =>
    kernel.api<any>('POST /api/workspace-commands/{id}/decision', { params: { id: request.id }, body: { decision, contentHash } });
  const deliveries = async (): Promise<Array<Record<string, unknown>>> =>
    (await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId }, headers: { 'X-Delivery-View': '1' } })).body.deliveries;
  const receipt = async (runId: string, match: (d: Record<string, unknown>) => boolean, label: string) => {
    let last: unknown;
    try {
      return await until(async () => {
        last = (await deliveries()).find(d => d.runId === runId);
        return (await deliveries()).find(d => d.runId === runId && match(d));
      }, runId + ' ' + label, 120_000);
    } catch (error) {
      throw new Error((error as Error).message + '; last receipt: ' + JSON.stringify(last) + kernelLogTail(kernel), { cause: error });
    }
  };
  /** Plans and approves one task whose worker writes its file; resolves with the run id and the feedback of that run. */
  const run = async (worker: Record<string, unknown> = {}) => {
    const id = 'job' + ++runs;
    kernel.setScript({ plan: { tasks: [task(id, id + '.txt')] }, workers: [{ match: `[执行单] ${id} `, write: { [id + '.txt']: id + '\n' }, ...worker }] });
    const card = await requestPlan(kernel, events, sessionId);
    const from = events.events.length;
    const approved = await kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId },
      body: { planId: card.message.planPayload.planId, messageId: card.message.id } });
    assert.equal(approved.status, 200);
    const runId = 'run_' + card.message.planPayload.planId;
    const feedback = async () => (await events.waitFor('MESSAGE_ADDED', e => e.message.type === 'EXECUTION_FEEDBACK' &&
      e.message.sessionId === sessionId && events.events.indexOf(e) >= from && String(e.message.content).includes(id + '.txt'), 120_000)).message.content as string;
    return { runId, task: id, feedback };
  };
  const blocked = (runId: string) => receipt(runId, d => d.reason === 'CHECK_PERMISSION', 'stopped at the command gate');

  it('a run stops before an unapproved package.json script and names it and where it comes from', { timeout: 180_000 }, async () => {
    const { runId, feedback } = await run();
    await blocked(runId);
    const text = await feedback();
    assert.match(text, /node check\.cjs/, 'the user sees the exact command');
    assert.match(text, /package\.json/, 'and where it comes from');
    assert.equal(ran(), '', 'the command did not run');
    assert.deepEqual((await requests()).map(r => [r.status, r.source, r.commands]), [['pending', 'package.json', [{ name: 'test', command: CHECK }]]]);
    assert.ok(!kernel.calls().some(c => c.event === 'review'), 'no review without the checks');
  });

  it('a stale view cannot decide, an unknown decision is refused; approving runs the script in the next run', { timeout: 240_000 }, async () => {
    const [pending] = await requests();
    const stale = await decide(pending, 'approve', 'x');
    assert.equal(stale.status, 409);
    assert.equal((await decide(pending, 'maybe')).status, 400);
    assert.equal((await requests())[0].status, 'pending');
    const approved = await decide(pending, 'approve');
    assert.equal(approved.status, 200);
    assert.equal(approved.body.request.status, 'approved');
    const { runId } = await run();
    const merged = await receipt(runId, d => d.reason === 'MERGED', 'merged');
    assert.deepEqual(merged.verified, ['test']);
    assert.equal(ran(), 'ran\n', 'the approved script ran once');
  });

  it('a changed script asks again; a refused one ends the run visibly without running it', { timeout: 300_000 }, async () => {
    const changed = CHECK + ' && node check.cjs';
    setScript(kernel.workspace, changed);
    const first = await run();
    await blocked(first.runId);
    assert.equal(ran(), 'ran\n', 'the changed script did not run');
    const pending = (await requests()).find(r => r.status === 'pending');
    assert.deepEqual(pending?.commands, [{ name: 'test', command: changed }]);
    assert.ok((await requests()).some(r => r.status === 'approved' && r.commands[0].command === CHECK), 'the old approval is a separate record');

    assert.equal((await decide(pending!, 'refuse')).status, 200);
    const second = await run();
    await blocked(second.runId);
    assert.match(await second.feedback(), /不执行/);
    assert.equal(ran(), 'ran\n');
    assert.deepEqual((await requests()).filter(r => r.commands[0].command === changed).map(r => r.status), ['refused'],
      'a refusal is remembered, not asked again');
  });

  it('withdrawing a decision asks again', { timeout: 180_000 }, async () => {
    const refused = (await requests()).find(r => r.status === 'refused')!;
    assert.equal((await kernel.api<any>('DELETE /api/workspace-commands/{id}', { params: { id: refused.id } })).status, 200);
    const again = await run();
    await blocked(again.runId);
    const pending = (await requests()).filter(r => r.status === 'pending');
    assert.deepEqual(pending.map(r => r.commands[0].command), [CHECK + ' && node check.cjs']);
    assert.equal(ran(), 'ran\n');
  });

  it('a run resumed after a restart is held by the same gate', { timeout: 300_000 }, async () => {
    // The second task is moved to a member that is not installed, so the run waits after the first
    // task. After a restart the task is moved to the scripted worker and the run resumed.
    const tasks = [task('api', 'api.txt'), task('docs', 'docs.txt', { dependsOn: ['api'] })];
    kernel.setScript({ plan: { tasks }, workers: [{ match: '[执行单] api ', write: { 'api.txt': 'api\n' } },
      { match: '[执行单] docs ', write: { 'docs.txt': 'docs\n' } }] });
    const card = await requestPlan(kernel, events, sessionId);
    const runId = 'run_' + card.message.planPayload.planId;
    const approved = await kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId },
      body: { planId: card.message.planPayload.planId, messageId: card.message.id, editedTasks: [tasks[0], { ...tasks[1], agentId: OFFLINE }] } });
    assert.equal(approved.status, 200, JSON.stringify(approved.body));
    const threads = async () => (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } })).body.session.threads as
      Array<{ title: string; latestLine?: string }>;
    await until(async () => (await threads()).find(x => x.title === '写入 docs.txt' && /等待指定成员/.test(x.latestLine ?? '')),
      'the second task waits for its member', 90_000);
    await kernel.stop();
    kernel = await startFlowKernel(t, { reuse: { root: kernel.root, home, workspace: kernel.workspace } });
    events = await kernel.ws<any>();
    const offered = async (action: string) => {
      let listed: unknown;
      return until(async () => {
        const list = (await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId } })).body as any[];
        listed = list.find(x => x.runId === runId);
        return list.find(x => x.runId === runId && x.actions.includes(action));
      }, action + ' offered').catch(error => { throw new Error(error.message + ': ' + JSON.stringify(listed) + kernelLogTail(kernel), { cause: error }); });
    };
    const confirm = async (action: string, extra: Record<string, unknown> = {}) => {
      const p = await offered(action);
      const res = await kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: sessionId, runId },
        body: { action, revision: p.revision, expectedSha: p.expectedSha, idempotencyKey: action + '-' + p.revision, ...extra } });
      assert.equal(res.status, 200, JSON.stringify(res.body));
    };
    await confirm('reassign', { taskId: 'docs', agentId: WORKER });
    await confirm('resume');
    await blocked(runId);
    assert.ok(kernel.calls().some(c => c.event === 'worker' && c.match === '[执行单] docs '), 'the resumed task ran');
    assert.equal(ran(), 'ran\n', 'the unapproved script did not run on resume');
    assert.deepEqual((await requests()).filter(r => r.status === 'pending').length, 1);
  });

  it('a script with an invisible character stops the run with the reason and asks nothing', { timeout: 180_000 }, async () => {
    const before = await requests();
    setScript(kernel.workspace, CHECK + '\u202E');
    const { runId, feedback } = await run();
    await blocked(runId);
    const text = await feedback();
    assert.ok(text.includes('package.json 里的命令“test”含有看不见的字符（\\u202E），显示出来的和实际会执行的可能不一样，所以不会请你确认，也不会执行。请先删掉这些字符。'),
      'the reason reaches the user, with the character named: ' + text);
    assert.match(text, /^候选已保留；/);
    assert.equal(ran(), 'ran\n', 'the command did not run');
    assert.deepEqual(await requests(), before, 'nothing waits for a confirmation');
  });

  it('no event seen on the socket broke the schema', () => {
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});
