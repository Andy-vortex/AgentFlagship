import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import {
  approveNextPlan,
  grantTestCommand,
  kernelLogTail,
  policyFor,
  startFlowKernel,
  task,
  until,
  waitForDelivery,
  type DeliveryReceipt,
  type FlowKernel,
  type PlanTask,
} from '../src/flow.js';
import type { EventSocket } from '../src/kernel.js';

// Supervisor rework loop through HTTP and WebSocket only (migrated from managed-run,
// delivery-stress and quality-gate):
// - NEEDS_REWORK followed by PASS re-dispatches only the cited task and its downstream
//   (including two-level downstream), reviews two distinct candidate SHAs, merges the second,
//   and records round=2, quality tasks/rows, impact and usage rows.
// - Multi-file rework preserves untouched files from the first attempt.
// - A BLOCKED review does not re-dispatch workers and merges nothing.
// - Contract rename rework re-runs multiple approved checks (test + typecheck), keeps
//   independent docs untouched across both SHAs, and rejects the old consumer against the new API.

interface QualityRow {
  status: string;
  checks?: string[];
  [key: string]: unknown;
}

interface QualityTask {
  id: string;
  files: string[];
  downstream?: string[];
  [key: string]: unknown;
}

interface ReworkReceipt extends DeliveryReceipt {
  quality?: {
    state: string;
    round: number;
    sha: string;
    rows: QualityRow[];
    tasks: QualityTask[];
  };
  impact?: Array<{
    sha: string;
    direct: string[];
    downstream: string[];
    criterion?: string;
  }>;
  preflight?: {
    results?: Array<{ name: string; exitCode: number | null; status: string }>;
  };
  usage?: {
    rows: Array<{ role: string; task?: string; attempt?: number }>;
  };
}

