// What a run's record says of the organization: `taskWays`, how each task came to its member
// (docs/kernel-contract/process.md, "SQLite database"). No route returns a run record, so the runs are
// started over HTTP and MCP, and the records are read from the database once the kernel has stopped.
// What is written at every other start, on a recovery card and while positions are enforced is held by
// the unit tests of crates/kernel/src/orchestrator/org_stamp_tests.rs.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { DatabaseSync } from 'node:sqlite';
import { describe, it, type TestContext } from 'node:test';
import { GOAL, WORKER, WORKING_REASONS, policyFor, requestPlan, startFlowKernel, task, until, waitForDelivery, type DeliveryReceipt, type FlowKernel } from '../src/flow.js';
import { kernelCommand, kernelFeatures, makeBin } from '../src/kernel.js';
import { dbPath } from '../src/world-db.js';

const skip = kernelFeatures().includes('world') ? false : 'AO_KERNEL_FEATURES does not list world';

function runRecord(home: string, runId: string): any {
  const db = new DatabaseSync(dbPath(home), { readOnly: true });
  try {
    const row = db.prepare('SELECT value_json FROM app_settings WHERE key = ?').get('orchestration_run:' + runId) as { value_json: string } | undefined;
    return row && JSON.parse(row.value_json);
  } finally {
    db.close();
  }
}

async function newSession(kernel: FlowKernel, requirePlanApproval: boolean): Promise<string> {
  const created = await kernel.api<any>('POST /api/sessions', { body: { workspacePath: kernel.workspace, requirePlanApproval } });
  assert.equal(created.status, 201, JSON.stringify(created.body));
  return created.body.session.session.id;
}

/** The only run of the session, once it stopped working. */
async function onlyRun(kernel: FlowKernel, sessionId: string): Promise<string> {
  const run = await until(async () => {
    const view = await kernel.api<{ deliveries: DeliveryReceipt[] }>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId }, headers: { 'X-Delivery-View': '1' } });
    return view.body.deliveries[0];
  }, 'the session has a run', 60_000);
  await waitForDelivery(kernel, sessionId, run.runId, d => !WORKING_REASONS.includes(d.reason));
  return run.runId;
}

