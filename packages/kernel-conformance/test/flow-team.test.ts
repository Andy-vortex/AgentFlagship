import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { startFakeProvider } from '../src/fake-provider.js';
import { policyFor, requestPlan, startFlowKernel, task, until, WORKER, type FlowKernel, type Script } from '../src/flow.js';
import { type EventSocket } from '../src/kernel.js';

// Team templates on a pending plan, through HTTP and WebSocket only (moved from the TypeScript
// kernel's team unit tests): the built-in presets round-trip without project data, nothing is
// recommended without project evidence, a malformed or capability-expanding template is refused
// with a reason, a missing role, an unavailable member, self-review, an unapproved check and a
// stale preview block the approval, and one approval with a team choice runs both members, keeps
// the project's verification and survives a restart.
//
// In this file gemini runs the scripted stub as codex does (a second scripted worker), and aider
// is not installed (its stub is removed), so it is an unavailable member.

const tasks = [
  task('code', 'src/code.ts'),
  task('guide', 'docs/guide.md', { role: 'docs' }),
];
const script: Script = {
  plan: { markdown: '## 双成员开发', tasks },
  workers: [
    { match: '[执行单] code ', write: { 'src/code.ts': 'export const code = 1;\n' } },
    { match: '[执行单] guide ', write: { 'docs/guide.md': '# guide\n' } },
    { match: '[执行单] warmup ', write: { 'src/warmup.ts': 'export const warmup = 1;\n' } },
  ],
};
const BUILD_SCRIPT = 'node -e "process.exit(0)"';

type Template = { schema: string; name: string; mode: string; members: Array<{ id: string; roles: string[] }>; routing: string;
  acceptance: { independent: boolean; checks: string[] } };
const template = (members: Template['members'], extra: Partial<Template> = {}): Template => ({
  schema: 'agentflagship-team-v1', name: '契约小队', mode: members.length > 1 ? 'parallel' : 'solo', members, routing: 'by-role',
  acceptance: { independent: true, checks: ['test', 'build'] }, ...extra,
});
const pairTeam = template([{ id: WORKER, roles: ['implement'] }, { id: 'gemini', roles: ['docs'] }]);

