import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startFakeProvider } from '../src/fake-provider.js';
import { GOAL, approveNextPlan, policyFor, seenOn, startFlowKernel, task, TEST_SCRIPT, until, waitForDelivery, WORKING_REASONS,
  type FlowKernel, type PlanTask, type WorkerRule } from '../src/flow.js';
import type { EventSocket } from '../src/kernel.js';
import { startMcp } from '../src/mcp.js';
import { importFolder } from './local.js';

// A Claude member that reaches its account's limit and still exits 0 leaves a delivery that may be half of it.
// Whatever way it would reach the user's branch or folder, the user reads that first and it is their click that
// lets it in; the click does let it in, as the work was paid for. The members and the reviewer are stubs.

const SAID = "You've hit your session limit · resets 3:45pm";
const event = (e: object) => JSON.stringify(e);
const START = event({ type: 'system', subtype: 'init', model: 'stub-model', session_id: 's' });
const CUT = [START, event({ type: 'result', subtype: 'success', is_error: true, api_error_status: 429, result: SAID })];
const FINE = [START, event({ type: 'result', subtype: 'success', is_error: false, result: '写完了' })];
/** All of what the user has to be told. */
const told = (text: unknown) => ['交付可能不完整', 'Claude 的用量到了上限', SAID, '先看过改动再决定', '接着做'].every(part => String(text).includes(part));

interface Preview { runId: string; revision: number; expectedSha: string; reason: string; unfinished?: string; actions: string[]; writeBack?: { state: string }; continues?: { tasks: string[]; shown: string } }