/** One `dispatch_worker` call of a `--mcp-stdio` process on the kernel's folders, which ends when its run is over. */
async function dispatchOverMcp(t: TestContext, kernel: FlowKernel, sessionId: string): Promise<void> {
  const { argv, cwd } = kernelCommand();
  const tmp = path.join(kernel.root, 'tmp');
  const keep = ['SYSTEMROOT', 'SystemRoot', 'WINDIR', 'PATHEXT', 'COMSPEC', 'LANG', 'LC_ALL'];
  const child = spawn(argv[0], [...argv.slice(1), '--mcp-stdio'], {
    cwd: cwd ?? kernel.root,
    env: {
      ...Object.fromEntries(keep.filter(k => process.env[k] !== undefined).map(k => [k, process.env[k]])),
      PATH: makeBin(path.join(kernel.root, 'bin')).join(path.delimiter),
      HOME: kernel.home, USERPROFILE: kernel.home, AGENT_OFFICE_WORKSPACE: kernel.workspace,
      AF_STUB_LOG: kernel.stubLog, TMPDIR: tmp, TEMP: tmp, TMP: tmp,
    },
    stdio: ['pipe', 'pipe', 'ignore'], windowsHide: true,
  });
  const exited = new Promise<number | null>(resolve => child.once('exit', resolve));
  t.after(async () => {
    if (child.exitCode === null && child.signalCode === null) child.kill();
    await exited;
  });
  const answers = new Map<number, any>();
  createInterface({ input: child.stdout }).on('line', line => {
    const message = JSON.parse(line);
    answers.set(message.id, message);
  });
  const ask = (id: number, method: string, params: unknown) => {
    child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
    return until(() => answers.get(id), method, 60_000);
  };
  await ask(1, 'initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'kernel-conformance', version: '1' } });
  const answer = await ask(2, 'tools/call', { name: 'dispatch_worker', arguments: {
    session_id: sessionId, agent_id: WORKER, task_title: 'MCP 派发 mcp.txt', execution_spec: '在工作区根目录创建 mcp.txt。', target_files: ['mcp.txt'],
  } });
  assert.equal(answer.result?.isError ?? false, false, JSON.stringify(answer));
  child.stdin.end();
  assert.equal(await exited, 0);
}

describe('how a task came to its member', { skip }, () => {
  it('is in the record of a run that was approved, started by itself, by @ or through MCP', { timeout: 300_000 }, async t => {
    const kernel = await startFlowKernel(t, {
      script: {
        plan: { tasks: [task('t1', 'src/t1.ts'), task('t2', 'src/t2.ts', { agentId: 'gemini' })] },
        workers: [
          { match: '[执行单] t1 ', write: { 'src/t1.ts': 'export const a = 1;\n' } },
          { match: '[执行单] t2 ', write: { 'src/t2.ts': 'export const b = 2;\n' } },
          { match: '[执行单] direct ', write: { 'direct.txt': 'direct\n' } },
          { match: '[执行单] task_1 ', write: { 'mcp.txt': 'mcp\n' } },
        ],
      },
    });
    const events = await kernel.ws<any>();
    assert.equal((await kernel.api('PUT /api/routing-policy', { body: policyFor(kernel.workspace, { checks: false, review: false }) })).status, 200);
    const expected: Array<[string, Record<string, string>]> = [];

    // The plan names gemini for t2; the user gives it to the other member on the card.
    const asked = await newSession(kernel, true);
    const card = await requestPlan(kernel, events, asked);
    const editedTasks = structuredClone(card.message.planPayload.proposedTasks) as Array<Record<string, unknown>>;
    assert.deepEqual(editedTasks.map(x => x.agentId), [WORKER, 'gemini']);
    editedTasks[1].agentId = WORKER;
    editedTasks[1].agentName = WORKER;
    const approved = await kernel.api('POST /api/sessions/{id}/plan/approve', {
      params: { id: asked }, body: { planId: card.message.planPayload.planId, messageId: card.message.id, editedTasks },
    });
    assert.equal(approved.status, 200, JSON.stringify(approved.body));
    expected.push([await onlyRun(kernel, asked), { t1: 'auto', t2: 'named' }]);

    const unasked = await newSession(kernel, false);
    assert.equal((await kernel.api('POST /api/sessions/{id}/messages', { params: { id: unasked }, body: { content: GOAL } })).status, 201);
    expected.push([await onlyRun(kernel, unasked), { t1: 'auto', t2: 'auto' }]);

    const mentioned = await newSession(kernel, true);
    assert.equal((await kernel.api('POST /api/sessions/{id}/messages', {
      params: { id: mentioned }, body: { content: '创建 direct.txt', targetAgentId: WORKER, disablePrerequisites: true },
    })).status, 201);
    expected.push([await onlyRun(kernel, mentioned), { direct: 'mention' }]);

    const tool = await newSession(kernel, false);
    const catalog = await kernel.api<any>('GET /api/sessions/{id}/plugins', { params: { id: tool } });
    const item = catalog.body.items.find((i: { id: string }) => i.id === 'mcp:dispatch_worker');
    assert.equal((await kernel.api('PATCH /api/sessions/{id}/plugins', { params: { id: tool },
      body: { id: item.id, enabled: true, revision: item.revision, confirmed: true } })).status, 200);
    await dispatchOverMcp(t, kernel, tool);
    expected.push([await onlyRun(kernel, tool), { task_1: 'mcp' }]);

    assert.deepEqual(events.invalid.map((e: Error) => e.message), []);
    await kernel.stop();
    // All of them in one comparison, so that one wrong start does not hide another.
    const records = expected.map(([runId]) => runRecord(kernel.home, runId));
    assert.deepEqual(records.map(run => run?.taskWays), expected.map(([, ways]) => ways));
    assert.deepEqual(records.filter(run => 'org' in run), [], 'no organization is enforced');
  });
});
