import assert from 'node:assert/strict';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startFakeProvider } from '../src/fake-provider.js';
import { approveAsShown, flowDiagnostics, kernelLogTail, onlyMembers, policyFor, requestPlan, startFlowKernel, task, until, waitForDelivery, WORKER, WORKING_REASONS, type FlowKernel, type PlanTask, type Script } from '../src/flow.js';
import { type EventSocket } from '../src/kernel.js';

// Usage, call records and dispatch transcripts (stage 1 gaps B12, P13, N2): the quota each agent
// shows, the token telemetry of planning, worker and rework attempts, the dispatch transcripts,
// usage limits in the routing pool, and unit prices on API calls.
//
// Figures are asserted only where they are reported (a CLI's printed totals, a provider's usage)
// or as "present" / "at least": the two kernels cut terminal output into different chunks, so
// their estimates differ.

type Agent = { id: string; quota?: { modelId: string; usedTokens: number; promptTokens?: number; source: string } };

const agents = async (kernel: FlowKernel): Promise<Agent[]> => (await kernel.api<any>('GET /api/agents')).body.agents;
const quotaOf = async (kernel: FlowKernel, id: string) => (await agents(kernel)).find(a => a.id === id)?.quota;
const quotaFile = (kernel: FlowKernel) => JSON.parse(readFileSync(path.join(kernel.home, '.agenthub', 'quota-usage.json'), 'utf8'));

async function efficiency(kernel: FlowKernel, sessionId: string): Promise<any> {
  return (await kernel.api<any>('GET /api/telemetry/token-efficiency', { query: { sessionId } })).body;
}

const TERMINAL_FAILURE = new Set(['FAILED', 'CANCELLED', 'STOPPED']);

function failOnTerminalThread(
  thread: { title?: string; status?: string; agentId?: string; attempt?: number; latestLine?: string; receipt?: { summary?: string } },
  label: string,
  kernel: FlowKernel,
): void {
  if (!thread.status || !TERMINAL_FAILURE.has(thread.status)) return;
  const reason = thread.latestLine || thread.receipt?.summary || '(no reason)';
  throw new Error(
    `${label} ended with ${thread.status}: agentId=${thread.agentId ?? 'unknown'}, attempt=${thread.attempt ?? 'unknown'}, reason=${reason}`
      + flowDiagnostics(kernel),
  );
}

