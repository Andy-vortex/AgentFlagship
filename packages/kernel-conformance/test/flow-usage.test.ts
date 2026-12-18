import assert from 'node:assert/strict';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startFakeProvider } from '../src/fake-provider.js';
import { kernelLogTail, policyFor, requestPlan, startFlowKernel, task, until, WORKER, type FlowKernel, type PlanTask, type Script } from '../src/flow.js';
import type { EventSocket } from '../src/kernel.js';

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

describe('usage: quota, telemetry and dispatch transcripts of a supervised run', () => {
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

  /** Plans the tasks, approves the card and waits until every task's thread is DONE. */
  async function run(tasks: PlanTask[], workers: Script['workers']): Promise<void> {
    kernel.setScript({ plan: { tasks }, workers, review: { verdict: 'PASS' } });
    const card = await requestPlan(kernel, events, sessionId);
    const planId = card.message.planPayload.planId;
    const approved = await kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId }, body: { planId, messageId: card.message.id } });
    assert.equal(approved.status, 200, JSON.stringify(approved.body));
    for (const t of tasks) {
      await until(async () => {
        const detail = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
        const thread = detail.body.session.threads.find((x: { title: string; status: string }) => x.title === t.title && x.status === 'DONE');
        return thread;
      }, 'thread of ' + t.id + ' done' + kernelLogTail(kernel), 120_000);
    }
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
  it('a valid rate prices the planning call; a rate dated in the future is not taken', { timeout: 150_000 }, async t => {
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

    // Approved, the run's calls are priced on the workbench card of the project.
    const approved = await kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: priced }, body: { planId: card.message.planPayload.planId, messageId: card.message.id } });
    assert.equal(approved.status, 200, JSON.stringify(approved.body));
    const project = await until(async () => {
      const board = (await kernel.api<any>('GET /api/workbench')).body;
      const p = (board.projects as Array<{ path: string; usage: { amounts: Record<string, number> } }>).find(x => x.path === kernel.workspace);
      return p && p.usage.amounts.USD !== undefined ? p : undefined;
    }, 'a priced project card');
    // (2 × 17 + 8 × 5) / 1e6
    assert.ok(Math.abs(project.usage.amounts.USD - 74e-6) < 1e-9, JSON.stringify(project.usage));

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