describe('supervisor rework loop: selective redispatch, two-level downstream, multi-file and blocked review', () => {
  let kernel: FlowKernel;
  let events: EventSocket<any>;
  let sessionId: string;
  const cleanups: Array<() => unknown> = [];
  const t = { after: (fn: () => unknown) => { cleanups.push(fn); } };

  before(async () => {
    kernel = await startFlowKernel(t, {
      script: {
        plan: { tasks: [task('warmup', 'src/warmup.ts')] },
        workers: [{ match: '[执行单] warmup ', write: { 'src/warmup.ts': 'export const warmup = 1;\n' } }],
      },
    });
    events = await kernel.ws<any>();
    sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', {
      body: { ...policyFor(kernel.workspace), workerConcurrency: 1 },
    })).status, 200);
    await grantTestCommand(kernel, events, sessionId);
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  it('NEEDS_REWORK then PASS re-dispatches only the cited task and its two-level downstream and records round=2 and impact', { timeout: 240_000 }, async () => {
    const tasks: PlanTask[] = [
      task('api', 'src/api.ts'),
      task('client', 'src/client.ts', { dependsOn: ['api'] }),
      task('docs', 'docs/notes.md', { role: 'docs' }),
      {
        id: 'qa',
        role: 'verify',
        agentId: 'codex',
        title: '核对 client 与 api',
        executionSpec: '检查 client 与 api 的输出是否一致，不改文件。',
        targetFiles: [],
        writeScope: [],
        dependsOn: ['client'],
        acceptanceCriteria: ['确认 client 与 api 一致'],
      },
    ];
    kernel.setScript({
      plan: { markdown: '## 返工验收计划', tasks },
      review: { verdicts: ['NEEDS_REWORK', 'PASS'] },
      workers: [
        {
          match: '[执行单] api ',
          attempts: [
            { write: { 'src/api.ts': 'export const apiVersion = 1;\n' }, lines: ['第一轮写入 api'] },
            { write: { 'src/api.ts': 'export const apiVersion = 2;\n' }, lines: ['返工写入 api'] },
          ],
        },
        {
          match: '[执行单] client ',
          attempts: [
            { write: { 'src/client.ts': 'export const clientVersion = 1;\n' }, lines: ['第一轮写入 client'] },
            { write: { 'src/client.ts': 'export const clientVersion = 2;\n' }, lines: ['返工写入 client'] },
          ],
        },
        { match: '[执行单] docs ', write: { 'docs/notes.md': '# 独立文档\n' }, lines: ['写入独立文档'] },
        { match: '[执行单] qa ', lines: ['已核对 client 与 api'] },
      ],
    });

    const reviewsBefore = kernel.calls().filter(c => c.event === 'review').length;
    const runId = await approveNextPlan(kernel, events, sessionId);
    const receipt = (await waitForDelivery(kernel, sessionId, runId, ['MERGED'], 200_000)) as ReworkReceipt;

    const feedback = await until(
      () => events.events.find(e => e.type === 'MESSAGE_ADDED' && e.message.type === 'EXECUTION_FEEDBACK' &&
        /主控验收通过，已合入/.test(String(e.message.content ?? ''))),
      'execution feedback for rework run',
    );
    assert.match(String(feedback.message?.content ?? ''), /主控验收通过，已合入/);

    const reviews = kernel.calls().filter(c => c.event === 'review').slice(reviewsBefore);
    const shas = reviews.map(r => r.candidateSha).filter((s): s is string => typeof s === 'string');
    assert.equal(shas.length, 2, 'reviewed twice: ' + JSON.stringify(reviews) + kernelLogTail(kernel));
    assert.equal(new Set(shas).size, 2, 'two distinct candidate SHAs were reviewed');

    const countTask = (id: string) => kernel.calls().filter(c => c.event === 'worker' && c.match === `[执行单] ${id} `).length;
    assert.equal(countTask('api'), 2, 'cited task api ran twice');
    assert.equal(countTask('client'), 2, 'direct downstream client ran twice');
    assert.equal(countTask('qa'), 2, 'two-level downstream qa ran twice');
    assert.equal(countTask('docs'), 1, 'independent docs ran only once');

    const quality = receipt.quality;
    assert.ok(quality, 'quality present on receipt: ' + JSON.stringify(receipt));
    assert.equal(quality.state, 'passed');
    assert.equal(quality.round, 2);
    assert.equal(quality.sha, shas[1]);
    assert.equal(quality.rows.length, 4);
    assert.ok(quality.rows.every(r => r.status === 'passed'), JSON.stringify(quality.rows));
    assert.deepEqual(quality.tasks.find(item => item.id === 'api')?.downstream, ['client', 'qa']);
    assert.deepEqual(quality.tasks.find(item => item.id === 'api')?.files, ['src/api.ts']);
    assert.deepEqual(quality.tasks.find(item => item.id === 'qa')?.files, []);

    assert.ok(receipt.impact && receipt.impact.length >= 1, 'impact recorded: ' + JSON.stringify(receipt));
    assert.equal(receipt.impact[0].sha, shas[0]);
    assert.deepEqual(receipt.impact[0].direct, ['api']);
    assert.deepEqual(receipt.impact[0].downstream, ['client', 'qa']);
    assert.equal(receipt.impact[0].criterion, 'api:1');

    assert.deepEqual(receipt.preflight?.results, [{ name: 'test', exitCode: 0, status: 'passed' }]);

    const rows = receipt.usage?.rows ?? [];
    assert.deepEqual(rows.filter(r => r.role === 'review').map(r => r.attempt), [1, 2]);
    assert.deepEqual(rows.filter(r => r.task === 'api').map(r => r.attempt), [1, 2]);

    assert.equal(kernel.git('rev-parse', 'HEAD'), shas[1]);
    assert.equal(readFileSync(path.join(kernel.workspace, 'src/api.ts'), 'utf8').replace(/\r\n/g, '\n'), 'export const apiVersion = 2;\n');
    assert.equal(readFileSync(path.join(kernel.workspace, 'src/client.ts'), 'utf8').replace(/\r\n/g, '\n'), 'export const clientVersion = 2;\n');
    assert.equal(readFileSync(path.join(kernel.workspace, 'docs/notes.md'), 'utf8').replace(/\r\n/g, '\n'), '# 独立文档\n');
  });

  it('multi-file rework updates only the changed file and keeps untouched files from the first attempt', { timeout: 240_000 }, async () => {
    const multiTask: PlanTask = task('multi', 'src/multi.ts', {
      targetFiles: ['src/multi.ts', 'src/kept.ts'],
      writeScope: ['src/multi.ts', 'src/kept.ts'],
      acceptanceCriteria: ['src/multi.ts 与 src/kept.ts 均存在且正确'],
    });
    // Two reviews already ran in the previous test, so indices 2 and 3 govern this run.
    kernel.setScript({
      plan: { markdown: '## 多文件返工', tasks: [multiTask] },
      review: { verdicts: ['NEEDS_REWORK', 'PASS', 'NEEDS_REWORK', 'PASS'] },
      workers: [
        {
          match: '[执行单] multi ',
          attempts: [
            { write: { 'src/multi.ts': 'export const round = 1;\n', 'src/kept.ts': "export const kept = 'original';\n" }, lines: ['首次写入两个文件，已核对产物。'] },
            { write: { 'src/multi.ts': 'export const round = 2;\n' }, lines: ['返工仅更新 multi.ts，已核对产物。'] },
          ],
        },
      ],
    });

    const reviewsBefore = kernel.calls().filter(c => c.event === 'review').length;
    const runId = await approveNextPlan(kernel, events, sessionId);
    await waitForDelivery(kernel, sessionId, runId, ['MERGED'], 200_000);

    const reviews = kernel.calls().filter(c => c.event === 'review').slice(reviewsBefore);
    assert.equal(reviews.length, 2);
    assert.equal(kernel.calls().filter(c => c.event === 'worker' && c.match === '[执行单] multi ').length, 2);
    assert.equal(kernel.git('show', 'HEAD:src/kept.ts').replace(/\r\n/g, '\n'), "export const kept = 'original';");
    assert.equal(kernel.git('show', 'HEAD:src/multi.ts').replace(/\r\n/g, '\n'), 'export const round = 2;');
  });

  it('a BLOCKED review does not re-dispatch workers and merges nothing', { timeout: 180_000 }, async () => {
    const head = kernel.git('rev-parse', 'HEAD');
    kernel.setScript({
      plan: { markdown: '## 拦截复核', tasks: [task('blocked', 'src/blocked.ts')] },
      review: { verdict: 'BLOCKED' },
      workers: [{ match: '[执行单] blocked ', write: { 'src/blocked.ts': 'export const blocked = true;\n' } }],
    });

    const runId = await approveNextPlan(kernel, events, sessionId);
    const receipt = await waitForDelivery(kernel, sessionId, runId, d => d.execution !== 'working' && d.reason !== 'ACTIVE' && d.reason !== 'RETURNED', 150_000);
    assert.equal(receipt.review, 'blocked', JSON.stringify(receipt) + kernelLogTail(kernel));
    assert.equal(receipt.integration, 'none');
    assert.equal(kernel.calls().filter(c => c.event === 'worker' && c.match === '[执行单] blocked ').length, 1);
    assert.equal(kernel.git('rev-parse', 'HEAD'), head);
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });

  // Last: the verdicts of the cases above count every review of this kernel.
  it('names the file outside of the write scope, so that the second attempt can leave it out', { timeout: 120_000 }, async () => {
    const right = { 'src/scoped.ts': 'export const scoped = 1;\n' };
    kernel.setScript({
      plan: { tasks: [task('scoped', 'src/scoped.ts')] },
      review: { verdict: 'PASS' },
      workers: [
        // Only a member that is told the name does better.
        { match: '「.vscode/stray.log」文件超出本次授权写入范围', write: right },
        { match: '[执行单] scoped ', write: { ...right, '.vscode/stray.log': 'made by a tool\n' } },
      ],
    });
    const calls = () => kernel.calls().filter(c => c.event === 'worker');
    const before = calls().length;
    const run = await approveNextPlan(kernel, events, sessionId);
    const receipt = await waitForDelivery(kernel, sessionId, run, d => d.reason === 'MERGED' || d.execution === 'incomplete');
    assert.equal(receipt.reason, 'MERGED', JSON.stringify(receipt));
    assert.equal(calls().length - before, 2, 'one attempt with the stray file, one without');
  });
});