describe('usage: quota, telemetry and dispatch transcripts of a supervised run', () => {
  let kernel: FlowKernel;
  let events: EventSocket<any>;
  let sessionId: string;
  const cleanups: Array<() => unknown> = [];
  before(async () => {
    kernel = await startFlowKernel(
      { after: (fn: () => unknown) => { cleanups.push(fn); } },
      { prepare: ({ bin }) => onlyMembers(bin, [WORKER]) },
    );
    events = await kernel.ws<any>();
    sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  /** Plans the tasks, approves the card, waits until every task's thread is DONE and the run itself leaves working phases. */
  async function run(tasks: PlanTask[], workers: Script['workers']): Promise<void> {
    kernel.setScript({ plan: { tasks }, workers, review: { verdict: 'PASS' } });
    const card = await requestPlan(kernel, events, sessionId);
    const planId = card.message.planPayload.planId;
    const approved = await approveAsShown(kernel, sessionId, { planId, messageId: card.message.id });
    assert.equal(approved.status, 200, JSON.stringify(approved.body));
    for (const t of tasks) {
      await until(async () => {
        const detail = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
        const thread = detail.body.session.threads.find((x: { title: string; status: string }) => x.title === t.title);
        if (!thread) return undefined;
        if (thread.status === 'DONE') return thread;
        failOnTerminalThread(thread, `task ${t.id} (${t.title})`, kernel);
        return undefined;
      }, 'thread of ' + t.id + ' done' + kernelLogTail(kernel), 60_000);
    }
    // Wait for the run to leave ACTIVE/RETURNED so worker cleanup and drop(slot) have completed before the next plan is approved.
    await waitForDelivery(kernel, sessionId, 'run_' + planId, d => !WORKING_REASONS.includes(d.reason), 60_000);
  }

  it('a codex worker\'s printed model and token total reach its quota, the quota file, telemetry and the dispatch log', { timeout: 180_000 }, async () => {
    const claudeBefore = (await quotaOf(kernel, 'claude'))?.promptTokens ?? 0;
    await run([task('meter', 'src/meter.ts')], [{ write: { 'src/meter.ts': 'export const meter = 1;\n' }, lines: ['开始处理任务', 'model: stub-codex-9', 'tokens used: 123456', '任务完成'] }]);

    // The worker's quota: the CLI's own figures (ingestPtyChunk).
    const codex = await until(async () => {
      const q = await quotaOf(kernel, WORKER);
      return q && q.usedTokens >= 123456 ? q : undefined;
    }, 'codex quota from its terminal output');
    assert.equal(codex.source, 'pty-parsed');
    assert.equal(codex.modelId, 'stub-codex-9');
    const saved = await until(() => {
      const file = quotaFile(kernel);
      return file.codex?.usedTokens >= 123456 ? file.codex : undefined;
    }, 'codex usage in quota-usage.json');
    assert.equal(saved.source, 'pty-parsed');
    assert.equal(saved.modelId, 'stub-codex-9');

    // Planning by the claude CLI: its prompt was counted under the model the CLI named.
    const claude = await quotaOf(kernel, 'claude');
    assert.ok(claude && (claude.promptTokens ?? 0) > claudeBefore, JSON.stringify(claude));
    assert.equal(claude!.modelId, 'stub-model');

    // Token telemetry: one planning row and one worker row at least, with both agents.
    const summary = await until(async () => {
      const s = await efficiency(kernel, sessionId);
      const phases = (s.recent as Array<{ phase: string }>).map(r => r.phase);
      return phases.includes('planning') && phases.includes('worker') ? s : undefined;
    }, 'planning and worker telemetry rows');
    const agentIds = (summary.recent as Array<{ agentId: string }>).map(r => r.agentId);
    assert.ok(agentIds.includes('claude') && agentIds.includes(WORKER), JSON.stringify(summary.recent));
    assert.ok(summary.workerTokens > 0, JSON.stringify(summary));
    assert.ok(summary.planningTokens > 0, JSON.stringify(summary));
    const workerRow = (summary.recent as Array<{ phase: string; agentId: string; threadId: string | null; attempt: number }>).find(r => r.phase === 'worker');
    assert.equal(workerRow?.agentId, WORKER);
    assert.ok(workerRow?.threadId, 'a worker row names its thread');
    assert.equal(workerRow?.attempt, 1);

    // The dispatch transcript of the attempt (N2).
    const logs = (await kernel.api<any>('GET /api/routing-policy/dispatch-logs', { query: { sessionId } })).body.logs as Array<Record<string, unknown>>;
    const dispatched = logs.find(l => l.workerAgentId === WORKER && !String(l.id).startsWith('legacy_'));
    assert.ok(dispatched, JSON.stringify(logs));
    assert.ok(String(dispatched.dispatchedPrompt).trim().length > 0, 'the prompt is kept');
    assert.equal(dispatched.taskTitle, '写入 src/meter.ts');    assert.equal(dispatched.supervisorId, 'claude');
    assert.equal(dispatched.sessionId, sessionId);
  });

  it('a second attempt is a rework row whose whole usage counts as waste', { timeout: 180_000 }, async () => {
    // The first attempt writes nothing, fails the delivery check and is sent back; the second writes.
    const write = { 'src/again.ts': 'export const again = 2;\n' };
    await run([task('again', 'src/again.ts')], [
      { match: '本阶段缺项', write, lines: ['补交'] },
      { match: '上次返工纠偏要求', write, lines: ['补交'] },
      { lines: ['只说不做'] },
    ]);
    const summary = await until(async () => {
      const s = await efficiency(kernel, sessionId);
      return (s.recent as Array<{ phase: string }>).some(r => r.phase === 'rework') ? s : undefined;
    }, 'a rework telemetry row');
    const rework = (summary.recent as Array<{ phase: string; attempt: number; reworkWasteTokens: number; promptTokens: number }>).find(r => r.phase === 'rework')!;
    assert.equal(rework.attempt, 2);
    assert.ok(rework.reworkWasteTokens > 0 && rework.reworkWasteTokens >= rework.promptTokens, JSON.stringify(rework));
    assert.ok(summary.reworkWasteTokens > 0);
    const phases = summary.byPhase as Array<{ phase: string; calls: number }>;
    assert.ok(phases.find(p => p.phase === 'rework')!.calls >= 1);
  });

  it('no event seen on the socket broke the schema', () => {
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});

describe('usage: a usage limit exhausts routing candidates', () => {
  it('a member past maxTokensPerModel is exhausted in the pool and the rehearsal skips it', { timeout: 60_000 }, async t => {
    const kernel = await startFlowKernel(t, {
      prepare({ home }) {
        mkdirSync(path.join(home, '.agenthub'), { recursive: true });
        writeFileSync(path.join(home, '.agenthub', 'quota-usage.json'), JSON.stringify({
          codex: { modelId: 'o4-mini', usedTokens: 5000, promptTokens: 4000, completionTokens: 1000, source: 'pty-parsed', updatedAt: 1 },
        }));
      },
    });
    const codex = await quotaOf(kernel, WORKER);
    assert.equal(codex?.usedTokens, 5000, 'the stored usage is read at start');
    const simulated = await kernel.api<any>('POST /api/routing-policy/simulate', { body: { policy: { enabled: true, maxTokensPerModel: 1000, workerCliOnly: true } } });
    assert.equal(simulated.status, 200);
    const pool = simulated.body.pool;
    const listed = [...pool.freeCandidates, ...pool.cheapCandidates, ...pool.flagshipCandidates] as Array<Record<string, unknown>>;
    const candidate = listed.find(c => String(c.key).startsWith('cli:codex:'));
    assert.ok(candidate, JSON.stringify(pool));
    assert.equal(candidate.exhausted, true);
    assert.equal(candidate.available, false);
    assert.equal(candidate.usedTokens, 5000);
    for (const scenario of simulated.body.report.scenarios as Array<{ decision: { agentId: string } }>) {
      assert.notEqual(scenario.decision.agentId, WORKER, JSON.stringify(scenario));
    }
    // Without the limit the same member is available again.
    const open = await kernel.api<any>('POST /api/routing-policy/simulate', { body: { policy: { enabled: true, maxTokensPerModel: 0, workerCliOnly: true } } });
    const again = ([...open.body.pool.freeCandidates, ...open.body.pool.cheapCandidates, ...open.body.pool.flagshipCandidates] as Array<Record<string, unknown>>)
      .find(c => String(c.key).startsWith('cli:codex:'));
    assert.equal(again?.exhausted, false);
    assert.equal(again?.usedTokens, 5000);
  });
});

describe('usage: unit prices of API planning calls (AF_UNIT_PRICES)', () => {
  it('a valid rate prices the planning and review calls; a rate dated in the future is not taken', { timeout: 360_000 }, async t => {
    const plan = { planMarkdown: '## 方案\n\n按任务逐项交付。', proposedTasks: [task('priced', 'src/priced.ts')] };
    const provider = await startFakeProvider(t, { chat: { text: JSON.stringify(plan), promptTokens: 17, completionTokens: 5 } });
    const prices = {
      prov_g4priced: { 'stub-model': { asOf: '2026-01-01', currency: 'USD', inputPerMillion: 2, outputPerMillion: 8 } },
      prov_g4future: { 'stub-model': { asOf: '2999-01-01', currency: 'USD', inputPerMillion: 2, outputPerMillion: 8 } },
    };
    const kernel = await startFlowKernel(t, { env: { AF_UNIT_PRICES: JSON.stringify(prices) } });
    const events = await kernel.ws<any>();
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);

    async function apiSession(providerId: string): Promise<string> {
      const saved = await kernel.api<any>('POST /api/providers', { body: {
        id: providerId, name: 'usage ' + providerId, type: 'openai-compatible', baseUrl: provider.baseUrl, apiKey: 'sk-usage-' + providerId,
        models: ['stub-model'], selectedModel: 'stub-model',
      } });
      assert.equal(saved.status, 200, JSON.stringify(saved.body));
      assert.equal(saved.body.provider.id, providerId);
      const agent = await kernel.api<any>('POST /api/custom-agents', { body: { name: 'planner-' + providerId, displayName: '计价主控 ' + providerId, providerId, modelId: 'stub-model' } });
      assert.equal(agent.status, 200, JSON.stringify(agent.body));
      const created = await kernel.api<any>('POST /api/sessions', { body: { title: 'usage ' + providerId, workspacePath: kernel.workspace, supervisorAgentId: agent.body.customAgent.id } });
      assert.equal(created.status, 201, JSON.stringify(created.body));
      return created.body.session.session.id;
    }

    const priced = await apiSession('prov_g4priced');
    const card = await requestPlan(kernel, events, priced);
    const info = card.message.planPayload.planningInfo as { source: string; attempts: Array<{ usage: Record<string, any> }> };
    assert.equal(info.source, 'api', JSON.stringify(card.message.planPayload));
    const usage = info.attempts[0].usage;
    assert.deepEqual(usage.rate, prices.prov_g4priced['stub-model']);
    assert.equal(usage.channel, 'api');
    assert.equal(usage.source, 'api');
    assert.equal(usage.input, 17);
    assert.equal(usage.output, 5);
    assert.ok(provider.chatRequests.length >= 1);

    // Approved, the task is delivered; the first run stops at the workspace-command consent, which
    // is approved. The next run is reviewed by the API supervisor through the same provider: the
    // review call is metered like the planning call (its answer is no verdict, the call still
    // completed).
    // Each task writes only its own file (the second prompt may mention the first task).
    kernel.setScript({ workers: [
      { match: 'src/priced2.ts', write: { 'src/priced2.ts': 'export const priced2 = 2;\n' } },
      { match: 'src/priced.ts', write: { 'src/priced.ts': 'export const priced = 1;\n' } },
    ] });
    const approve = async (planCard: typeof card) => {
      const approved = await approveAsShown(kernel, priced, { planId: planCard.message.planPayload.planId, messageId: planCard.message.id });
      assert.equal(approved.status, 200, JSON.stringify(approved.body));
    };
    await approve(card);
    const pending = await until(async () => {
      const commands = await kernel.api<any>('GET /api/workspace-commands', { query: { workspacePath: kernel.workspace } });
      const req = (commands.body.requests ?? []).find((r: { status: string }) => r.status === 'pending');
      if (req) return req;
      const detail = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: priced } });
      for (const th of detail.body.session.threads) failOnTerminalThread(th, `priced thread (${th.title})`, kernel);
      return undefined;
    }, 'the workspace-command request' + kernelLogTail(kernel), 60_000);
    const decided = await kernel.api<any>('POST /api/workspace-commands/{id}/decision', {
      params: { id: pending.id }, body: { decision: 'approve', contentHash: pending.contentHash } });
    assert.equal(decided.status, 200, JSON.stringify(decided.body));
    provider.setChat({ text: JSON.stringify({ ...plan, proposedTasks: [task('priced2', 'src/priced2.ts')] }), promptTokens: 17, completionTokens: 5 });
    const second = await requestPlan(kernel, events, priced);
    await approve(second);
    const review = await until(async () => {
      const view = await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: priced }, headers: { 'X-Delivery-View': '1' } });
      const delivery = (view.body.deliveries as Array<{ runId: string; usage?: { rows: Array<Record<string, any>> } }>)
        .find(d => d.runId === 'run_' + second.message.planPayload.planId);
      const hit = delivery?.usage?.rows.find(r => r.role === 'review' && r.status !== 'pending');
      if (hit) return hit;
      const detail = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: priced } });
      for (const th of detail.body.session.threads) failOnTerminalThread(th, `priced2 thread (${th.title})`, kernel);
      return undefined;
    }, 'the metered review call' + kernelLogTail(kernel), 60_000);
    assert.deepEqual([review.channel, review.source, review.status, review.input, review.output], ['api', 'api', 'completed', 17, 5], JSON.stringify(review));
    assert.deepEqual(review.rate, prices.prov_g4priced['stub-model']);
    const project = await until(async () => {
      const board = (await kernel.api<any>('GET /api/workbench')).body;
      const p = (board.projects as Array<{ path: string; usage: { amounts: Record<string, number> } }>).find(x => x.path === kernel.workspace);
      return p && p.usage.amounts.USD !== undefined && p.usage.amounts.USD > 200e-6 ? p : undefined;
    }, 'a priced project card');
    // Two planning calls and one review: 3 × (2 × 17 + 8 × 5) / 1e6
    assert.ok(Math.abs(project.usage.amounts.USD - 222e-6) < 1e-9, JSON.stringify(project.usage));

    // The API planner's telemetry row and quota: the provider's figures.
    const summary = await efficiency(kernel, priced);
    const row = (summary.recent as Array<{ phase: string; promptTokens: number; completionTokens: number }>).find(r => r.phase === 'planning');
    assert.deepEqual([row?.promptTokens, row?.completionTokens], [17, 5]);

    const future = await apiSession('prov_g4future');
    const unpriced = await requestPlan(kernel, events, future);
    const later = (unpriced.message.planPayload.planningInfo as { attempts: Array<{ usage: Record<string, unknown> }> }).attempts[0].usage;
    assert.equal(later.source, 'api');
    assert.equal(later.rate, undefined, 'a rate dated after today is refused');
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});

