import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { startFakeProvider, type FakeProvider } from '../src/fake-provider.js';
import { kernelLogTail, policyFor, startFlowKernel, type FlowKernel } from '../src/flow.js';
import type { EventSocket } from '../src/kernel.js';

// Workers that are API models (executeApiWorker; stage 1 gaps N1): a member a custom API agent
// stands for is `@`-mentioned with a read-only task and its provider (the loopback fake provider)
// answers. No real model service is called.

// New black-box cases are required of the Rust kernel only. They run against the kernel AO_KERNEL_CMD
// names (pnpm test:kernel-rs) and are skipped when the suite falls back to this repository's
// TypeScript kernel.
const skip = process.env.AO_KERNEL_CMD ? false : 'new black-box case, required of the kernel named by AO_KERNEL_CMD only';

const ANSWER = 'API 成员的结论：项目结构清晰，无需改动。';
const KEY = 'sk-api-worker-flow-secret-0001';

describe('API workers', { skip }, () => {
  let kernel: FlowKernel;
  let events: EventSocket<any>;
  let provider: FakeProvider;
  const cleanups: Array<() => unknown> = [];
  const t = { after: (fn: () => unknown) => { cleanups.push(fn); } };

  before(async () => {
    provider = await startFakeProvider(t, { chat: { text: ANSWER } });
    kernel = await startFlowKernel(t);
    events = await kernel.ws<any>();
    // API members take tasks only when the policy lets workers be API models.
    const policy = await kernel.api<any>('PUT /api/routing-policy', { body: { ...policyFor(kernel.workspace), workerCliOnly: false } });
    assert.equal(policy.status, 200);
    assert.equal(policy.body.policy.workerCliOnly, false);
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  /** A provider on the fake endpoint and a custom API agent on it. */
  async function member(name: string, apiKey: string): Promise<string> {
    const saved = await kernel.api<any>('POST /api/providers', { body: {
      name: name + ' 服务商', type: 'openai-compatible', baseUrl: provider.baseUrl, apiKey, models: ['stub-model'], selectedModel: 'stub-model',
      // A provider marked verified counts as ready without a key, so the member is dispatched to.
      ...(apiKey ? {} : { isVerified: true }),
    } });
    assert.equal(saved.status, 200, JSON.stringify(saved.body));
    const created = await kernel.api<any>('POST /api/custom-agents', { body: {
      name, displayName: name + ' 成员', providerId: saved.body.provider.id, modelId: 'stub-model', roleTag: '审阅',
    } });
    assert.equal(created.status, 200, JSON.stringify(created.body));
    return created.body.customAgent.id;
  }

  /** Sends `@name …` in a new session and resolves with the member's thread once it ended. */
  async function mention(title: string, name: string, agentId: string, content: string) {
    const created = await kernel.api<any>('POST /api/sessions', { body: { title, workspacePath: kernel.workspace } });
    assert.equal(created.status, 201, JSON.stringify(created.body));
    const sessionId = created.body.session.session.id;
    const sent = await kernel.api<any>('POST /api/sessions/{id}/messages', { params: { id: sessionId }, body: { content: `@${name} ${content}` } });
    assert.equal(sent.status, 201, JSON.stringify(sent.body));
    const ended = await events.waitFor('THREAD_UPDATED', e => e.thread.sessionId === sessionId && e.thread.agentId === agentId &&
      (e.thread.status === 'DONE' || e.thread.status === 'FAILED') && e.thread.receipt, 90_000).catch(error => {
      throw new Error(String(error) + kernelLogTail(kernel));
    });
    const log = events.events.filter(e => e.type === 'PTY_DATA' && e.threadId === ended.thread.id).map(e => e.data as string).join('');
    return { sessionId, thread: ended.thread, log };
  }

  it('a mentioned API member answers a read-only task through its provider; the thread is DONE with the answer', { timeout: 120_000 }, async () => {
    const agentId = await member('apiworker', KEY);
    const before = provider.chatRequests.length;
    const { thread, log } = await mention('API 成员', 'apiworker', agentId, '请阅读项目结构并给出一句结论，不要修改任何文件。');
    assert.equal(thread.status, 'DONE', JSON.stringify(thread.receipt) + kernelLogTail(kernel));
    assert.equal(thread.receipt.status, 'PASSED');
    assert.equal(thread.receipt.outputExcerpt, ANSWER);
    assert.equal(thread.receipt.filesChanged, 0);

    const calls = provider.chatRequests.slice(before);
    assert.equal(calls.length, 1, 'one call to the provider');
    assert.equal(calls[0].authorization, 'Bearer ' + KEY);
    assert.equal(calls[0].body.model, 'stub-model');
    const messages = calls[0].body.messages ?? [];
    assert.equal(messages[0]?.role, 'system');
    assert.match(String(messages[0]?.content), /apiworker 成员（审阅）/);
    assert.equal(messages.at(-1)?.role, 'user');
    assert.match(String(messages.at(-1)?.content), /请阅读项目结构并给出一句结论/);

    assert.match(log, /\[API 推理\]/);
    assert.match(log, /模型: stub-model \(apiworker 服务商\)/);
    assert.ok(log.includes(ANSWER), 'the answer reaches the terminal');
    assert.match(log, /\[AgentOffice 执行完成\]/);
    assert.doesNotMatch(log, /CLI 未安装/);
    const stored = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: thread.sessionId } });
    const saved = stored.body.session.threads.find((x: { id: string }) => x.id === thread.id);
    assert.ok(saved.logSnapshot.includes(ANSWER));
    for (const text of [log, saved.logSnapshot, JSON.stringify(saved.receipt)]) assert.ok(!text.includes(KEY), 'the key stays out of the log and the receipt');
  });

  it('a provider that refuses the call fails the thread with its error text, without the key', { timeout: 120_000 }, async () => {
    const agentId = await member('apirefused', KEY);
    provider.setChat({ status: 401 });
    try {
      const { thread, log } = await mention('API 拒绝', 'apirefused', agentId, '请阅读项目结构并给出一句结论。');
      assert.equal(thread.status, 'FAILED', JSON.stringify(thread.receipt));
      assert.match(log, /\[API 调用失败\]/);
      assert.match(log, /HTTP 401/);
      assert.match(log, /stub provider error 401/);
      assert.ok(!log.includes(KEY) && !JSON.stringify(thread.receipt).includes(KEY), 'the key stays out of the log and the receipt');
    } finally {
      provider.setChat({ text: ANSWER });
    }
  });

  it('a member whose provider has no key logs the missing configuration and its thread fails', { timeout: 120_000 }, async () => {
    const agentId = await member('apinokey', '');
    const before = provider.chatRequests.length;
    const { thread, log } = await mention('API 缺 key', 'apinokey', agentId, '请阅读项目结构并给出一句结论。');
    assert.equal(thread.status, 'FAILED', JSON.stringify(thread.receipt));
    assert.match(log, /\[配置缺失\]/);
    assert.match(thread.receipt.summary, /缺少有效 API Key 或服务商配置/);
    assert.equal(provider.chatRequests.length, before, 'nothing is sent without a key');
  });

  it('no event seen on the socket broke the schema', () => {
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});
