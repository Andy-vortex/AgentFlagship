import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { kernelLogTail, planAndApprove, policyFor, requestPlan, startFlowKernel, task, until, type FlowKernel, type WorkerRule } from '../src/flow.js';
import { isTypeScriptKernel, type EventSocket } from '../src/kernel.js';

// The forced read-back of a worker's delivery and the delivery check of its receipt (D24, D27):
// a file the worker wrote that cannot be accepted (broken JSON, a script with a literal `\n`,
// a blank page, an empty file, a NUL byte, a target never written) sends the task back once with
// what is missing; the second attempt delivers and only that version reaches the run's candidate.
// Every receipt carries `deliveryCheck`. The worker is the scripted stub.

interface Fault {
  id: string;
  file: string;
  bad: string;
  good: string;
  /** What the read-back error says about the bad version: the path, and the line where there is one. */
  error: RegExp;
  /** Where the worker writes on its first attempt, if not the target itself. */
  firstFile?: string;
  writeScope?: string[];
}

const FAULTS: Fault[] = [
  { id: 'json', file: 'data/config.json', bad: '{\n  "name": "demo"\n  "items": [1, 2]\n}\n', good: '{\n  "name": "demo",\n  "items": [1, 2]\n}\n',
    error: /data\/config\.json:3:\d+ /u },
  { id: 'cjs', file: 'lib/greet.cjs', bad: 'const a = 1;\\nmodule.exports = { a };\\n', good: 'const a = 1;\nmodule.exports = { a };\n',
    error: /lib\/greet\.cjs:1:\d+ /u },
  { id: 'blank', file: 'docs/blank.md', bad: '  \n\t\n   \n', good: '# 说明\n\n已补齐。\n', error: /docs\/blank\.md /u },
  { id: 'empty', file: 'docs/empty.txt', bad: '', good: '内容\n', error: /docs\/empty\.txt /u },
  { id: 'nul', file: 'docs/zero-byte.txt', bad: 'a\u0000b\n', good: 'ab\n', error: /docs\/zero-byte\.txt /u },
  { id: 'target', file: 'notes/target.md', bad: '# 别的文件\n', good: '# 目标\n', firstFile: 'notes/other.md', writeScope: ['notes'],
    error: /notes\/target\.md 未落盘/u },
];
/** How a rework prompt names what its own task lacks. */
const REWORK = '本阶段缺项：交付核验未通过：强制回读：';
/** Valid code the TypeScript parser takes, written once: it must pass on the first attempt. */
const CLEAN = { id: 'view', file: 'src/view.tsx', content: 'export const View = <T,>({ items }: { items: T[] }) => (\n  <ul>{items.map((i, n) => <li key={n}>{`${String(i)} / ${n}`}</li>)}</ul>\n);\nexport const re = /[/"\'`]+/g;\n' };