describe('usage: a member whose usage is exhausted is not started', () => {
  const used = (home: string) => {
    mkdirSync(path.join(home, '.agenthub'), { recursive: true });
    writeFileSync(path.join(home, '.agenthub', 'quota-usage.json'), JSON.stringify({
      codex: { modelId: 'o4-mini', usedTokens: 5000, promptTokens: 4000, completionTokens: 1000, source: 'pty-parsed', updatedAt: 1 },
    }));
  };

  it('the only member is past maxTokensPerModel: the plan cannot be approved, and says for which task nobody is there', { timeout: 120_000 }, async t => {
    const kernel = await startFlowKernel(t, { prepare: ({ home }) => used(home) });
    const events = await kernel.ws<any>();
    const sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    // Routing off: the route keeps the member the plan names, so only its usage can stop it.
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: { ...policyFor(kernel.workspace), maxTokensPerModel: 1000 } })).status, 200);
    kernel.setScript({ plan: { tasks: [task('spent', 'src/spent.ts')] }, workers: [{ write: { 'src/spent.ts': 'x\n' } }] });
    const card = await requestPlan(kernel, events, sessionId);
    const press = () => approveAsShown(kernel, sessionId, { planId: card.message.planPayload.planId, messageId: card.message.id });
    const refused = await press();
    assert.deepEqual([refused.status, refused.body.code], [404, undefined], JSON.stringify(refused.body));
    assert.match(refused.body.error, /没有派工：现在没有能做“写入 src\/spent\.ts”的成员和模型/);
    const detail = (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } })).body.session;
    assert.equal(detail.threads.length, 0);
    assert.equal(detail.messages.find((m: any) => m.id === card.message.id).planPayload.status, 'PENDING');
    assert.equal(kernel.calls().filter(c => c.event === 'worker').length, 0, 'no worker was started');
    // With the limit gone the same card can be approved.
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: { ...policyFor(kernel.workspace), maxTokensPerModel: 0 } })).status, 200);
    assert.equal((await press()).status, 200);
    await until(async () => kernel.calls().some(c => c.event === 'worker') || undefined, 'the worker', 60_000);
  });

  it('the member reaches the limit during the run: the next task ends unstarted, so does the one that needs it, and the run finishes', { timeout: 120_000 }, async t => {
    const kernel = await startFlowKernel(t, { prepare: ({ home }) => used(home) });
    const events = await kernel.ws<any>();
    const sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    // One token is left: the first task can start, and uses more than that.
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: { ...policyFor(kernel.workspace), maxTokensPerModel: 5001 } })).status, 200);
    kernel.setScript({
      plan: {
        tasks: [
          task('first', 'src/first.ts'),
          task('spent_a', 'src/spent-a.ts', { dependsOn: ['first'] }),
          task('spent_b', 'src/spent-b.ts', { dependsOn: ['spent_a'] }),
        ],
      },
      workers: [{ match: '[执行单] first ', write: { 'src/first.ts': 'export const first = 1;\n' } }],
    });
    const card = await requestPlan(kernel, events, sessionId);
    const approved = await approveAsShown(kernel, sessionId, { planId: card.message.planPayload.planId, messageId: card.message.id });
    assert.equal(approved.status, 200, JSON.stringify(approved.body));
    const failed = (title: string) => events.waitFor(
      'THREAD_UPDATED', e => e.thread.sessionId === sessionId && e.thread.title === title && e.thread.status === 'FAILED', 60_000);
    assert.equal((await failed('写入 src/spent-a.ts')).thread.latestLine, '当前路由暂无可用模型，请检查成员配置或模型额度');
    assert.equal((await failed('写入 src/spent-b.ts')).thread.latestLine, '前置任务未交付，本任务未派发');
    await events.waitFor('MESSAGE_ADDED', e => e.message.type === 'EXECUTION_FEEDBACK' && e.message.sessionId === sessionId, 60_000);
    assert.equal(kernel.calls().filter(c => c.event === 'worker').length, 1, 'only the first task was started');
  });
});