describe('contract rename rework: multiple approved checks and consumer compatibility', () => {
  let kernel: FlowKernel;
  let events: EventSocket<any>;
  let sessionId: string;
  const cleanups: Array<() => unknown> = [];
  const t = { after: (fn: () => unknown) => { cleanups.push(fn); } };
  const helpText = '独立帮助，不属于接口契约。\n';

  before(async () => {
    kernel = await startFlowKernel(t, {
      script: {
        plan: { tasks: [task('seed', 'seed.txt')] },
        workers: [{ match: '[执行单] seed ', write: { 'seed.txt': 'ok\n' } }],
      },
      prepare({ workspace }) {
        writeFileSync(path.join(workspace, 'package.json'), JSON.stringify({
          name: 'contract-rework',
          private: true,
          scripts: {
            test: 'node check.cjs value',
            typecheck: 'node check.cjs shape',
          },
        }, null, 2) + '\n');
        writeFileSync(path.join(workspace, 'check.cjs'), [
          "const assert = require('node:assert/strict');",
          "const response = require('./api.cjs');",
          "const consume = require('./consumer.cjs');",
          "if (process.argv[2] === 'value') { assert.equal(consume(response), 2); assert.equal(consume({ left: 7 }), 7); }",
          "else { assert.equal(typeof (response.available ?? response.left), 'number'); assert.equal(Object.keys(response).length, 1); }",
        ].join('\n') + '\n');
        execFileSync('git', ['add', '.'], { cwd: workspace, windowsHide: true });
        execFileSync('git', ['commit', '-q', '-m', 'contract checks'], { cwd: workspace, windowsHide: true });
      },
    });
    events = await kernel.ws<any>();
    sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', {
      body: {
        ...policyFor(kernel.workspace),
        approvedVerificationChecksByWorkspace: { [kernel.workspace]: ['test', 'typecheck'] },
        workerConcurrency: 1,
      },
    })).status, 200);
    // Approve the workspace commands (test + typecheck) on the first gated run.
    const gatedRun = await approveNextPlan(kernel, events, sessionId);
    await waitForDelivery(kernel, sessionId, gatedRun, ['CHECK_PERMISSION']);
    const commands = await kernel.api<{ requests?: Array<{ id: string; status: string; contentHash: string }> }>(
      'GET /api/workspace-commands',
      { query: { workspacePath: kernel.workspace } },
    );
    const pending = (commands.body.requests ?? []).filter(r => r.status === 'pending');
    assert.ok(pending.length >= 1, 'expected pending workspace command approval');
    for (const req of pending) {
      const decided = await kernel.api('POST /api/workspace-commands/{id}/decision', {
        params: { id: req.id },
        body: { decision: 'approve', contentHash: req.contentHash },
      });
      assert.equal(decided.status, 200);
    }
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  it('re-runs dependent consumer and both checks, keeps independent help untouched, and rejects old consumer against new API', { timeout: 240_000 }, async () => {
    const tasks: PlanTask[] = [
      task('api', 'api.cjs'),
      task('consumer', 'consumer.cjs', { dependsOn: ['api'] }),
      task('help', 'help.md', { role: 'docs' }),
    ];
    kernel.setScript({
      plan: { markdown: '## 契约字段改名返工', tasks },
      review: { verdicts: ['NEEDS_REWORK', 'PASS'] },
      workers: [
        {
          match: '[执行单] api ',
          attempts: [
            { write: { 'api.cjs': 'module.exports = { left: 2 };\n' } },
            { write: { 'api.cjs': 'module.exports = { available: 2 };\n' } },
          ],
        },
        {
          match: '[执行单] consumer ',
          attempts: [
            { write: { 'consumer.cjs': 'module.exports = r => r.left;\n' } },
            { write: { 'consumer.cjs': 'module.exports = r => r.available ?? r.left;\n' } },
          ],
        },
        { match: '[执行单] help ', write: { 'help.md': helpText } },
      ],
    });

    const runId = await approveNextPlan(kernel, events, sessionId);
    const receipt = (await waitForDelivery(kernel, sessionId, runId, ['MERGED'], 200_000)) as ReworkReceipt;

    const reviews = kernel.calls().filter(c => c.event === 'review');
    const shas = reviews.map(r => r.candidateSha).filter((s): s is string => typeof s === 'string');
    assert.equal(shas.length, 2);
    assert.equal(new Set(shas).size, 2);

    const workerMatches = kernel.calls()
      .filter(c => c.event === 'worker' && c.match !== '[执行单] seed ')
      .map(c => String(c.match).replace(/^\[执行单\] /, '').trim())
      .sort();
    assert.deepEqual(workerMatches, ['api', 'api', 'consumer', 'consumer', 'help']);

    assert.deepEqual(receipt.impact?.[0]?.downstream, ['consumer']);
    assert.equal(receipt.impact?.[0]?.sha, shas[0]);
    assert.equal(kernel.git('rev-parse', 'HEAD'), shas[1]);
    assert.deepEqual(
      (receipt.preflight?.results ?? []).map(r => `${r.name}:${r.status}`).sort(),
      ['test:passed', 'typecheck:passed'],
    );

    for (const sha of shas) {
      assert.equal(kernel.git('show', `${sha}:help.md`).replace(/\r\n/g, '\n') + '\n', helpText);
    }
    assert.equal(readFileSync(path.join(kernel.workspace, 'help.md'), 'utf8').replace(/\r\n/g, '\n'), helpText);

    // Negative control: the unchanged first-round consumer fails against the renamed API.
    const oldConsumerPath = path.join(kernel.root, 'old-consumer.cjs');
    writeFileSync(oldConsumerPath, kernel.git('show', `${shas[0]}:consumer.cjs`) + '\n');
    const probe = (scriptPath: string) => execFileSync(process.execPath, [
      '-e',
      "const consume = require(process.argv[1]); const response = require('./api.cjs');" +
      "require('node:assert/strict').deepEqual(response, { available: 2 });" +
      "require('node:assert/strict').equal(consume(response), 2);" +
      "require('node:assert/strict').equal(consume({ available: 0, left: 7 }), 0);",
      scriptPath,
    ], { cwd: kernel.workspace, encoding: 'utf8', stdio: 'pipe', windowsHide: true });
    assert.throws(() => probe(oldConsumerPath), /AssertionError/);
    probe('./consumer.cjs');
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});

