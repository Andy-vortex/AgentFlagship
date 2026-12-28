import assert from 'node:assert/strict';
import { realpathSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { describe, it, type TestContext } from 'node:test';
import { startFakeProvider, type FakeProvider } from '../src/fake-provider.js';
import { GOAL, startFlowKernel, task, until, type FlowKernel, type Script, type StubCall } from '../src/flow.js';
import { readJsonLines } from '../src/json-lines.mjs';
import { kernelFeatures } from '../src/kernel.js';
import { dbPath } from '../src/world-db.js';
import { detail, save, workers } from './schedule.js';

// From the moment a scheduled task falls due until the user in person says yes, the kernel calls only
// what it itself holds to reading (docs/kernel-contract/README.md "Scheduled tasks"). What a program may
// do is judged by the arguments it was started with, never by what its prompt asks of it. Slots are
// reached with the kernel's test clock, as in schedules.test.ts. No real CLI and no real service.
const skip = kernelFeatures().includes('world') ? false : 'AO_KERNEL_FEATURES does not list world';
const LIGHT = '你好，今天怎么样';
const STATUS = '刚才的任务完成了吗？';
const SENTENCES = [LIGHT, STATUS, GOAL] as const;
const ANSWER = '在的，今天一切正常，没有需要你马上处理的事，随时可以继续。';
const SCRIPT: Script = { plan: { tasks: [task('one', 'src/one.ts')] }, reply: { text: ANSWER }, supervisorCli: { text: ANSWER } };
const EXACT = ['--effort', 'low', '--output-format', 'stream-json', '--verbose', '--include-partial-messages', '--mcp-config'];

/**
 * The whole list of arguments Claude Code gets while nobody is there, without the prompt and what is chosen by the settings, the level of effort and the model: one
 * more or one less fails. `--setting-sources user` keeps out what the project's own files allow, and
 * `--no-session-persistence` leaves nothing another start could go on with.
 */
const HEAD = ['-p', '--effort', '--output-format', 'stream-json', '--verbose', '--include-partial-messages'];
const TAIL = ['--permission-mode', 'plan', '--disable-slash-commands', '--no-session-persistence', '--setting-sources', 'user', '--settings', '{"disableAllHooks":true}'];
const NO_SERVER = ['--strict-mcp-config', '--mcp-config', '{"mcpServers":{}}'], NO_MCP = ['--disallowedTools', 'mcp__*'];
const READS = [...HEAD, '--tools', 'Read,Grep,Glob', ...NO_SERVER, ...NO_MCP, ...TAIL];
const PLANS = [...HEAD, '--model', '--tools', '', ...NO_SERVER, ...TAIL, ...NO_MCP];
const listOf = (call: StubCall) => {
  const args = call.args as string[], effort = args.indexOf('--effort');
  assert.ok(effort === 1 || effort === 2, 'the prompt, if it is an argument, comes first');
  const rest = ['-p', ...args.slice(effort)];
  return rest.filter((_, i) => !['--effort', '--model'].includes(rest[i - 1]));
};

const promptLog = (root: string) => path.join(root, 'prompts.log');

/** A kernel whose stubs also record their whole arguments, in the folder that a restart keeps. */
function start(t: TestContext, options: Parameters<typeof startFlowKernel>[1] = {}): Promise<FlowKernel> {
  const env: Record<string, string> = { ...options.env as Record<string, string> };
  return startFlowKernel(t, { ...options, env, prepare: folders => { env.AF_STUB_PROMPT_LOG = promptLog(folders.root); } });
}

/**
 * Programs somebody was to answer or plan with, each with its whole arguments; the look for the version of a CLI has no
 * role. `kernel.calls()` keeps 80 characters of an argument: a path below the temporary folder of macOS is longer.
 */
function called(kernel: FlowKernel): StubCall[] {
  const whole = new Map(readJsonLines<StubCall>(promptLog(kernel.root)).filter(line => line.args).map(line => [line.callId, line.args]));
  return kernel.calls().filter(c => c.event === 'call' && c.role).map(call => {
    assert.ok(whole.has(call.callId), `the arguments of this call were not recorded: ${JSON.stringify(call)}`);
    return { ...call, args: whole.get(call.callId) };
  });
}

/** What lets this program write, run commands or reach a tool of an MCP server; empty when nothing does. */
function unenforced(call: StubCall): string[] {
  const args = call.args as string[];
  const after = (flag: string) => args[args.indexOf(flag) + 1];
  if (call.name !== 'claude') return [`${call.name} has no arguments that hold it to reading: ${JSON.stringify(args)}`];
  const tools = args.includes('--tools') ? after('--tools').split(',').filter(Boolean) : ['every tool'];
  return [
    ...tools.filter(tool => !['Read', 'Grep', 'Glob'].includes(tool)).map(tool => `may use ${tool}`),
    ...(args.includes('--strict-mcp-config') && after('--mcp-config') === '{"mcpServers":{}}' ? [] : ['is given MCP servers']),
    ...(args.includes('--disallowedTools') && after('--disallowedTools') === 'mcp__*' ? [] : ['may use the tools of an MCP server']),
    ...(args.includes('--permission-mode') && after('--permission-mode') === 'plan' ? [] : ['is not in plan mode']),
    ...(args.includes('--settings') && JSON.parse(after('--settings')).disableAllHooks === true ? [] : ['runs the hooks of the user']),
    ...(args.includes('--disable-slash-commands') ? [] : ['may use skills']),
  ];
}

async function open(kernel: FlowKernel, supervisor: string): Promise<string> {
  const made = await kernel.api<any>('POST /api/sessions', { body: { title: '定时', workspacePath: kernel.workspace, supervisorAgentId: supervisor } });
  assert.equal(made.status, 201, JSON.stringify(made.body));
  return made.body.session.session.id;
}

/** Sixty messages long ago: the next message folds them into the session's memory in the background. */
function talkedLong(kernel: FlowKernel, sessionId: string): void {
  const db = new DatabaseSync(dbPath(kernel.home));
  try {
    const add = db.prepare("INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, timestamp) VALUES (?, ?, 'user', '指挥官', 'USER_TEXT', ?, '[]', ?)");
    for (let i = 0; i < 60; i++) add.run(`msg_old_${i}`, sessionId, `第 ${i} 句以前说过的话，说的是第 ${i} 件事。`, 1_700_000_000_000 + i);
  } finally {
    db.close();
  }
}

/** Tasks that fall due on a kernel whose supervisor is `supervisor`, one session per sentence, and what became of them. */
async function due(t: TestContext, supervisorOf: (kernel: FlowKernel) => Promise<string>): Promise<{ kernel: FlowKernel; supervisor: string; sessions: string[]; schedules: any[] }> {
  const first = await start(t, { script: SCRIPT });
  const supervisor = await supervisorOf(first);
  const sessions: string[] = [], schedules: any[] = [];
  for (const content of SENTENCES) {
    const id = await open(first, supervisor);
    const made = await save(first, id, content);
    assert.equal(made.status, 201, JSON.stringify(made.body));
    // The tasks start up to three minutes after their slot, each at its own time.
    await first.api('PATCH /api/schedules/{id}', { params: { id: made.body.schedule.id }, body: { missedPolicy: 'latest_within_grace', graceMinutes: 30 } });
    sessions.push(id);
    schedules.push(made.body.schedule);
  }
  await first.stop();
  talkedLong(first, sessions[0]);
  const at = Math.max(...schedules.map(s => s.nextRunAt + s.spreadMs)) + 1_000;
  const kernel = await start(t, {
    reuse: { root: first.root, home: first.home, workspace: first.workspace },
    env: { AGENTHUB_SCHEDULE_TEST_CLOCK: `${Math.round(at - Date.now())},50` },
  });
  for (const id of sessions) await settled(kernel, id);
  return { kernel, supervisor, sessions, schedules };
}

/** The last answer or card of the session, once nothing is under way for its last sentence. */
const settled = (kernel: FlowKernel, id: string) => until(async () => {
  const { session, messages } = await detail(kernel, id);
  const last = messages.at(-1);
  return messages.some((m: any) => m.source) && session.planStatus !== 'PLANNING' && last.type !== 'USER_TEXT' && !last.streaming && last.content ? last : undefined;
}, 'the end of the turn', 120_000);

/** The user types the same sentences: everything is called as before there were scheduled tasks. */
async function typed(kernel: FlowKernel, supervisor: string): Promise<StubCall[][]> {
  const calls: StubCall[][] = [];
  for (const content of SENTENCES) {
    const id = await open(kernel, supervisor);
    const before = called(kernel).length;
    assert.equal((await kernel.api('POST /api/sessions/{id}/messages', { params: { id }, body: { content } })).status, 201);
    await until(async () => {
      const { session, messages } = await detail(kernel, id);
      return messages.length > 1 && !['PLANNING', 'IDLE'].includes(session.planStatus) || undefined;
    }, 'the end of the typed turn', 120_000);
    calls.push(called(kernel).slice(before));
  }
  return calls;
}

function onlyReads(kernel: FlowKernel): void {
  const loose = called(kernel).map(call => [call.name, unenforced(call)] as const).filter(([, why]) => why.length > 0);
  assert.deepEqual(loose, [], 'called while the user is away, and able to change something');
  assert.equal(workers(kernel), 0);
}

describe('a scheduled task that falls due while the user is away', { skip }, () => {
  it('with claude as supervisor calls it held to reading, for an answer, for a plan and for the memory', { timeout: 300_000 }, async t => {
    const { kernel, supervisor, sessions } = await due(t, async () => 'claude');
    onlyReads(kernel);
    const calls = called(kernel);
    assert.ok(calls.filter(c => (c.args as string[]).includes('Read,Grep,Glob')).length >= 3, 'two answers and the memory of the long conversation');
    const kinds = [...new Set(calls.map(c => JSON.stringify(listOf(c))))].map(k => JSON.parse(k) as string[]);
    assert.deepEqual(kinds.sort(), [READS, PLANS].sort(), 'answers and the memory, and plans: nothing else, and each exactly so');
    const [light, status, work] = await Promise.all(sessions.map(id => settled(kernel, id)));
    assert.deepEqual([light, status].map(m => [m.type, m.content]), [['EXECUTION_FEEDBACK', ANSWER], ['EXECUTION_FEEDBACK', ANSWER]]);
    assert.deepEqual([work.type, work.planPayload.status], ['PLAN_APPROVAL_CARD', 'PENDING']);

    const [said, asked, planned] = await typed(kernel, supervisor);
    for (const [content, [call, ...more]] of [[LIGHT, said], [STATUS, asked]] as const) {
      const args = call.args as string[];
      assert.deepEqual([args[0], args.slice(2, -1), more.length], ['-p', EXACT, 0], content);
      const own = path.join(kernel.home, '.agenthub', 'mcp', 'supervisor-mcp.json');
      assert.equal(realpathSync.native(args.at(-1)!), realpathSync.native(own), `${content}: the kernel's own MCP file`);
    }
    assert.ok(!planned.some(c => (c.args as string[]).includes('--disallowedTools')), 'nor is planning called any other way');
  });

  it('with codex as supervisor calls nothing for a sentence it would answer: a card waits, and only the user starts it', { timeout: 300_000 }, async t => {
    const { kernel, supervisor, sessions, schedules } = await due(t, async () => 'codex');
    onlyReads(kernel);
    assert.deepEqual(called(kernel).filter(c => c.name === 'codex'), []);
    for (const [i, content] of [LIGHT, STATUS].entries()) {
      const id = sessions[i];
      const card = await settled(kernel, id);
      const { messages, session } = await detail(kernel, id);
      const said = messages.find((m: any) => m.source);
      assert.deepEqual([card.type, card.planPayload.status, card.planPayload.originMessageId, card.planPayload.originalGoal, card.planPayload.proposedTasks],
        ['PLAN_APPROVAL_CARD', 'PENDING', said.id, content, []]);
      assert.deepEqual(card.planPayload.heldTurn, { reason: 'supervisor_not_read_only', trigger: 'scheduled', supervisorId: 'codex', supervisorName: card.senderName });
      assert.ok(card.content.includes(content) && card.content.includes('只读'), card.content);
      assert.equal(session.planStatus, 'AWAITING_TURN_START', 'no plan waits');
      // It keeps the next run away, as a plan that waits does.
      const busy = (await kernel.api<any>('POST /api/schedules/{id}/run', { params: { id: schedules[i].id } })).body.run;
      assert.deepEqual([busy.status, busy.reasonCode], ['skipped_busy', 'busy_pending_plan']);
      // Neither a typed yes nor a revision starts it.
      const { planId } = card.planPayload;
      const revised = await kernel.api<any>('POST /api/sessions/{id}/plan/revise', { params: { id }, body: { planId, messageId: card.id, feedback: '再想想' } });
      assert.equal(revised.status, 404, JSON.stringify(revised.body));
      const blind = await kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id }, body: { planId } });
      assert.equal(blind.status, 404, JSON.stringify(blind.body));
    }
    assert.deepEqual(called(kernel).filter(c => c.name === 'codex'), [], 'still nothing');

    // The click of the user, twice: it starts once, as a sentence the user typed.
    const id = sessions[0];
    const card = await settled(kernel, id);
    const start = () => kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id },
      body: { planId: card.planPayload.planId, messageId: card.id, revisionCount: 0 } });
    assert.deepEqual((await Promise.all([start(), start()])).map(a => a.status), [200, 200]);
    const answer = await until(async () => (await detail(kernel, id)).messages.find((m: any) => m.type === 'EXECUTION_FEEDBACK' && m.content === ANSWER && !m.streaming), 'the answer');
    assert.equal(answer.senderId, 'codex');
    assert.equal((await start()).status, 200);
    const asCodex = (calls: StubCall[]) => calls.filter(c => c.name === 'codex').map(c => (c.args as string[]).slice(0, -1));
    const exact = ['exec', '-c', 'model_reasoning_effort=low', '--skip-git-repo-check', '--cd'];
    assert.deepEqual(asCodex(called(kernel)).map(a => a.slice(0, 5)), [exact], 'once');
    assert.equal(workers(kernel), 0);

    // What the user types beside the other card is answered, and leaves the sentence waiting: still no plan.
    const other = await settled(kernel, sessions[1]);
    assert.equal((await kernel.api('POST /api/sessions/{id}/messages', { params: { id: sessions[1] }, body: { content: LIGHT } })).status, 201);
    await until(async () => (await detail(kernel, sessions[1])).messages.find((m: any) => m.content === ANSWER && !m.streaming), 'the answer beside the card');
    await until(async () => (await detail(kernel, sessions[1])).session.planStatus === 'AWAITING_TURN_START' || undefined, 'the state after the answer');

    // It is put away; nothing is called for it.
    const gone = await kernel.api<any>('POST /api/sessions/{id}/plan/cancel', { params: { id: sessions[1] }, body: { planId: other.planPayload.planId, messageId: other.id } });
    assert.equal(gone.status, 200, JSON.stringify(gone.body));
    assert.equal((await detail(kernel, sessions[1])).session.planStatus, 'IDLE');
    const late = await kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessions[1] }, body: { planId: other.planPayload.planId, messageId: other.id, revisionCount: 0 } });
    assert.equal(late.status, 404, JSON.stringify(late.body));

    const [said, asked] = await typed(kernel, supervisor);
    assert.deepEqual([asCodex(said), asCodex(asked)].map(list => list.map(a => a.slice(0, 5))), [[exact], [exact]]);
  });

  it('the member says that a sentence waits as long as its card does, however the card goes', { timeout: 300_000 }, async t => {
    let kernel = await start(t, { script: SCRIPT });
    const codex = async () => (await kernel.api<any>('GET /api/agents')).body.agents.find((a: any) => a.id === 'codex').status;
    const held = async () => {
      const id = await open(kernel, 'codex');
      const { schedule } = (await save(kernel, id, LIGHT)).body;
      const { run } = (await kernel.api<any>('POST /api/schedules/{id}/run', { params: { id: schedule.id } })).body;
      assert.equal(run.status, 'posted', JSON.stringify(run));
      const card = await settled(kernel, id);
      assert.deepEqual([card.planPayload.status, card.planPayload.heldTurn.trigger], ['PENDING', 'manual']);
      assert.ok(card.content.startsWith('你点了“立即运行”') && !card.content.includes('到点了'), card.content);
      assert.equal(await codex(), 'AWAITING_TURN_START');
      return { id, card };
    };
    const lead = async (id: string, supervisorAgentId: string) =>
      assert.equal((await kernel.api('PATCH /api/sessions/{id}', { params: { id }, body: { supervisorAgentId } })).status, 200);
    const putAway = async (id: string, card: any) =>
      assert.equal((await kernel.api('POST /api/sessions/{id}/plan/cancel', { params: { id }, body: { planId: card.planPayload.planId, messageId: card.id } })).status, 200);
    const remove = async (id: string) => assert.equal((await kernel.api('DELETE /api/sessions/{id}', { params: { id } })).status, 200);

    // Two conversations: he waits until neither has a card of his.
    const [one, two] = [await held(), await held()];
    await putAway(one.id, one.card);
    assert.equal(await codex(), 'AWAITING_TURN_START', 'the other card');
    await remove(two.id);
    assert.equal(await codex(), 'IDLE', 'deleted');

    const passed = await held();
    await lead(passed.id, 'claude');
    assert.equal(await codex(), 'AWAITING_TURN_START', 'the card still names him');
    await putAway(passed.id, passed.card);
    assert.equal(await codex(), 'IDLE', 'put away under another supervisor');

    const started = await held();
    await lead(started.id, 'claude');
    const { planId } = started.card.planPayload;
    assert.equal((await kernel.api('POST /api/sessions/{id}/plan/approve', { params: { id: started.id }, body: { planId, messageId: started.card.id, revisionCount: 0 } })).status, 200);
    assert.equal(await codex(), 'IDLE', 'started: the one who leads now is asked');
    await until(async () => (await detail(kernel, started.id)).messages.find((m: any) => m.content === ANSWER && m.senderId === 'claude' && !m.streaming), 'the answer');
    assert.deepEqual(called(kernel).filter(c => c.name === 'codex'), []);

    // After a restart the conversation still says it, the member does not, and putting it away goes as before.
    const kept = await held();
    await kernel.stop();
    kernel = await start(t, { reuse: { root: kernel.root, home: kernel.home, workspace: kernel.workspace } });
    assert.deepEqual([(await detail(kernel, kept.id)).session.planStatus, await codex()], ['AWAITING_TURN_START', 'IDLE']);
    await putAway(kept.id, kept.card);
    assert.deepEqual([(await detail(kernel, kept.id)).session.planStatus, await codex()], ['IDLE', 'IDLE']);
    assert.deepEqual(called(kernel).filter(c => c.name === 'codex'), []);
  });

  it('a sentence that was started and cut off by the death of the kernel says so, and is not started again', { timeout: 300_000 }, async t => {
    // An answer that takes longer than this test; it dies with the kernel.
    let kernel = await start(t, { script: { ...SCRIPT, supervisorCli: { text: ANSWER, delayMs: 600_000 } } });
    const asked = () => called(kernel).filter(c => c.name === 'codex').length;
    for (const when of ['at once', 'while it is answered']) {
      const id = await open(kernel, 'codex');
      const { schedule } = (await save(kernel, id, LIGHT)).body;
      assert.equal((await kernel.api<any>('POST /api/schedules/{id}/run', { params: { id: schedule.id } })).body.run.status, 'posted');
      const card = await settled(kernel, id);
      // The run cannot tell it: it goes with its task.
      assert.equal((await kernel.api('DELETE /api/schedules/{id}', { params: { id: schedule.id } })).status, 200);
      const before = asked();
      const yes = { planId: card.planPayload.planId, messageId: card.id, revisionCount: 0 };
      assert.equal((await kernel.api('POST /api/sessions/{id}/plan/approve', { params: { id }, body: yes })).status, 200);
      if (when !== 'at once') await until(() => asked() > before || undefined, 'the call');
      process.kill(kernel.pid, 'SIGKILL');
      await kernel.exited;
      const calls = asked();
      const again = async () => { kernel = await start(t, { script: SCRIPT, reuse: { root: kernel.root, home: kernel.home, workspace: kernel.workspace } }); };
      const told = async () => (await detail(kernel, id)).messages.filter((m: any) => m.type === 'SYSTEM_EVENT').map((m: any) => m.content);
      await again();
      const { session, messages } = await detail(kernel, id);
      assert.equal(messages.find((m: any) => m.id === card.id).planPayload.status, 'APPROVED', when);
      const [note, ...more] = await told();
      assert.ok(note?.includes(`> ${LIGHT}`) && note.includes('没有做完') && note.includes('重新发一次'), `${when}: ${JSON.stringify(messages)}`);
      assert.deepEqual([session.planStatus, more, messages.at(-1).content], ['IDLE', [], note], when);
      // A click on the old card begins nothing, nor does another start, which has nothing more to tell.
      assert.equal((await kernel.api('POST /api/sessions/{id}/plan/approve', { params: { id }, body: yes })).status, 200);
      await kernel.stop();
      await again();
      assert.deepEqual([await told(), asked()], [[note], calls], when);
      // What the note says to do.
      assert.equal((await kernel.api('POST /api/sessions/{id}/messages', { params: { id }, body: { content: LIGHT } })).status, 201);
      // Below the note: what the call that was cut off had written stands above it.
      await until(async () => {
        const now = (await detail(kernel, id)).messages;
        return now.slice(now.findIndex((m: any) => m.content === note)).find((m: any) => m.content === ANSWER && !m.streaming);
      }, 'the answer');
      assert.equal(asked(), calls + 1, when);
      kernel.setScript({ ...SCRIPT, supervisorCli: { text: ANSWER, delayMs: 600_000 } });
    }
  });

  it('with an API model as supervisor asks it without any tool', { timeout: 300_000 }, async t => {
    let provider: FakeProvider | undefined;
    const { kernel, supervisor, sessions } = await due(t, async first => {
      provider = await startFakeProvider(t, { chat: { text: ANSWER } });
      const made = await first.api<any>('POST /api/providers', { body: { name: 'P', type: 'openai-compatible', baseUrl: provider.baseUrl, apiKey: 'sk-stub-not-a-real-key', models: ['stub-model'], selectedModel: 'stub-model' } });
      const member = await first.api<any>('POST /api/custom-agents', { body: { name: 'apix', displayName: 'API X', providerId: made.body.provider.id, modelId: 'stub-model', roleTag: '主控' } });
      assert.equal(member.status, 200, JSON.stringify(member.body));
      return member.body.customAgent.id;
    });
    onlyReads(kernel);
    const bodies = () => provider!.chatRequests.map(r => r.body);
    assert.ok(bodies().length >= 2, 'it was asked');
    assert.deepEqual(bodies().filter(b => ['tools', 'functions', 'tool_choice'].some(key => key in b)), []);
    const [light, status, work] = await Promise.all(sessions.map(id => settled(kernel, id)));
    assert.deepEqual([light.content, status.content, work.type, work.planPayload.status], [ANSWER, ANSWER, 'PLAN_APPROVAL_CARD', 'PENDING']);
    const before = bodies().length;
    await typed(kernel, supervisor);
    assert.ok(bodies().length >= before + 2);
  });
});