describe('usage: an API worker\'s call', () => {
  it('is metered from the provider\'s figures: quota, telemetry row with cached tokens, dispatch transcript with its system prompt', { timeout: 120_000 }, async t => {
    const provider = await startFakeProvider(t, { chat: { text: 'API 成员的结论：无需改动。', promptTokens: 17, completionTokens: 5, cachedTokens: 4 } });
    const kernel = await startFlowKernel(t);
    const events = await kernel.ws<any>();
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: { ...policyFor(kernel.workspace), workerCliOnly: false } })).status, 200);
    const saved = await kernel.api<any>('POST /api/providers', { body: {
      name: 'usage worker', type: 'openai-compatible', baseUrl: provider.baseUrl, apiKey: 'sk-usage-worker-0001', models: ['stub-model'], selectedModel: 'stub-model',
    } });
    assert.equal(saved.status, 200, JSON.stringify(saved.body));
    const created = await kernel.api<any>('POST /api/custom-agents', { body: {
      name: 'meterworker', displayName: '计量成员', providerId: saved.body.provider.id, modelId: 'stub-model', roleTag: '审阅', systemPrompt: '只做审阅',
    } });
    assert.equal(created.status, 200, JSON.stringify(created.body));
    const agentId = created.body.customAgent.id as string;
    const session = await kernel.api<any>('POST /api/sessions', { body: { title: 'API 计量', workspacePath: kernel.workspace } });
    const sessionId = session.body.session.session.id as string;
    const sent = await kernel.api<any>('POST /api/sessions/{id}/messages', { params: { id: sessionId }, body: { content: '@meterworker 请阅读项目结构并给出一句结论，不要修改任何文件。' } });
    assert.equal(sent.status, 201, JSON.stringify(sent.body));
    const done = await events.waitFor(
      'THREAD_UPDATED',
      e => e.thread.sessionId === sessionId && e.thread.agentId === agentId && (e.thread.status === 'DONE' || TERMINAL_FAILURE.has(e.thread.status)),
      60_000,
    ).catch(error => { throw new Error(String(error) + kernelLogTail(kernel)); });
    failOnTerminalThread(done.thread, `api worker thread (${done.thread.title})`, kernel);

    const quota = (await agents(kernel)).find(a => a.id === agentId)?.quota;
    assert.deepEqual([quota?.promptTokens, quota?.usedTokens, quota?.modelId], [17, 22, 'stub-model'], JSON.stringify(quota));
    const summary = await efficiency(kernel, sessionId);
    const row = (summary.recent as Array<Record<string, any>>).find(r => r.agentId === agentId);
    assert.deepEqual([row?.phase, row?.promptTokens, row?.completionTokens, row?.cachedPromptTokens, row?.threadId],
      ['worker', 17, 5, 4, done.thread.id], JSON.stringify(summary.recent));
    assert.equal((summary.recent as Array<{ agentId: string }>).filter(r => r.agentId === agentId).length, 1, 'one row per answered call');
    const logs = (await kernel.api<any>('GET /api/routing-policy/dispatch-logs', { query: { sessionId } })).body.logs as Array<Record<string, unknown>>;
    const transcript = logs.find(l => l.workerAgentId === agentId && !String(l.id).startsWith('legacy_'));
    assert.equal(transcript?.systemPrompt, '只做审阅');
    assert.equal(transcript?.isDirectMention, true);
  });
});
