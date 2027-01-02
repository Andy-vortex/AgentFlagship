import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { approveAsShown, kernelLogTail, policyFor, requestPlan, seenOn, startFlowKernel, task, until, type FlowKernel } from '../src/flow.js';
import type { EventSocket } from '../src/kernel.js';

// S5 black-box conformance: when a planned run stops at CHECK_PERMISSION for an unapproved
// package.json verification script, the candidate is kept, recovery lists the commands,
// resuming before consent is rejected, approving enables "re-review only" (all_reuse) with zero
// new worker calls, and refusing allows "end" without ever running the script.

const CHECK = 'node check.cjs';

interface CommandRequest {
  id: string;
  status: string;
  source: string;
  contentHash: string;
  commands: Array<{ name: string; command: string }>;
}

interface Recovery {
  runId: string;
  phase: string;
  revision: number;
  expectedSha: string;
  actions: string[];
  reason: string;
  tasks: Array<{ id: string; status: string }>;
  shown?: string;
  commandConsent?: {
    status: string;
    source: string;
    origin: string;
    commands: Array<{ name: string; command: string }>;
  };
}

describe('S5: CHECK_PERMISSION keeps candidate for re-review after consent', () => {
  let kernel: FlowKernel;
  let events: EventSocket<any>;
  let sessionId: string;
  let marker: string;
  let runs = 0;
  const cleanups: Array<() => unknown> = [];
  const t = { after: (fn: () => unknown) => { cleanups.push(fn); } };

  function setScript(workspace: string, command: string): void {
    const file = path.join(workspace, 'package.json');
    const pkg = JSON.parse(readFileSync(file, 'utf8'));
    pkg.scripts.test = command;
    writeFileSync(file, JSON.stringify(pkg, null, 2) + '\n');
    const git = (...args: string[]) => execFileSync('git', args, { cwd: workspace, stdio: 'ignore' });
    git('add', '-A');
    git('commit', '-qm', 'scripts: ' + command);
  }

  before(async () => {
    kernel = await startFlowKernel(t, {
      prepare({ root, workspace }) {
        const mark = path.join(root, 's5-check-ran.txt');
        writeFileSync(path.join(workspace, 'check.cjs'), `require('node:fs').appendFileSync(${JSON.stringify(mark)}, 'ran\\n');\n`);
        setScript(workspace, CHECK);
      },
    });
    marker = path.join(kernel.root, 's5-check-ran.txt');
    events = await kernel.ws<any>();
    sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  const ran = () => (existsSync(marker) ? readFileSync(marker, 'utf8') : '');
  const requests = async (): Promise<CommandRequest[]> =>
    (await kernel.api<any>('GET /api/workspace-commands', { query: { workspacePath: kernel.workspace } })).body.requests;
  const decide = (request: CommandRequest, decision: 'approve' | 'refuse') =>
    kernel.api<any>('POST /api/workspace-commands/{id}/decision', {
      params: { id: request.id },
      body: { decision, contentHash: request.contentHash },
    });
  const recoveries = async (): Promise<Recovery[]> =>
    (await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId } })).body;
  const deliveries = async (): Promise<Array<Record<string, unknown>>> =>
    (await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId }, headers: { 'X-Delivery-View': '1' } })).body.deliveries;

  const startRun = async () => {
    const id = 's5job' + ++runs;
    kernel.setScript({
      plan: { tasks: [task(id, id + '.txt')] },
      workers: [{ match: `[执行单] ${id} `, write: { [id + '.txt']: id + '\n' } }],
    });
    const card = await requestPlan(kernel, events, sessionId);
    const from = events.events.length;
    const approved = await approveAsShown(kernel, sessionId, { planId: card.message.planPayload.planId, messageId: card.message.id });
    assert.equal(approved.status, 200, JSON.stringify(approved.body));
    const runId = 'run_' + card.message.planPayload.planId;
    const feedback = async () =>
      (await events.waitFor(
        'MESSAGE_ADDED',
        e => e.message.type === 'EXECUTION_FEEDBACK' && e.message.sessionId === sessionId && events.events.indexOf(e) >= from && String(e.message.content).includes(id + '.txt'),
        120_000,
      )).message.content as string;
    return { runId, file: id + '.txt', feedback };
  };

  it('keeps candidate on pending command, blocks resume before consent, then re-reviews without re-running workers and merges on publish', { timeout: 240_000 }, async () => {
    const { runId, file, feedback } = await startRun();
    const text = await feedback();
    assert.match(text, /node check\.cjs/);
    assert.match(text, /仅重新验收/, 'feedback tells user they can re-review in recovery without re-dispatching: ' + text);
    assert.equal(ran(), '', 'command must not run before consent');

    const pendingCard = await until(async () => (await recoveries()).find(r => r.runId === runId), 'recovery card for pending command');
    assert.equal(pendingCard.phase, 'BLOCKED');
    assert.equal(pendingCard.commandConsent?.status, 'pending');
    assert.deepEqual(pendingCard.commandConsent?.commands, [{ name: 'test', command: CHECK }]);
    assert.ok(pendingCard.actions.includes('end'), 'offers end');
    assert.ok(!pendingCard.actions.includes('resume'), 'does not offer resume before consent');

    // Resume before consent must be rejected.
    const rejected = await kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', {
      params: { id: sessionId, runId },
      body: {
        action: 'resume',
        revision: pendingCard.revision,
        expectedSha: pendingCard.expectedSha,
        idempotencyKey: 's5-before-consent',
        shown: 'dummy',
      },
    });
    assert.equal(rejected.status, 409);
    assert.equal(ran(), '', 'rejected resume must not run command');

    // Approve the command in Settings.
    const [pendingReq] = await requests();
    assert.equal((await decide(pendingReq, 'approve')).status, 200);

    const readyCard = await until(async () => {
      const card = (await recoveries()).find(r => r.runId === runId);
      return card?.actions.includes('resume') ? card : undefined;
    }, 'resume offered after consent');
    assert.equal(readyCard.commandConsent?.status, 'approved');
    assert.ok(readyCard.tasks.every(x => x.status === 'reuse'), 'all tasks reused');

    const workersBefore = kernel.calls().filter(c => c.event === 'worker').length;
    const from = events.events.length;
    const resumed = await kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', {
      params: { id: sessionId, runId },
      body: {
        action: 'resume',
        revision: readyCard.revision,
        expectedSha: readyCard.expectedSha,
        idempotencyKey: 's5-after-consent',
        ...seenOn(readyCard, 'resume'),
      },
    });
    assert.equal(resumed.status, 200, JSON.stringify(resumed.body) + kernelLogTail(kernel));

    await events.waitFor(
      'MESSAGE_ADDED',
      e => e.message.type === 'EXECUTION_FEEDBACK' && e.message.sessionId === sessionId && events.events.indexOf(e) >= from,
      120_000,
    );
    assert.equal(kernel.calls().filter(c => c.event === 'worker').length, workersBefore, 'zero new worker calls on re-review');
    assert.equal(ran(), 'ran\n', 'approved script ran once');

    const publishCard = await until(async () => {
      const card = (await recoveries()).find(r => r.runId === runId);
      return card?.actions.includes('publish') ? card : undefined;
    }, 'publish offered after re-review');
    const published = await kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', {
      params: { id: sessionId, runId },
      body: {
        action: 'publish',
        revision: publishCard.revision,
        expectedSha: publishCard.expectedSha,
        idempotencyKey: 's5-publish',
        ...seenOn(publishCard, 'publish'),
      },
    });
    assert.equal(published.status, 200, JSON.stringify(published.body));
    await until(async () => (await deliveries()).find(d => d.runId === runId && d.reason === 'MERGED'), 'merged receipt');
    assert.ok(existsSync(path.join(kernel.workspace, file)), 'merged file written to workspace');
    assert.equal(kernel.calls().filter(c => c.event === 'worker').length, workersBefore);
  });

  it('keeps card when command is refused and lets user end without running the script', { timeout: 180_000 }, async () => {
    const changed = CHECK + ' && node check.cjs';
    setScript(kernel.workspace, changed);
    const { runId, feedback } = await startRun();
    await feedback();
    assert.equal(ran(), 'ran\n', 'new command did not run');

    const pendingReq = (await requests()).find(r => r.status === 'pending');
    assert.ok(pendingReq);
    assert.equal((await decide(pendingReq, 'refuse')).status, 200);

    const refusedCard = await until(async () => {
      const card = (await recoveries()).find(r => r.runId === runId);
      return card?.commandConsent?.status === 'refused' ? card : undefined;
    }, 'refused card in recovery');
    assert.ok(refusedCard.actions.includes('end'));
    assert.ok(!refusedCard.actions.includes('resume'));

    const ended = await kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', {
      params: { id: sessionId, runId },
      body: {
        action: 'end',
        revision: refusedCard.revision,
        expectedSha: refusedCard.expectedSha,
        idempotencyKey: 's5-end-refused',
      },
    });
    assert.equal(ended.status, 200, JSON.stringify(ended.body));
    assert.equal((await recoveries()).find(r => r.runId === runId), undefined, 'ended run leaves recovery');
    assert.equal(ran(), 'ran\n', 'refused command never ran');
  });

  it('no event seen on the socket broke the schema', () => {
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});