// What the acceptor of block HK1 saw: the answer to a line was lost, the review gave the task back, and the line sent once
// more under its number was typed for the new worker too.
describe('a line for a worker whose task is given back', () => {
  const cleanups: Array<() => unknown> = [];
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  it('sent again under its number it is not typed for the next run; as a new line it is, once', { timeout: 240_000 }, async () => {
    const kernel = await startFlowKernel({ after: (fn: () => unknown) => { cleanups.push(fn); } }, {
      script: { plan: { tasks: [task('first', 'src/first.ts')] }, workers: [{ match: '[执行单] first ', write: { 'src/first.ts': 'export const first = 1;\n' } }] },
    });
    const events = await kernel.ws<any>();
    const sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: { ...policyFor(kernel.workspace), workerConcurrency: 1 } })).status, 200);
    await grantTestCommand(kernel, events, sessionId);
    kernel.setScript({
      plan: { tasks: [task('said', 'src/said.ts')] },
      review: { verdicts: ['NEEDS_REWORK', 'PASS'] },
      workers: [{
        match: '[执行单] said ', hang: true, leaveAt: '收工',
        attempts: [1, 2].map(n => ({ write: { 'src/said.ts': `export const said = ${n};\n` } })),
      }],
    });
    const runId = await approveNextPlan(kernel, events, sessionId);
    /** The worker is at work and reads: its thread, with the run that a page is told. */
    const working = async (count: number, but?: string) => {
      await until(() => kernel.calls().filter(c => c.event === 'hang').length >= count, `worker ${count} waits` + kernelLogTail(kernel), 90_000);
      return (await events.waitFor('THREAD_UPDATED', e => e.thread.title === '写入 src/said.ts' && e.thread.memberRun && e.thread.memberRun !== but, 60_000)).thread;
    };
    const say = (id: string, input: string, inputId?: string, memberRun?: string) =>
      kernel.api<any>('POST /api/threads/{id}/intervene', { params: { id }, body: { action: 'input', input, inputId, memberRun } });
    const heard = () => events.events.filter(e => e.type === 'PTY_DATA').map(e => e.data).join('').split('stub-echo:云雨').length - 1;

    const first = await working(1);
    assert.equal((await say(first.id, '云雨', 'line-1', first.memberRun)).status, 200);
    await until(() => heard() === 1, 'the first worker has it');
    assert.equal((await say(first.id, '收工')).status, 200);

    const second = await working(2, first.memberRun);
    assert.equal(second.id, first.id, 'the same task');
    const again = await say(first.id, '云雨', 'line-1', first.memberRun);
    assert.deepEqual([again.status, again.body.code, again.body.memberRun], [409, 'THREAD_RUN_CHANGED', second.memberRun], JSON.stringify(again.body));
    // A line of its own after it: whatever was typed before that one has been echoed by then.
    assert.equal((await say(first.id, '晴天', 'line-2', second.memberRun)).status, 200);
    await until(() => events.events.some(e => e.type === 'PTY_DATA' && e.data.includes('stub-echo:晴天')), 'the second worker reads');
    assert.equal(heard(), 1, 'both workers together');
    const anew = await say(first.id, '云雨', 'line-3', second.memberRun);
    assert.deepEqual([anew.status, anew.body.memberRun], [200, second.memberRun]);
    await until(() => heard() === 2, 'as a new line it arrives');
    assert.equal((await say(first.id, '收工')).status, 200);
    await waitForDelivery(kernel, sessionId, runId, ['MERGED'], 120_000);
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});
