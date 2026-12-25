import assert from 'node:assert/strict';
import type { TestContext } from 'node:test';
import { GOAL, policyFor, until, WORKER, type FlowKernel } from '../src/flow.js';
import { startMcp, type McpClient } from '../src/mcp.js';

// What the test files on the turns of scheduled tasks share.

export const CODE = 'SCHEDULED_TURN_NEEDS_APPROVAL';
export const REFUSED = { isError: true, text: `这一轮是定时任务发起的，要等你批准方案后才能派活（${CODE}）` };

export interface Turn { sessionId: string; scheduleId: string; run: any }

export async function session(kernel: FlowKernel, workspacePath = kernel.workspace): Promise<string> {
  const made = await kernel.api<any>('POST /api/sessions', { body: { title: '定时', workspacePath } });
  assert.equal(made.status, 201, JSON.stringify(made.body));
  return made.body.session.session.id;
}

export const save = (kernel: FlowKernel, sessionId: string, content: string, name = '早会') => kernel.api<any>('POST /api/sessions/{id}/schedules', {
  params: { id: sessionId }, body: { name, content, spec: { kind: 'daily', time: '09:00' }, costAck: true },
});

/** A task in this session, run at once; `messageId` of the run is the sentence it posted. */
export async function begin(kernel: FlowKernel, sessionId: string, content = GOAL): Promise<Turn> {
  const made = await save(kernel, sessionId, content);
  assert.equal(made.status, 201, JSON.stringify(made.body));
  const scheduleId = made.body.schedule.id;
  const run = (await kernel.api<any>('POST /api/schedules/{id}/run', { params: { id: scheduleId } })).body.run;
  assert.equal(run.status, 'posted', JSON.stringify(run));
  return { sessionId, scheduleId, run };
}

export async function approvalOff(kernel: FlowKernel, sessionId: string): Promise<void> {
  const patched = await kernel.api<any>('PATCH /api/sessions/{id}', { params: { id: sessionId }, body: { requirePlanApproval: false } });
  assert.equal(patched.status, 200, JSON.stringify(patched.body));
}

/** Each task goes to the member the plan names; no check is approved, so no run merges. */
export async function route(kernel: FlowKernel): Promise<void> {
  assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace, { checks: false }) })).status, 200);
}

export const detail = async (kernel: FlowKernel, id: string) => (await kernel.api<any>('GET /api/sessions/{id}', { params: { id } })).body.session;
export const planOf = (kernel: FlowKernel, id: string, except: string[] = []) => until(
  async () => (await detail(kernel, id)).messages.find((m: any) => m.planPayload && !except.includes(m.planPayload.planId)), 'a plan', 120_000);
export const planning = (kernel: FlowKernel, calls = 1) => until(() => kernel.calls().filter(c => c.event === 'plan').length >= calls || undefined, 'planning');
export const workers = (kernel: FlowKernel) => kernel.calls().filter(c => c.event === 'worker').length;

export async function approve(kernel: FlowKernel, sessionId: string, card: any): Promise<void> {
  const { planId } = card.planPayload;
  const approved = await kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId }, body: { planId, messageId: card.id } });
  assert.equal(approved.status, 200, JSON.stringify(approved.body));
}

/**
 * The MCP clients of a test. Asked for before its kernel starts: hooks run in the order they were
 * added, and the kernel's removes the folder these processes work in.
 */
export function mcpClients(t: TestContext): McpClient[] {
  const clients: McpClient[] = [];
  t.after(() => Promise.all(clients.map(mcp => mcp.kill())));
  return clients;
}

/** An MCP client whose dispatch_worker is granted for the project, as the supervisor's CLI would have it. */
export async function granted(clients: McpClient[], kernel: FlowKernel, sessionId: string): Promise<McpClient> {
  const catalog = await kernel.api<any>('GET /api/sessions/{id}/plugins', { params: { id: sessionId } });
  const item = catalog.body.items.find((i: { id: string }) => i.id === 'mcp:dispatch_worker');
  const answer = await kernel.api<any>('PATCH /api/sessions/{id}/plugins', { params: { id: sessionId },
    body: { id: item.id, enabled: true, revision: item.revision, confirmed: true } });
  assert.equal(answer.status, 200, JSON.stringify(answer.body));
  const mcp = startMcp(kernel);
  clients.push(mcp);
  await mcp.request('initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'kernel-conformance', version: '1' } });
  return mcp;
}

export const send = (mcp: McpClient, sessionId: string) => mcp.call('dispatch_worker', {
  session_id: sessionId, agent_id: WORKER, task_title: 'MCP 派发', execution_spec: '在工作区根目录创建 mcp.txt，内容为一行文字。', target_files: ['mcp.txt'],
});