describe('worker delivery: forced read-back and delivery check', () => {
  let kernel: FlowKernel;
  let events: EventSocket<any>;
  let sessionId: string;
  const cleanups: Array<() => unknown> = [];
  before(async () => {
    kernel = await startFlowKernel({ after: (fn: () => unknown) => { cleanups.push(fn); } });
    events = await kernel.ws<any>();
    sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  const updates = (title: string) => events.events.filter(e => e.type === 'THREAD_UPDATED' && e.thread.sessionId === sessionId && e.thread.title === title);
  const settled = (title: string, status: string, timeoutMs = 180_000) => until(() => updates(title).find(e => e.thread.status === status),
    `${title} ${status}`, timeoutMs).catch(error => {
    const seen = updates(title).map(e => `${e.thread.status}:${e.thread.receipt?.summary ?? ''}`);
    throw new Error(`${(error as Error).message}; seen ${JSON.stringify(seen)}${kernelLogTail(kernel)}`, { cause: error });
  });
  const workerCalls = (match: string) => kernel.calls().filter(c => c.event === 'worker' && c.match === match).length;
  /** Approves a plan of `tasks`; resolves with the run id. */
  const approve = async (tasks: ReturnType<typeof task>[], workers: WorkerRule[]) => {
    kernel.setScript({ plan: { tasks }, workers });
    const card = await requestPlan(kernel, events, sessionId);
    const approved = await kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId },
      body: { planId: card.message.planPayload.planId, messageId: card.message.id } });
    assert.equal(approved.status, 200);
    return 'run_' + card.message.planPayload.planId;
  };
  /** The commit the run collected, read from the delivery view or the candidate branch. */
  const candidate = async (runId: string): Promise<string> => until(async () => {
    const view = await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId }, headers: { 'X-Delivery-View': '1' } });
    const receipt = (view.body.deliveries as Array<Record<string, any>>).find(d => d.runId === runId && d.execution !== 'working');
    if (!receipt) return undefined;
    if (typeof receipt.candidate === 'string') return receipt.candidate;
    const branch = kernel.git('for-each-ref', '--format=%(refname)', 'refs/heads/agentoffice/').split('\n').find(r => r.includes(runId));
    return branch ? kernel.git('rev-parse', branch) : undefined;
  }, 'candidate of ' + runId, 120_000);

  let head = '';
  it('each broken delivery is sent back once with its path and line, and the fixed version is collected', { timeout: 420_000 }, async () => {
    head = kernel.git('rev-parse', 'HEAD');
    // One after the other, so each runs on the scripted member and no other is picked for a busy one.
    const ids = [...FAULTS.map(f => f.id), CLEAN.id];
    const chained = (id: string) => ids.indexOf(id) > 0 ? { dependsOn: [ids[ids.indexOf(id) - 1]] } : {};
    const tasks = [
      ...FAULTS.map(f => task(f.id, f.file, { ...chained(f.id), ...(f.writeScope ? { writeScope: f.writeScope } : {}) })),
      task(CLEAN.id, CLEAN.file, chained(CLEAN.id)),
    ];
    // A rework prompt names what its own task lacks (`本阶段缺项：…强制回读：<path>`); the session ledger in
    // every prompt lists the other threads' reasons without that prefix. These rules come first.
    const workers: WorkerRule[] = [
      ...FAULTS.map(f => ({ match: REWORK + f.file, write: { [f.file]: f.good }, lines: ['已修正 ' + f.file] })),
      ...FAULTS.map(f => ({ match: '任务标题: 写入 ' + f.file, write: { [f.firstFile ?? f.file]: f.bad }, lines: ['已写入 ' + (f.firstFile ?? f.file)] })),
      { match: '任务标题: 写入 ' + CLEAN.file, write: { [CLEAN.file]: CLEAN.content }, lines: ['已写入 ' + CLEAN.file] },
    ];
    const runId = await approve(tasks, workers);

    for (const fault of FAULTS) {
      const title = '写入 ' + fault.file;
      const rework = await settled(title, 'REWORKING');
      const receipt = rework.thread.receipt;
      assert.equal(receipt.status, 'NEEDS_REWORK', title);
      const check = receipt.deliveryCheck;
      assert.equal(check.passed, false, title);
      assert.match(check.summary, /^强制回读：/u, title);
      assert.match(check.summary, fault.error, title);
      const item = check.checks.find((c: { label: string }) => c.label === '工作树回读');
      assert.equal(item?.ok, false, title + ': ' + JSON.stringify(check.checks));
      assert.equal(item.required, true);
      assert.match(item.detail, fault.error, title);
      assert.ok(check.missingLabels.includes('工作树回读'), title);
      assert.match(receipt.summary, fault.error, title);

      const done = await settled(title, 'DONE');
      assert.equal(done.thread.receipt.status, 'PASSED', title);
      assert.equal(done.thread.receipt.deliveryCheck.passed, true, title);
      assert.equal(workerCalls('任务标题: ' + title), 1, title + ': one first attempt');
      assert.equal(workerCalls(REWORK + fault.file), 1, title + ': reworked once');
    }
    const clean = await settled('写入 ' + CLEAN.file, 'DONE');
    assert.equal(clean.thread.receipt.deliveryCheck.passed, true);
    assert.ok(!updates('写入 ' + CLEAN.file).some(e => e.thread.status === 'REWORKING'), 'valid TSX passes the first time');

    const sha = await candidate(runId);
    for (const fault of FAULTS) {
      assert.equal(kernel.git('show', `${sha}:${fault.file}`), fault.good.replace(/\n$/u, ''), fault.file + ' in the candidate');
    }
    assert.equal(kernel.git('rev-parse', 'HEAD'), head, 'nothing reached the workspace before the review');
  });

  it('a passed receipt carries the whole delivery check', async () => {
    const done = updates('写入 ' + CLEAN.file).find(e => e.thread.status === 'DONE');
    const check = done.thread.receipt.deliveryCheck;
    for (const key of ['passed', 'expectedKinds', 'checks', 'missingLabels', 'links', 'landedAssets', 'summary']) {
      assert.ok(key in check, key);
    }
    assert.ok(check.expectedKinds.includes('file'));
    assert.deepEqual(check.missingLabels, []);
    assert.ok(check.checks.some((c: { kind: string; ok: boolean }) => c.kind === 'file' && c.ok));
    assert.ok(check.landedAssets.some((a: { path: string }) => a.path === CLEAN.file), JSON.stringify(check.landedAssets));
  });

  it('a delivery that stays broken fails when the attempts run out, and nothing is merged', { timeout: 600_000 }, async () => {
    const file = 'data/always.json';
    const runId = await approve([task('always', file)], [{ match: '任务标题: 写入 ' + file, write: { [file]: '{"a": 1,,}' }, lines: ['已写入 ' + file] }]);
    const failed = await settled('写入 ' + file, 'FAILED', 540_000);
    const receipt = failed.thread.receipt;
    assert.equal(receipt.status, 'FAILED');
    assert.equal(receipt.deliveryCheck.passed, false);
    assert.match(receipt.deliveryCheck.summary, /^强制回读：data\/always\.json/u);
    assert.equal(workerCalls('任务标题: 写入 ' + file), failed.thread.maxAttempts, 'one call per attempt');
    const reworks = updates('写入 ' + file).filter(e => e.thread.status === 'REWORKING').map(e => e.thread.attempt);
    assert.equal(new Set(reworks).size, failed.thread.maxAttempts - 1);
    await until(async () => {
      const view = await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId }, headers: { 'X-Delivery-View': '1' } });
      return (view.body.deliveries as Array<Record<string, unknown>>).find(d => d.runId === runId && d.execution !== 'working');
    }, 'run settled', 120_000);
    assert.equal(kernel.git('rev-parse', 'HEAD'), head, 'HEAD unchanged');
  });

  it('no event seen on the socket broke the schema', () => {
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});