describe('a delivery cut off by the usage limit of its account', () => {
  for (const kind of ['git', 'local'] as const) describe(kind === 'git' ? 'in a git project' : 'in a local folder', () => {
    let kernel: FlowKernel;
    let events: EventSocket<any>;
    let folder: string;
    let supervisor: string;
    let tasks: PlanTask[] = [];
    let verdicts: Array<'PASS' | 'NEEDS_REWORK'> = [];
    let reviews: Array<{ untrustedWorkerSummaries: Array<{ taskId: string; note: string }> }> = [];
    const cleanups: Array<() => unknown> = [];
    const t = { after: (fn: () => unknown) => { cleanups.push(fn); } };

    before(async () => {
      // The supervisor is an API model, so `claude` is free to be a member.
      const provider = await startFakeProvider(t);
      provider.setChat({ get text() {
        const asked = String(provider.chatRequests.at(-1)?.body.messages?.at(-1)?.content);
        let review: any;
        try { review = JSON.parse(asked); } catch { /* it asks for a plan */ }
        if (!review?.candidateSha) return JSON.stringify({ planMarkdown: '## 方案', proposedTasks: tasks });
        reviews.push(review);
        const verdict = verdicts.shift() ?? 'PASS';
        return JSON.stringify({ verdict, candidateSha: review.candidateSha, reasons: review.acceptanceCriteria.map((c: any) =>
          ({ message: verdict === 'PASS' ? '满足' : '不满足', evidenceIds: ['diff', ...review.requiredEvidenceIds], taskIds: c.taskIds, criterionIds: [c.id] })) });
      } });
      kernel = await startFlowKernel(t);
      events = await kernel.ws<any>();
      folder = kernel.workspace;
      if (kind === 'local') {
        const made = path.join(kernel.root, '我的 资料');
        mkdirSync(made);
        folder = realpathSync.native(made);
        writeFileSync(path.join(folder, 'package.json'), JSON.stringify({ name: 'local', private: true, scripts: { test: TEST_SCRIPT } }));
        await importFolder({ kernel, events, folder });
      }
      assert.equal((await kernel.api('PUT /api/routing-policy', { body: policyFor(folder) })).status, 200);
      const provided = await kernel.api<any>('POST /api/providers', { body: { name: '接口', type: 'openai-compatible', baseUrl: provider.baseUrl,
        apiKey: 'sk-stub-not-a-real-key', models: ['stub-model'], selectedModel: 'stub-model' } });
      assert.equal(provided.status, 200, JSON.stringify(provided.body));
      const agent = await kernel.api<any>('POST /api/custom-agents', { body: { name: 'api-supervisor', displayName: '接口主控',
        providerId: provided.body.provider.id, modelId: 'stub-model' } });
      assert.equal(agent.status, 200, JSON.stringify(agent.body));
      supervisor = agent.body.customAgent.id;
      // The first run stops before the unknown `test` command.
      const session = await open();
      works({ 'seed.txt': { write: { 'seed.txt': 'seed\n' } } }, 'codex');
      const run = await approveNextPlan(kernel, events, session);
      await waitForDelivery(kernel, session, run, ['CHECK_PERMISSION']);
      const asked = (await kernel.api<any>('GET /api/workspace-commands', { query: { workspacePath: folder } })).body.requests.find((r: any) => r.status === 'pending');
      assert.equal((await kernel.api('POST /api/workspace-commands/{id}/decision', { params: { id: asked.id }, body: { decision: 'approve', contentHash: asked.contentHash } })).status, 200);
    });
    after(async () => { for (const fn of cleanups.reverse()) await fn(); });

    const open = async (requirePlanApproval = true): Promise<string> => (await kernel.api<any>('POST /api/sessions', { body:
      { workspacePath: folder, supervisorAgentId: supervisor, requirePlanApproval } })).body.session.session.id;
    /** The next plan, one task for each file, and what its member does. */
    const works = (files: Record<string, Omit<WorkerRule, 'match'>>, agentId = 'claude') => {
      reviews = [];
      tasks = Object.keys(files).map(file => task(path.parse(file).name, file, { agentId }));
      kernel.setScript({ workers: Object.entries(files).map(([file, rule]) => ({ match: '任务标题: 写入 ' + file, ...rule })) });
    };
    const half = (file: string) => ({ write: { [file]: 'half\n' }, lines: CUT, exit: 0 });
    const ended = (session: string, run: string) => waitForDelivery(kernel, session, run, d => !WORKING_REASONS.includes(d.reason));
    const entry = async (session: string, run: string): Promise<Preview | undefined> =>
      ((await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: session } })).body as Preview[]).find(p => p.runId === run);
    const messages = async (session: string): Promise<string[]> => ((await kernel.api<any>('GET /api/sessions/{id}', { params: { id: session } }))
      .body.session.messages as any[]).filter(m => m.type === 'EXECUTION_FEEDBACK').map(m => m.content);
    const click = (session: string, seen: Preview, action: string, decisions?: Array<{ path: string; choice: 'useMember' | 'keepMine'; seen?: string }>) =>
      kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: session, runId: seen.runId },
        body: {
          action, revision: seen.revision, expectedSha: seen.expectedSha, idempotencyKey: action + seen.runId + seen.revision,
          ...seenOn(seen, action), ...(decisions ? { decisions } : {}),
        } });
    /** How often a member was started for `file`. */
    const starts = (file: string) => kernel.calls().filter(c => c.event === 'worker' && c.match === '任务标题: 写入 ' + file).length;
    const landed = (file: string) => existsSync(path.join(folder, file)) ? readFileSync(path.join(folder, file), 'utf8').replace('\r\n', '\n') : null;

    /** The run waits, nothing is in the user's place, and all that the user reads there says why. */
    async function waits(session: string, run: string, file: string, member = '已回传，可能没做完'): Promise<Preview> {
      const delivery = await ended(session, run);
      assert.equal(landed(file), null, 'it was let in without the user: ' + JSON.stringify(delivery));
      assert.equal(delivery.reason, 'AWAITING_MERGE', JSON.stringify(delivery));
      assert.deepEqual(delivery.unfinished, [path.parse(file).name]);
      assert.ok(!JSON.stringify(delivery).includes(SAID), 'the receipt may be kept offline and quotes no output');
      const last = (await messages(session)).at(-1);
      assert.ok(told(last) && last?.includes(member), last);
      const seen = await entry(session, run);
      assert.ok(seen, 'it is not in the recovery list');
      assert.ok(seen.actions.includes('publish'), JSON.stringify(seen));
      assert.ok(told(seen.reason) && told(seen.unfinished), JSON.stringify(seen));
      assert.ok(seen.actions.includes('resume') && seen.continues?.tasks.includes(path.parse(file).name), 'it can be gone on with: ' + JSON.stringify(seen));
      return seen;
    }
    async function letIn(session: string, seen: Preview, file: string, action = 'publish') {
      let decisions: Array<{ path: string; choice: 'useMember' | 'keepMine'; seen?: string }> | undefined;
      if (action === 'overwrite') {
        const viewed = await kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}/conflict-content',
          { params: { id: session, runId: seen.runId }, body: { path: file } });
        assert.equal(viewed.status, 200, JSON.stringify(viewed.body));
        decisions = [{ path: file, choice: 'useMember', seen: viewed.body.seen }];
      }
      const answer = await click(session, seen, action, decisions);
      assert.equal(answer.status, 200, JSON.stringify(answer.body));
      await waitForDelivery(kernel, session, seen.runId, ['MERGED']);
      assert.equal(landed(file), 'half\n', 'the click lets it in');
      assert.match((await messages(session)).at(-1) ?? '', /可能没做完/);
    }

    it('an approved plan stops for the user\'s click, which lets it in', { timeout: 300_000 }, async () => {
      const session = await open();
      works({ 'half.txt': half('half.txt') });
      const run = await approveNextPlan(kernel, events, session);
      const seen = await waits(session, run, 'half.txt');
      assert.match((await messages(session)).at(-1) ?? '', kind === 'git' ? /没有合入.*“合入候选提交”/ : /没有写回你的文件夹.*“写回文件夹”/);
      const notes = reviews.map(r => r.untrustedWorkerSummaries);
      assert.equal(notes.length, 1);
      assert.deepEqual(notes[0].map(n => n.taskId), ['half']);
      assert.ok(notes[0][0].note.includes('可能不完整') && !notes[0][0].note.includes(SAID), 'the reviewer is told, in our words: ' + notes[0][0].note);
      await letIn(session, seen, 'half.txt');
    });

    it('a plan that needs no approval stops too', { timeout: 300_000 }, async () => {
      const session = await open(false);
      works({ 'auto.txt': half('auto.txt') });
      await kernel.api('POST /api/sessions/{id}/messages', { params: { id: session }, body: { content: GOAL } });
      const run = await until(async () => ((await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: session }, headers: { 'X-Delivery-View': '1' } }))
        .body.deliveries as any[] | undefined)?.[0]?.runId as string | undefined, 'the run');
      await letIn(session, await waits(session, run, 'auto.txt'), 'auto.txt');
    });

    it('a member that came to its end goes in by itself as before', { timeout: 300_000 }, async () => {
      const session = await open();
      works({ 'whole.txt': { write: { 'whole.txt': 'half\n' }, lines: FINE, exit: 0 } });
      const run = await approveNextPlan(kernel, events, session);
      assert.equal((await ended(session, run)).reason, 'MERGED');
      assert.equal(landed('whole.txt'), 'half\n');
      assert.deepEqual(reviews.map(r => r.untrustedWorkerSummaries), [[]]);
    });

    it('one that the review sent back is not started again until the user says so, and then goes on from what is there', { timeout: 300_000 }, async () => {
      const session = await open();
      works({ 'again.txt': { attempts: [half('again.txt'), { write: { 'again.txt': 'all of it\n' }, lines: FINE, exit: 0 }] } });
      verdicts = ['NEEDS_REWORK'];
      const run = await approveNextPlan(kernel, events, session);
      const delivery = await ended(session, run);
      assert.deepEqual([delivery.reason, delivery.unfinished, landed('again.txt')], ['REWORK', ['again'], null], JSON.stringify(delivery));
      const sent = (await messages(session)).at(-1) ?? '';
      assert.ok(told(sent) && /软件没有自动重做/.test(sent) && /“续做”/.test(sent), sent);
      // Its run is over: nothing of it is left that could start a member. One start, one review, all of it before the click.
      assert.deepEqual([starts('again.txt'), reviews.length], [1, 1]);
      const seen = await entry(session, run);
      assert.ok(seen, 'it is not in the recovery list');
      assert.ok(seen.actions.includes('resume') && !seen.actions.includes('publish') && told(seen.unfinished) && told(seen.reason), JSON.stringify(seen));
      assert.deepEqual([seen.continues?.tasks, starts('again.txt')], [['again'], 1], 'looking at it starts nobody');

      const answer = await click(session, seen, 'resume');
      assert.equal(answer.status, 200, JSON.stringify(answer.body));
      const whole = await waitForDelivery(kernel, session, run, ['AWAITING_MERGE']);
      assert.deepEqual([whole.unfinished, landed('again.txt'), starts('again.txt')], [undefined, null, 2], 'the merge is a click of its own');
      const last = (await messages(session)).at(-1) ?? '';
      assert.match(last, /你点了“续做”后又启动过它/);
      assert.doesNotMatch(last, /可能没做完/);
      assert.deepEqual(reviews.map(r => r.untrustedWorkerSummaries.length), [1, 0]);
      const ready = await entry(session, run);
      assert.ok(ready, 'it is not in the recovery list any more');
      assert.ok(ready.actions.includes('publish') && !ready.continues, JSON.stringify(ready));
      assert.equal((await click(session, ready, 'publish')).status, 200);
      await waitForDelivery(kernel, session, run, ['MERGED']);
      assert.equal(landed('again.txt'), 'all of it\n');
    });

    it('a click while the account is still at its limit starts one member once and loses nothing', { timeout: 300_000 }, async () => {
      const session = await open();
      works({ 'still.txt': { attempts: [half('still.txt'), { lines: CUT, exit: 1 }, { lines: CUT, exit: 0 }] } });
      const run = await approveNextPlan(kernel, events, session);
      let seen = await waits(session, run, 'still.txt');
      for (const count of [2, 3]) {
        const said = (await messages(session)).length;
        const answer = await click(session, seen, 'resume');
        assert.equal(answer.status, 200, JSON.stringify(answer.body));
        await until(async () => (await messages(session)).length > said, 'the end of it', 120_000);
        // The line of the member tells of this last go; what stands is the delivery before it.
        seen = await waits(session, run, 'still.txt', '软件不会为此自动重试');
        assert.match((await messages(session)).at(-1) ?? '', /续做没有做成.*那份交付原样还在/);
        assert.equal(starts('still.txt'), count);
      }
      await letIn(session, seen, 'still.txt');
    });

    it('a go that the review sends back is one start and one review, and what was there can still be let in', { timeout: 300_000 }, async () => {
      const session = await open();
      works({ 'back.txt': { attempts: [half('back.txt')], write: { 'back.txt': 'other\n' }, lines: FINE, exit: 0 } });
      verdicts = ['PASS', ...Array<'NEEDS_REWORK'>(8).fill('NEEDS_REWORK')];
      const run = await approveNextPlan(kernel, events, session);
      const before = await waits(session, run, 'back.txt');
      const said = (await messages(session)).length;
      const answer = await click(session, before, 'resume');
      assert.equal(answer.status, 200, JSON.stringify(answer.body));
      await until(async () => (await messages(session)).length > said, 'the end of it', 240_000);
      assert.deepEqual([starts('back.txt'), reviews.length], [2, 2], 'one click, one start, one review');
      const last = (await messages(session)).at(-1) ?? '';
      assert.match(last, /续做没有做成/);
      assert.match(last, /不满足/, 'the user reads what the review said: ' + last);
      const seen = await waits(session, run, 'back.txt', '已回传');
      assert.deepEqual([seen.expectedSha, seen.actions], [before.expectedSha, before.actions]);
      verdicts = [];
      await letIn(session, seen, 'back.txt');
    });

    it('a go that is cut short once more leaves what was there, and its own half where the user is told', { timeout: 300_000 }, async () => {
      const session = await open();
      works({ 'more.txt': { attempts: [half('more.txt'), { write: { 'more.txt': 'more of it\n' }, lines: CUT, exit: 0 }] } });
      const run = await approveNextPlan(kernel, events, session);
      const before = await waits(session, run, 'more.txt');
      const said = (await messages(session)).length;
      const answer = await click(session, before, 'resume');
      assert.equal(answer.status, 200, JSON.stringify(answer.body));
      await until(async () => (await messages(session)).length > said, 'the end of it', 120_000);
      const seen = await waits(session, run, 'more.txt');
      assert.deepEqual([starts('more.txt'), reviews.length, seen.expectedSha], [2, 1, before.expectedSha], 'nobody reviews another half');
      const last = (await messages(session)).at(-1) ?? '';
      const [, copy, branch] = /没做成的续做留下的改动没有算进这份交付，在这些地方：(?:内部副本 `([^`]+)` 的)?分支 `([^`]+)`/.exec(last) ?? [];
      assert.ok(branch && !!copy === (kind === 'local') && seen.reason.includes(branch), last + seen.reason);
      const kept = execFileSync('git', ['show', `${branch}:more.txt`], { cwd: copy ?? folder, encoding: 'utf8', windowsHide: true });
      assert.equal(kept, 'more of it\n');
      await letIn(session, seen, 'more.txt');
    });

    it('when the tries are used up nobody is told to go on, and what was there can still be let in', { timeout: 300_000 }, async () => {
      const session = await open();
      works({ 'spent.txt': { attempts: [half('spent.txt')], lines: ['x'], exit: 1 } });
      const run = await approveNextPlan(kernel, events, session);
      let seen: Preview | undefined = await waits(session, run, 'spent.txt');
      for (const count of [2, 3, 4]) {
        const said = (await messages(session)).length;
        const answer = await click(session, seen!, 'resume');
        assert.equal(answer.status, 200, JSON.stringify(answer.body));
        await until(async () => (await messages(session)).length > said, 'the end of it', 120_000);
        assert.equal(starts('spent.txt'), count);
        seen = await entry(session, run);
        const last = (await messages(session)).at(-1) ?? '';
        assert.deepEqual([/点“续做”/.test(last), seen?.actions.includes('resume')], [count < 4, count < 4], last + JSON.stringify(seen));
      }
      assert.ok(seen && !seen.continues && !/点“续做”|接着做/.test(seen.reason) && seen.unfinished?.includes('先看过改动再决定'), JSON.stringify(seen));
      assert.doesNotMatch((await messages(session)).at(-1) ?? '', /接着做/);
      await letIn(session, seen, 'spent.txt');
    });

    it('a run that was continued tells it at the click', { timeout: 300_000 }, async () => {
      const session = await open();
      works({ 'kept.txt': half('kept.txt'), 'other.txt': { exit: 1, lines: ['x'] } });
      const run = await approveNextPlan(kernel, events, session);
      await ended(session, run);
      // Its end is stored a moment before the run is let go, and an interrupted one is listed from then on.
      const broken = await until(() => entry(session, run), 'the interrupted run in the recovery list');
      assert.ok(broken.actions.includes('resume'), JSON.stringify(broken));
      kernel.setScript({ workers: [{ match: '任务标题: 写入 other.txt', write: { 'other.txt': 'other\n' }, lines: FINE }] });
      assert.equal((await click(session, broken, 'resume')).status, 200);
      await waitForDelivery(kernel, session, run, ['AWAITING_MERGE']);
      await letIn(session, await waits(session, run, 'kept.txt'), 'kept.txt');
    });

    if (kind === 'local') it('a conflict does not take the words away', { timeout: 300_000 }, async () => {
      const session = await open();
      works({ 'both.txt': half('both.txt') });
      const run = await approveNextPlan(kernel, events, session);
      await waits(session, run, 'both.txt');
      writeFileSync(path.join(folder, 'both.txt'), '用户写的\n');
      const refused = await click(session, (await entry(session, run))!, 'publish');
      assert.deepEqual([refused.status, refused.body.code], [409, 'WRITEBACK_CONFLICT']);
      assert.equal(landed('both.txt'), '用户写的\n');
      const seen = await entry(session, run);
      assert.ok(seen, 'it is not in the recovery list any more');
      assert.equal(seen.writeBack?.state, 'conflict');
      assert.ok(seen.actions.includes('overwrite') && told(seen.unfinished) && told(seen.reason), JSON.stringify(seen));
      await letIn(session, seen, 'both.txt', 'overwrite');
    });

    // Whatever the review of such a run comes to (today the kernel refuses its evidence, also of whole work): nobody lets it in.
    if (kind === 'git') it('a member asked by name, and the MCP tool, keep it on its branch and say it', { timeout: 300_000 }, async () => {
      const known = kernel.git('rev-parse', 'HEAD');
      const created = await kernel.api<any>('POST /api/sessions', { body: { workspacePath: folder, supervisorAgentId: supervisor, requirePlanApproval: false } });
      const session = created.body.session.session.id;
      const saysIt = (count: number) => until(async () => {
        const all = await messages(session);
        return all.length >= count ? all.at(-1) : undefined;
      }, 'the message of the run', 120_000);
      kernel.setScript({ workers: [{ write: { 'named.txt': 'half\n' }, lines: CUT, exit: 0 }] });
      const sent = await kernel.api<any>('POST /api/sessions/{id}/messages', { params: { id: session }, body: { content: '@claude 在工作区根目录创建 named.txt，内容为一行文字。' } });
      assert.equal(sent.status, 201, JSON.stringify(sent.body));
      const named = await saysIt(1);
      assert.ok(told(named), named);

      const item = (await kernel.api<any>('GET /api/sessions/{id}/plugins', { params: { id: session } })).body.items.find((i: any) => i.id === 'mcp:dispatch_worker');
      assert.equal((await kernel.api('PATCH /api/sessions/{id}/plugins', { params: { id: session }, body: { id: item.id, enabled: true, revision: item.revision, confirmed: true } })).status, 200);
      const mcp = startMcp(kernel);
      t.after(() => mcp.kill());
      await mcp.request('initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'kernel-conformance', version: '1' } });
      kernel.setScript({ workers: [{ write: { 'tool.txt': 'half\n' }, lines: CUT, exit: 0 }] });
      const answer = await mcp.call('dispatch_worker', { session_id: session, agent_id: 'claude', task_title: '写入 tool.txt', execution_spec: '在工作区根目录创建 tool.txt，内容为一行文字。', target_files: ['tool.txt'] });
      assert.equal(answer.isError, false, answer.text);
      const tool = await saysIt(2);
      assert.ok(told(tool), tool);
      assert.deepEqual([kernel.git('rev-parse', 'HEAD'), landed('named.txt'), landed('tool.txt')], [known, null, null]);
    });
  });
});
