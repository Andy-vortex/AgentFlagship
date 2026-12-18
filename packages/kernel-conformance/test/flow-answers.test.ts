import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { kernelLogTail, policyFor, requestPlan, startFlowKernel, task, type FlowKernel, type Script } from '../src/flow.js';
import type { EventSocket } from '../src/kernel.js';

// The answer a user reads (cli-output-cleaner.ts): a worker's receipt keeps only the model's
// answer from OpenCode, Grok and Aider output (D26), the worker's live output is not streamed into
// a feedback message while a run is managed (N4: `pushRunStreamDelta` returns for managed runs),
// and a codex, opencode or grok supervisor answers light chat with the clean answer (N6).

const ANSWER = '这是主控的干净回答，没有思考过程。';
const THOUGHT = '先想一想该怎么回答这个问题。';

const OPENCODE_ANSWER = '已写入 src/open.ts，内容为一行文字。';
const GROK_ANSWER = '已写入 src/grok.ts，结果如上。';
const AIDER_ANSWER = '已按要求修改 src/aider.ts。';

const ndjson = (events: unknown[]) => events.map(e => JSON.stringify(e));

const workers: Script['workers'] = [
  {
    match: '[执行单] open ', write: { 'src/open.ts': 'export const open = 1;\n' },
    lines: ndjson([
      { type: 'step_start', part: { type: 'step-start' } },
      { type: 'reasoning', part: { type: 'reasoning', text: '想一想要写什么' } },
      { type: 'tool_use', part: { tool: 'write', state: { title: 'src/open.ts' } } },
      { type: 'text', part: { type: 'text', text: OPENCODE_ANSWER } },
      { type: 'step_finish', part: { tokens: { input: 40, output: 7 } } },
    ]),
  },
  {
    match: '[执行单] grok ', write: { 'src/grok.ts': 'export const grok = 1;\n' },
    lines: ndjson([
      { type: 'available_commands', data: [] },
      { type: 'thought', data: '思考中' },
      { type: 'text', data: GROK_ANSWER.slice(0, 6) },
      { type: 'text', data: GROK_ANSWER.slice(6) },
      { type: 'usage', usage: { input_tokens: 30, output_tokens: 9, total_tokens: 39 } },
      { type: 'end' },
    ]),
  },
  {
    match: '[执行单] aider ', write: { 'src/aider.ts': 'export const aider = 1;\n' },
    lines: ['Aider v0.80.0', 'Main model: stub-model with diff edit format', 'Git repo: .git with 1 files', '',
      'src/aider.ts', '<<<<<<< SEARCH', '=======', 'export const aider = 1;', '>>>>>>> REPLACE', '', AIDER_ANSWER,
      'Tokens: 1.2k sent, 80 received. Cost: $0.00 message.'],
  },
];

// The plan names the scripted codex worker; the approval moves each task to the member under test,
// which locks it to that member (the routing would otherwise pick a specialist of its own).
const MEMBERS: Record<string, string> = { open: 'opencode', grok: 'grok', aider: 'aider' };
const TASKS = Object.keys(MEMBERS).map(id => task(id, `src/${id}.ts`));
const EDITED = TASKS.map(t => ({ ...t, agentId: MEMBERS[t.id] }));