// New black-box case, required of the Rust kernel only: the TypeScript kernel still persists the
// terminal phase before closing the candidate work tree and writing EXECUTION_FEEDBACK.
const rustOnly = !isTypeScriptKernel() ? false : 'new black-box case, required of the Rust kernel only';

describe('run finish ordering: EXECUTION_FEEDBACK before terminal state', { skip: rustOnly }, () => {
  it('EXECUTION_FEEDBACK is already stored when recoveries first reports CHECK_PERMISSION or MERGED', { timeout: 300_000 }, async t => {
    const kernel = await startFlowKernel(t, {
      script: {
        plan: { markdown: '## 方案\n\n写入 src/hello.ts。', tasks: [task('core', 'src/hello.ts', { acceptanceCriteria: ['src/hello.ts 导出 hello'] })] },
        review: { verdict: 'PASS' },
        workers: [{ write: { 'src/hello.ts': 'export const hello = 1;\n' }, lines: ['已写入 src/hello.ts'] }],
      },
    });
    const events = await kernel.ws<any>();
    const sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);

    const pollReason = async (runId: string, expected: string, timeoutMs = 120_000) => {
      const deadline = Date.now() + timeoutMs;
      while (Date.now() < deadline) {
        const view = await kernel.api<{ deliveries: Array<{ runId: string; reason: string }> }>('GET /api/sessions/{id}/recoveries', {
          params: { id: sessionId },
          headers: { 'X-Delivery-View': '1' },
        });
        const hit = view.body.deliveries.find(d => d.runId === runId && d.reason === expected);
        if (hit) return hit;
        await new Promise(resolve => setTimeout(resolve, 5));
      }
      throw new Error(`timed out waiting for ${runId} to reach ${expected}${kernelLogTail(kernel)}`);
    };

    const feedbacks = async () => {
      const detail = await kernel.api<{ session: { messages: Array<{ id: string; type: string; timestamp: number }> } }>('GET /api/sessions/{id}', {
        params: { id: sessionId },
      });
      assert.equal(detail.status, 200);
      return detail.body.session.messages.filter(m => m.type === 'EXECUTION_FEEDBACK');
    };

    // Round 1: blocked at CHECK_PERMISSION before the workspace test command is approved.
    const gatedRun = await planAndApprove(kernel, events, sessionId);
    await pollReason(gatedRun, 'CHECK_PERMISSION');
    const afterGate = await feedbacks();
    assert.equal(afterGate.length, 1, 'EXECUTION_FEEDBACK must exist when CHECK_PERMISSION first appears');

    // Approve the workspace test command so round 2 can run checks, pass review, and merge.
    const commands = await kernel.api<{ requests?: Array<{ id: string; status: string; contentHash: string }> }>('GET /api/workspace-commands', {
      query: { workspacePath: kernel.workspace },
    });
    const pending = (commands.body.requests ?? []).filter(r => r.status === 'pending');
    assert.equal(pending.length, 1, 'one pending workspace command: ' + JSON.stringify(commands.body));
    const decided = await kernel.api<unknown>('POST /api/workspace-commands/{id}/decision', {
      params: { id: pending[0].id },
      body: { decision: 'approve', contentHash: pending[0].contentHash },
    });
    assert.equal(decided.status, 200);

    // Round 2: normal merge to PUBLISHED / MERGED.
    const mergedRun = await planAndApprove(kernel, events, sessionId);
    await pollReason(mergedRun, 'MERGED');
    const afterMerge = await feedbacks();
    assert.equal(afterMerge.length, 2, 'EXECUTION_FEEDBACK must exist when MERGED first appears');
  });
});