describe('team templates on a pending plan', () => {
  let kernel: FlowKernel;
  let events: EventSocket<any>;
  let sessionId: string;
  let planId = '';
  let messageId = '';
  const cleanups: Array<() => unknown> = [];
  const t = { after: (fn: () => unknown) => { cleanups.push(fn); } };
  const policy = (patch: Record<string, unknown> = {}) => ({ ...policyFor(kernel.workspace),
    approvedVerificationChecksByWorkspace: { [kernel.workspace]: ['test', 'build'] }, workerConcurrency: 3, ...patch });
  const setPolicy = async (patch: Record<string, unknown> = {}) =>
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policy(patch) })).status, 200);
  before(async () => {
    kernel = await startFlowKernel(t, {
      script,
      prepare({ bin, workspace }) {
        // gemini: the same scripted stub as codex; aider: not installed.
        const win = process.platform === 'win32';
        const stub = (name: string) => win ? path.join(bin, 'node_modules', 'af-stubs', name + '.mjs') : path.join(bin, name);
        writeFileSync(stub('gemini'), readFileSync(stub(WORKER)));
        rmSync(win ? path.join(bin, 'aider.cmd') : path.join(bin, 'aider'));
        // The project has a `build` script besides `test`, so both checks can be approved.
        const file = path.join(workspace, 'package.json');
        const pkg = JSON.parse(readFileSync(file, 'utf8'));
        pkg.scripts.build = BUILD_SCRIPT;
        writeFileSync(file, JSON.stringify(pkg, null, 2) + '\n');
        execFileSync('git', ['commit', '-qam', 'build script'], { cwd: workspace, stdio: 'ignore' });
      },
    });
    events = await kernel.ws<any>();
    sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    await setPolicy();
    const card = await requestPlan(kernel, events, sessionId);
    planId = card.message.planPayload.planId;
    messageId = card.message.id;
  });
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  const catalog = () => kernel.api<any>('GET /api/sessions/{id}/plan/{planId}/teams', { params: { id: sessionId, planId } });
  const preview = (body: unknown) => kernel.api<any>('POST /api/sessions/{id}/plan/{planId}/teams', { params: { id: sessionId, planId }, body });
  const approve = (body: Record<string, unknown>) => kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId }, body });
  const deliveries = async (): Promise<Array<Record<string, unknown>>> =>
    (await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId }, headers: { 'X-Delivery-View': '1' } })).body.deliveries;
  const workerCalls = () => kernel.calls().filter(c => c.event === 'worker');

  it('the built-in presets round-trip without project paths, history or credentials, and preview with every task assigned', async () => {
    await setPolicy({ approvedVerificationChecksByWorkspace: { [kernel.workspace]: ['test', 'typecheck', 'build'] } });
    const listed = await catalog();
    assert.equal(listed.status, 200);
    assert.equal(listed.body.reviewer, 'claude');
    const builtins = listed.body.builtins as Array<{ name: string; template?: Template; reason?: string }>;
    assert.equal(builtins.length, 3);
    for (const [i, builtin] of builtins.entries()) {
      assert.ok(builtin.template, builtin.name + ': ' + builtin.reason);
      const raw = JSON.stringify(builtin.template);
      assert.ok(!raw.includes(kernel.workspace) && !raw.includes(JSON.stringify(kernel.workspace).slice(1, -1)), 'no project path');
      assert.ok(!raw.includes(sessionId), 'no session');
      assert.doesNotMatch(raw, /samples|token|apiKey|stamp/);
      const shown = await preview(JSON.parse(raw));
      assert.equal(shown.status, 200, JSON.stringify(shown.body));
      assert.deepEqual(shown.body.template, builtin.template, 'the template comes back as it was imported');
      assert.equal(shown.body.assignments.length, 2);
      assert.equal(shown.body.reviewer, 'claude');
      assert.deepEqual(shown.body.required, ['test', 'typecheck', 'build']);
      assert.equal(new Set(shown.body.assignments.map((a: { member: string }) => a.member)).size, i === 2 ? 2 : 1);
      assert.ok(shown.body.assignments.every((a: { recommended: boolean }) => !a.recommended));
    }
    await setPolicy();
  });

  it('without same-role project evidence nothing is recommended; roles route the tasks; a parallel team on one slot is warned', async () => {
    const advice = await kernel.api<any>('GET /api/sessions/{id}/plan/{planId}/dispatch-preview', { params: { id: sessionId, planId } });
    assert.equal(advice.status, 200);
    assert.ok(advice.body.hints.every((h: { suggested?: string }) => h.suggested === undefined), 'a fresh project has no evidence');
    const shown = await preview(pairTeam);
    assert.equal(shown.status, 200, JSON.stringify(shown.body));
    assert.deepEqual(shown.body.assignments.map((a: any) => [a.taskId, a.member, a.role, a.tasks, a.recommended]),
      [['code', WORKER, 'implement', 0, false], ['guide', 'gemini', 'docs', 0, false]]);
    const swapped = template([{ id: WORKER, roles: ['docs'] }, { id: 'gemini', roles: ['implement'] }]);
    assert.deepEqual((await preview(swapped)).body.assignments.map((a: { member: string }) => a.member), ['gemini', WORKER]);
    assert.deepEqual(shown.body.warnings, []);
    await setPolicy({ workerConcurrency: 1 });
    assert.equal((await preview(pairTeam)).body.warnings.length, 1);
    await setPolicy();
  });

  it('malformed, unknown, duplicate and capability-expanding templates are refused with a reason', async () => {
    const t0 = pairTeam;
    const bad: unknown[] = [null, {}, [], { ...t0, name: '\n<test>' }, { ...t0, schema: 'v2' }, { ...t0, command: 'run' },
      { ...t0, acceptance: { independent: false, checks: ['test'] } }, { ...t0, acceptance: { independent: true, checks: ['cmd'] } },
      { ...t0, members: [{ id: WORKER, roles: ['hack'] }] }, { ...t0, mode: 'solo', members: [{ id: 'missing', roles: ['docs'] }] },
      { ...t0, members: [t0.members[0], t0.members[0]] }, { ...t0, mode: 'solo', members: [{ id: WORKER, roles: ['docs', 'docs'] }] },
      { ...t0, mode: 'parallel', members: [t0.members[0]] }, { ...t0, routing: 'override' }, { ...t0, stamp: 'imported' }];
    for (const value of bad) {
      const refused = await preview(value);
      assert.equal(refused.status, 400, JSON.stringify(value));
      assert.match(refused.body.error, /无效|不能|重复|需|适配/, JSON.stringify(value));
    }
  });

  it('self-review, an unavailable member, a missing role, an unapproved check, no reviewer and a stale preview block the approval', async () => {
    const one = (id: string) => template([{ id, roles: ['implement', 'docs'] }]);
    assert.match((await preview(one('claude'))).body.error, /复核人/);
    assert.match((await preview(one('aider'))).body.error, /未就绪/);
    assert.match((await preview(template([{ id: WORKER, roles: ['implement'] }]))).body.error, /缺少匹配角色/);
    assert.match((await preview({ ...pairTeam, acceptance: { independent: true, checks: ['test', 'typecheck'] } })).body.error, /typecheck/);
    await setPolicy({ cliReviewByWorkspace: { [kernel.workspace]: false } });
    try {
      assert.match((await preview(pairTeam)).body.error, /独立主控/);
    } finally {
      await setPolicy();
    }

    const shown = await preview(pairTeam);
    assert.equal(shown.status, 200);
    const choice = { stamp: shown.body.stamp, template: pairTeam };
    const request = { planId, messageId, revisionCount: 0 };
    await setPolicy({ approvedVerificationChecksByWorkspace: { [kernel.workspace]: ['test', 'build', 'typecheck'] } });
    const changed = await approve({ ...request, teamChoice: choice });
    assert.equal(changed.status, 404);
    assert.match(changed.body.error, /变化/, 'the project\'s checks changed since the preview');
    await setPolicy();
    const other = await approve({ ...request, teamChoice: { stamp: shown.body.stamp, template: one(WORKER) } });
    assert.match(other.body.error, /变化/, 'another template under the same stamp');
    const extra = await approve({ ...request, teamChoice: { ...choice, assignments: [] } });
    assert.match(extra.body.error, /预览/);
    assert.equal(workerCalls().length, 0);
    assert.deepEqual(await deliveries(), [], 'no run was recorded');
  });

  it('one approval with a team choice runs both members, keeps the project\'s verification, is dispatched once and survives a restart', { timeout: 300_000 }, async () => {
    // A first run asks for the project's commands; approving them lets the team run merge.
    kernel.setScript({ ...script, plan: { markdown: '## 预热', tasks: [task('warmup', 'src/warmup.ts')] } });
    const warm = await requestPlan(kernel, events, sessionId);
    kernel.setScript(script);
    assert.equal((await approve({ planId: warm.message.planPayload.planId, messageId: warm.message.id })).status, 200);
    await until(async () => (await deliveries()).find(d => d.runId === 'run_' + warm.message.planPayload.planId && d.reason === 'CHECK_PERMISSION'),
      'warm-up run at the command gate', 90_000);
    // The receipt shows the gate before the run is settled (its worktree is closed and its feedback
    // written first). The preview's stamp covers the project's member profiles, which count settled
    // runs only, so it would change under the preview: wait until the project history shows the
    // warm-up run as a finished observation.
    await until(async () => {
      const insights = (await kernel.api<any>('GET /api/sessions/{id}/project-insights', { params: { id: sessionId } })).body;
      return insights.single.runs === 1 && insights.excluded.unfinished === 0;
    }, 'warm-up run settled in the project history', 60_000);
    const commands = await kernel.api<any>('GET /api/workspace-commands', { query: { workspacePath: kernel.workspace } });
    const pending = commands.body.requests.find((r: { status: string }) => r.status === 'pending');
    assert.deepEqual(pending.commands, [{ name: 'test', command: 'node -e "process.exit(0)"' }, { name: 'build', command: BUILD_SCRIPT }]);
    assert.equal((await kernel.api<any>('POST /api/workspace-commands/{id}/decision', {
      params: { id: pending.id }, body: { decision: 'approve', contentHash: pending.contentHash } })).status, 200);
    const before = workerCalls().length;

    const shown = await preview(pairTeam);
    assert.equal(shown.status, 200, JSON.stringify(shown.body));
    const request = { planId, messageId, revisionCount: 0, teamChoice: { stamp: shown.body.stamp, template: pairTeam } };
    const mixed = await approve({ ...request, editedTasks: tasks });
    assert.equal(mixed.status, 404);
    assert.match(mixed.body.error, /不可混用/);
    const stale = await approve({ ...request, teamChoice: { stamp: '0'.repeat(64), template: pairTeam } });
    assert.match(stale.body.error, /变化/);
    assert.ok(!(await deliveries()).some(d => d.runId === 'run_' + planId), 'no run was recorded');
    assert.equal(workerCalls().length, before);

    const answers = await Promise.all([approve(request), approve(request)]);
    assert.deepEqual(answers.map(a => a.status), [200, 200], JSON.stringify(answers.map(a => a.body)));
    const runId = 'run_' + planId;
    const receipt = await until(async () => (await deliveries()).find(d => d.runId === runId && d.reason === 'MERGED'), 'team run merged', 180_000);
    assert.deepEqual(receipt.verified, ['test', 'build'], 'the project\'s approved checks ran');
    const ran = workerCalls().slice(before).map(c => [c.name, c.match]).sort();
    assert.deepEqual(ran, [['codex', '[执行单] code '], ['gemini', '[执行单] guide ']], 'each member ran its own task once');
    assert.equal(readFileSync(path.join(kernel.workspace, 'docs', 'guide.md'), 'utf8').replace(/\r\n/g, '\n'), '# guide\n');
    const cards = async () => (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } })).body.session.messages
      .find((m: { planPayload?: { planId: string } }) => m.planPayload?.planId === planId);
    const approved = await cards();
    assert.equal(approved.planPayload.status, 'APPROVED');
    assert.deepEqual(approved.planPayload.team.template, pairTeam);
    assert.deepEqual(approved.planPayload.team.assignments.map((a: { taskId: string; member: string }) => [a.taskId, a.member]),
      [['code', WORKER], ['guide', 'gemini']]);
    assert.deepEqual(approved.planPayload.proposedTasks.map((x: { id: string; agentId: string }) => [x.id, x.agentId]),
      [['code', WORKER], ['guide', 'gemini']]);

    await kernel.stop();
    kernel = await startFlowKernel(t, { reuse: { root: kernel.root, home: kernel.home, workspace: kernel.workspace } });
    events = await kernel.ws<any>();
    assert.deepEqual((await cards()).planPayload.team, approved.planPayload.team, 'the team choice is kept across a restart');
    assert.deepEqual((await deliveries()).find(d => d.runId === runId)?.verified, ['test', 'build']);
  });

  it('an API supervisor can review a team template: the preview no longer needs the Claude CLI grant', { timeout: 180_000 }, async () => {
    const provider = await startFakeProvider(t, {
      chat: { text: JSON.stringify({ planMarkdown: '## API 主控的方案', proposedTasks: tasks }) },
    });
    const saved = await kernel.api<any>('POST /api/providers', {
      body: {
        id: 'prov_tq1team',
        name: 'tq1 team',
        type: 'openai-compatible',
        baseUrl: provider.baseUrl,
        apiKey: 'sk-tq1-team-0001',
        models: ['stub-model'],
        selectedModel: 'stub-model',
      },
    });
    assert.equal(saved.status, 200, JSON.stringify(saved.body));
    assert.equal(saved.body.provider.id, 'prov_tq1team');
    const agent = await kernel.api<any>('POST /api/custom-agents', {
      body: { name: 'tq1-reviewer', displayName: 'TQ1 复核主控', providerId: 'prov_tq1team', modelId: 'stub-model' },
    });
    assert.equal(agent.status, 200, JSON.stringify(agent.body));
    const reviewerId = agent.body.customAgent.id as string;
    const created = await kernel.api<any>('POST /api/sessions', {
      body: { title: 'tq1 team', workspacePath: kernel.workspace, supervisorAgentId: reviewerId },
    });
    assert.equal(created.status, 201, JSON.stringify(created.body));
    const apiSessionId = created.body.session.session.id as string;

    const card = await requestPlan(kernel, events, apiSessionId);
    const info = card.message.planPayload.planningInfo as { source: string };
    assert.equal(info.source, 'api', JSON.stringify(card.message.planPayload));
    const apiPlanId = card.message.planPayload.planId as string;

    await setPolicy({ cliReviewByWorkspace: { [kernel.workspace]: false } });
    try {
      const listed = await kernel.api<any>('GET /api/sessions/{id}/plan/{planId}/teams', {
        params: { id: apiSessionId, planId: apiPlanId },
      });
      assert.equal(listed.status, 200, JSON.stringify(listed.body));
      assert.equal(listed.body.reviewer, reviewerId);

      const shown = await kernel.api<any>('POST /api/sessions/{id}/plan/{planId}/teams', {
        params: { id: apiSessionId, planId: apiPlanId },
        body: pairTeam,
      });
      assert.equal(shown.status, 200, JSON.stringify(shown.body));
      assert.equal(shown.body.reviewer, reviewerId);
      assert.deepEqual(
        shown.body.assignments.map((a: { taskId: string; member: string }) => [a.taskId, a.member]),
        [['code', WORKER], ['guide', 'gemini']],
      );
    } finally {
      await setPolicy();
    }
  });

  it('no event seen on the socket broke the schema', () => {
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});