describe('clean answers of workers and supervisors', () => {
  let kernel: FlowKernel;
  let events: EventSocket<any>;
  const cleanups: Array<() => unknown> = [];
  before(async () => {
    kernel = await startFlowKernel({ after: (fn: () => unknown) => { cleanups.push(fn); } }, {
      scriptedClis: ['opencode', 'grok', 'aider'],
      script: {
        plan: { markdown: '## 三个成员', tasks: TASKS },
        workers,
      },
    });
    events = await kernel.ws<any>();
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  it('a worker receipt keeps the answer of OpenCode, Grok and Aider output; no worker output is streamed into a message', { timeout: 180_000 }, async () => {
    const sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    const card = await requestPlan(kernel, events, sessionId);
    const approved = await kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId },
      body: { planId: card.message.planPayload.planId, messageId: card.message.id, editedTasks: EDITED } });
    assert.equal(approved.status, 200, JSON.stringify(approved.body));
    const receipt = async (title: string) => (await events.waitFor('THREAD_UPDATED', e => e.thread.sessionId === sessionId &&
      e.thread.title === title && e.thread.receipt && ['DONE', 'FAILED'].includes(e.thread.status), 120_000)).thread;
    const [open, grok, aider] = await Promise.all(['写入 src/open.ts', '写入 src/grok.ts', '写入 src/aider.ts'].map(receipt));
    const where = (t: any) => JSON.stringify({ agent: t.agentId, status: t.status, receipt: t.receipt?.summary }) + kernelLogTail(kernel);
    assert.equal(open.agentId, 'opencode', where(open));
    assert.equal(open.receipt.outputExcerpt, OPENCODE_ANSWER, where(open));
    assert.equal(grok.agentId, 'grok', where(grok));
    assert.equal(grok.receipt.outputExcerpt, GROK_ANSWER, where(grok));
    assert.equal(aider.agentId, 'aider', where(aider));
    // The TypeScript kernel keeps Aider's whole output here (its generic line filter fills the answer
    // channel first); the Rust kernel keeps the answer only. Both keep the answer and no kernel banner.
    assert.ok(aider.receipt.outputExcerpt.includes(AIDER_ANSWER), where(aider));
    assert.ok(!aider.receipt.outputExcerpt.includes('[AgentOffice]'), where(aider));

    // The terminal of a structured CLI shows its rendered text: the answer, never only raw events.
    const pty = (id: string) => events.events.filter(e => e.type === 'PTY_DATA' && e.threadId === id).map(e => e.data).join('');
    assert.ok(pty(open.id).includes(OPENCODE_ANSWER), pty(open.id));
    assert.ok(pty(grok.id).includes(GROK_ANSWER.slice(6)), pty(grok.id));

    // N4: a managed run's worker output is not streamed into a feedback message.
    const streamed = events.events.filter(e => e.type === 'MESSAGE_STREAM_DELTA' && e.sessionId === sessionId)
      .map(e => String(e.content));
    for (const text of [OPENCODE_ANSWER, GROK_ANSWER, AIDER_ANSWER]) {
      assert.ok(!streamed.some(c => c.includes(text)), 'streamed: ' + text);
    }
  });

  for (const cli of ['codex', 'opencode', 'grok']) {
    it(`a ${cli} supervisor answers light chat with the clean answer`, { timeout: 90_000 }, async () => {
      kernel.setScript({ supervisorCli: { text: ANSWER, thought: THOUGHT, model: `stub-${cli}-9` } });
      const created = await kernel.api<any>('POST /api/sessions', { body: { title: `${cli} 主控`, workspacePath: kernel.workspace, supervisorAgentId: cli } });
      assert.equal(created.status, 201, JSON.stringify(created.body));
      const sessionId = created.body.session.session.id;
      const sent = await kernel.api<any>('POST /api/sessions/{id}/messages', { params: { id: sessionId }, body: { content: '你好' } });
      assert.equal(sent.status, 201);
      const done = await events.waitFor('MESSAGE_UPDATED', e => e.message.sessionId === sessionId && e.message.type === 'EXECUTION_FEEDBACK' &&
        e.message.streaming === false && e.message.timestamp >= sent.body.message.timestamp, 60_000);
      assert.equal(done.message.content, ANSWER, kernelLogTail(kernel));
      assert.ok(kernel.calls().some(c => c.event === 'reply' && c.format === cli), `the ${cli} stub answered`);
      // The streamed pieces are the answer too, never the CLI's raw events or its reasoning.
      const streamed = events.events.filter(e => e.type === 'MESSAGE_STREAM_DELTA' && e.messageId === done.message.id);
      assert.ok(streamed.length > 0, 'the answer was streamed');
      assert.equal(streamed.at(-1).content, ANSWER);
      assert.ok(streamed.every(e => !String(e.content).includes(THOUGHT) && !String(e.content).includes('"type"')));
    });
  }

  it('no event seen on the socket broke the schema', () => {
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});
