import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, readFileSync, unlinkSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import {
  approveNextPlan,
  grantTestCommand,
  kernelLogTail,
  policyFor,
  seenOn, startFlowKernel,
  task,
  until,
  waitForDelivery,
  WORKER,
  type FlowKernel,
  type PlanTask,
} from '../src/flow.js';
import type { EventSocket } from '../src/kernel.js';
import { removeFolder, StepTrace, trackFolder } from '../src/steps.js';

// Worker non-zero exit checkpoints and manual delivery checks through HTTP and WebSocket only
// (migrated from exit-checkpoint, delivery-drills and managed-run):
// - Non-zero exit leaves a recovery with reuse/retry/waiting statuses, checkpoint {agentId, exitCode},
//   remaining count, affected/preserved lists, and alternative members; unverified draft stays in
//   its worktree and never enters the resumed execution spec.
// - After a kernel restart: reassign rejects supervisor, deduplicates on idempotencyKey, resume
//   rejects stale revision and deduplicates concurrent calls, and publish merges once.
// - Three consecutive non-zero exits exhaust remaining retries and leave only `end`.
// - Manual check (`POST /api/sessions/{id}/deliveries/{runId}/check`) refuses when a workspace
//   draft is present ("草稿") or HEAD is still at baseline ("基线"), keeps AWAITING_MERGE after
//   manual fast-forward, and deduplicates concurrent check calls.

const ALT_WORKER = 'gemini';

interface RecoveryTask {
  id: string;
  agentId: string;
  status: string;
  sha?: string;
  worktree?: string;
  remaining?: number;
  checkpoint?: { agentId: string; exitCode: number };
}

interface RecoveryPreview {
  runId: string;
  phase: string;
  revision: number;
  expectedSha: string;
  actions: string[];
  reason?: string;
  tasks: RecoveryTask[];
  suggestion?: {
    kind: string;
    affected?: string[];
    preserved?: string[];
    alternatives?: Array<{ id: string }>;
  };
}

interface PromptLogLine {
  name: string;
  role?: string;
  pid?: number;
  args?: string[];
}

function readPromptLog(file: string): PromptLogLine[] {
  if (!existsSync(file)) return [];
  return readFileSync(file, 'utf8')
    .split('\n')
    .filter(Boolean)
    .map(line => JSON.parse(line) as PromptLogLine);
}

describe('exit checkpoint: restart, reassign, duplicate resume, unverified draft excluded, publish', () => {
  let first: FlowKernel;
  let second: FlowKernel;
  let events: EventSocket<any>;
  let sessionId: string;
  let runId: string;
  let firstPreview: RecoveryPreview;
  let draftFile: string;
  let promptDir: string;
  let promptLog: string;
  const steps = new StepTrace();
  const cleanups: Array<() => unknown> = [];
  const t = { after: (fn: () => unknown) => { cleanups.push(fn); } };

  before(steps.hook(async () => {
    promptDir = mkdtempSync(path.join(os.tmpdir(), 'af-checkpoint-prompts-'));
    promptLog = path.join(promptDir, 'prompts.jsonl');
    trackFolder(promptDir);
    cleanups.push(() => removeFolder(promptDir));
    first = await startFlowKernel(t, {
      scriptedClis: [ALT_WORKER],
      env: { AF_STUB_PROMPT_LOG: promptLog },
      script: {
        plan: { tasks: [task('warmup', 'src/warmup.ts')] },
        workers: [{ match: '[执行单] warmup ', write: { 'src/warmup.ts': 'export const warmup = 1;\n' } }],
      },
    });
    const socket = await first.ws<any>();
    sessionId = (await first.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal((await first.api<any>('PUT /api/routing-policy', { body: policyFor(first.workspace) })).status, 200);
    await grantTestCommand(first, socket, sessionId);
  }));
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  it('non-zero exit 17 preserves verified upstream, records checkpoint/remaining/alternatives and keeps unverified draft out of workspace', { timeout: 240_000 }, steps.test(async () => {
    const socket = await first.ws<any>();
    const tasks: PlanTask[] = [
      task('api', 'api.txt'),
      task('docs', 'docs.txt', { dependsOn: ['api'] }),
      {
        id: 'verify',
        role: 'verify',
        agentId: WORKER,
        title: '核对 docs.txt',
        executionSpec: '检查 docs.txt 与 api.txt 内容。',
        targetFiles: [],
        writeScope: [],
        dependsOn: ['docs'],
        acceptanceCriteria: ['docs.txt 已核对'],
      },
    ];
    first.setScript({
      plan: { markdown: '## 断点回归', tasks },
      workers: [
        { match: '[执行单] api ', write: { 'api.txt': 'verified\n' }, lines: ['api 完成'] },
        { match: '[执行单] docs ', write: { 'docs.txt': 'UNVERIFIED_DRAFT' }, exit: 17, lines: ['写入草稿后退出 17'] },
        { match: '[执行单] verify ', lines: ['verify 完成'] },
      ],
    });

    runId = await approveNextPlan(first, socket, sessionId);
    firstPreview = await until(async () => {
      const r = await first.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId } });
      assert.equal(r.status, 200);
      return (r.body as RecoveryPreview[]).find(x => x.runId === runId);
    }, 'recovery preview after exit 17', 150_000);

    assert.equal(firstPreview.phase, 'INTERRUPTED', JSON.stringify(firstPreview) + kernelLogTail(first));
    assert.deepEqual(firstPreview.tasks.map(x => x.status), ['reuse', 'retry', 'waiting']);
    assert.deepEqual(firstPreview.tasks[1].checkpoint, { agentId: WORKER, exitCode: 17 });
    assert.equal(firstPreview.tasks[1].remaining, 2);
    assert.equal(firstPreview.suggestion?.kind, 'exit');
    assert.deepEqual(firstPreview.suggestion?.affected, ['docs', 'verify']);
    assert.deepEqual(firstPreview.suggestion?.preserved, ['api']);
    assert.ok(
      (firstPreview.suggestion?.alternatives ?? []).some(a => a.id === ALT_WORKER),
      'alternatives include ' + ALT_WORKER + ': ' + JSON.stringify(firstPreview.suggestion),
    );
    assert.ok(firstPreview.actions.includes('reassign'), JSON.stringify(firstPreview.actions));
    assert.ok(firstPreview.actions.includes('resume'), JSON.stringify(firstPreview.actions));
    assert.ok(firstPreview.tasks[1].worktree, 'failed task worktree recorded');
    draftFile = path.join(firstPreview.tasks[1].worktree, 'docs.txt');
    assert.equal(readFileSync(draftFile, 'utf8'), 'UNVERIFIED_DRAFT');
    assert.equal(existsSync(path.join(first.workspace, 'docs.txt')), false);
    assert.deepEqual(socket.invalid.map(e => e.message), []);
    await first.stop();
  }));

  it('after restart: reassign, concurrent duplicate resume, unverified draft excluded from prompt, and publish', { timeout: 240_000 }, steps.test(async () => {
    second = await startFlowKernel(t, {
      reuse: { root: first.root, home: first.home, workspace: first.workspace },
      scriptedClis: [ALT_WORKER],
      env: { AF_STUB_PROMPT_LOG: promptLog },
    });
    events = await second.ws<any>();
    second.setScript({
      review: { verdict: 'PASS' },
      workers: [
        { match: '[执行单] docs ', write: { 'docs.txt': 'verified\n' }, exit: 0, lines: ['开始处理任务', '改派后已写入 docs.txt 并核对提交产物。'] },
        { match: '[执行单] verify ', lines: ['开始处理任务', '已执行检查并核对 docs.txt 与 api.txt 交付产物。'] },
      ],
    });

    const getPreview = async (): Promise<RecoveryPreview | undefined> => {
      const r = await second.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId } });
      assert.equal(r.status, 200);
      return (r.body as RecoveryPreview[]).find(x => x.runId === runId);
    };

    const preview = await until(getPreview, 'recovery preview after restart');
    const reassignReq = {
      action: 'reassign' as const,
      taskId: 'docs',
      agentId: ALT_WORKER,
      revision: preview.revision,
      expectedSha: preview.expectedSha,
      idempotencyKey: 'reassign-' + runId,
      ...seenOn(preview, 'reassign', ALT_WORKER),
    };

    // Reassigning to the supervisor is refused.
    const badReassign = await second.api<any>('POST /api/sessions/{id}/recoveries/{runId}', {
      params: { id: sessionId, runId },
      body: { ...reassignReq, agentId: 'claude', idempotencyKey: 'reassign-bad-' + runId },
    });
    assert.equal(badReassign.status, 409, JSON.stringify(badReassign.body));

    const reassigned = await second.api<any>('POST /api/sessions/{id}/recoveries/{runId}', {
      params: { id: sessionId, runId },
      body: reassignReq,
    });
    assert.equal(reassigned.status, 200, JSON.stringify(reassigned.body));
    assert.deepEqual(reassigned.body, { ok: true, duplicate: false });

    const dupReassign = await second.api<any>('POST /api/sessions/{id}/recoveries/{runId}', {
      params: { id: sessionId, runId },
      body: reassignReq,
    });
    assert.equal(dupReassign.status, 200);
    assert.equal(dupReassign.body.duplicate, true);

    const next = (await getPreview())!;
    assert.equal(next.tasks[1].agentId, ALT_WORKER);
    assert.ok(!next.actions.includes('reassign'), 'reassign no longer offered after reassignment');
    assert.ok(next.actions.includes('resume'), JSON.stringify(next.actions));

    // Stale revision on resume is refused.
    const staleResume = await second.api<any>('POST /api/sessions/{id}/recoveries/{runId}', {
      params: { id: sessionId, runId },
      body: {
        action: 'resume',
        revision: firstPreview.revision,
        expectedSha: firstPreview.expectedSha,
        idempotencyKey: 'resume-stale-' + runId,
      },
    });
    assert.equal(staleResume.status, 409, JSON.stringify(staleResume.body));

    // Concurrent resume with the same idempotencyKey returns one fresh and one duplicate.
    const resumeReq = {
      action: 'resume' as const,
      revision: next.revision,
      expectedSha: next.expectedSha,
      idempotencyKey: 'resume-' + runId,
      ...seenOn(next, 'resume'),
    };
    const [r1, r2] = await Promise.all([
      second.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: sessionId, runId }, body: resumeReq }),
      second.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: sessionId, runId }, body: resumeReq }),
    ]);
    assert.deepEqual([r1.status, r2.status], [200, 200], JSON.stringify([r1.body, r2.body]));
    assert.deepEqual([r1.body.duplicate, r2.body.duplicate].sort(), [false, true]);

    const ready = await until(async () => {
      const p = await getPreview();
      return p && p.actions.includes('publish') ? p : undefined;
    }, 'run reviewed and awaiting publish', 180_000);

    // Unverified draft never entered the execution spec passed to the reassigned worker.
    const altCalls = readPromptLog(promptLog).filter(l => l.role === 'worker' && l.name === ALT_WORKER && Array.isArray(l.args));
    assert.equal(altCalls.length, 1, 'reassigned worker ran once: ' + JSON.stringify(altCalls));
    const promptText = altCalls[0].args!.join(' ');
    assert.match(promptText, /\[断点交接\].*codex.*17.*2\/3/);
    if (firstPreview.tasks[0].sha) {
      assert.ok(promptText.includes(firstPreview.tasks[0].sha), 'prompt includes verified upstream commit SHA');
    }
    assert.ok(!promptText.includes('UNVERIFIED_DRAFT'), 'unverified draft content must not enter execution spec');
    assert.ok(!promptText.includes(firstPreview.tasks[1].worktree!), 'failed worktree path must not enter execution spec');
    assert.equal(readFileSync(draftFile, 'utf8'), 'UNVERIFIED_DRAFT');
    assert.equal(existsSync(path.join(second.workspace, 'docs.txt')), false, 'resume does not auto-publish');

    const publishReq = {
      action: 'publish' as const,
      revision: ready.revision,
      expectedSha: ready.expectedSha,
      idempotencyKey: 'publish-' + runId,
    };
    const published = await second.api<any>('POST /api/sessions/{id}/recoveries/{runId}', {
      params: { id: sessionId, runId },
      body: publishReq,
    });
    assert.equal(published.status, 200, JSON.stringify(published.body));
    assert.deepEqual(published.body, { ok: true, duplicate: false });

    const dupPublish = await second.api<any>('POST /api/sessions/{id}/recoveries/{runId}', {
      params: { id: sessionId, runId },
      body: publishReq,
    });
    assert.equal(dupPublish.status, 200);
    assert.equal(dupPublish.body.duplicate, true);

    assert.equal(second.git('show', 'HEAD:docs.txt').replace(/\r\n/g, '\n'), 'verified');
    assert.deepEqual(events.invalid.map(e => e.message), []);
  }));
});

describe('exit checkpoint budget: three consecutive non-zero exits leave only end', () => {
  let kernel: FlowKernel;
  let events: EventSocket<any>;
  let sessionId: string;
  const steps = new StepTrace();
  const cleanups: Array<() => unknown> = [];
  const t = { after: (fn: () => unknown) => { cleanups.push(fn); } };

  before(steps.hook(async () => {
    kernel = await startFlowKernel(t, {
      script: {
        plan: { tasks: [task('solo', 'solo.txt')] },
        workers: [{ match: '[执行单] solo ', write: { 'solo.txt': 'UNVERIFIED_DRAFT' }, exit: 17, lines: ['退出 17'] }],
      },
    });
    events = await kernel.ws<any>();
    sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace, { checks: false, review: false }) })).status, 200);
  }));
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  it('each resume consumes one retry and after the third failure only end is allowed', { timeout: 240_000 }, steps.test(async () => {
    const runId = await approveNextPlan(kernel, events, sessionId);
    const getPreview = async (): Promise<RecoveryPreview | undefined> => {
      const r = await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId } });
      assert.equal(r.status, 200);
      return (r.body as RecoveryPreview[]).find(x => x.runId === runId);
    };

    for (let attempt = 1; attempt <= 3; attempt++) {
      const preview = await until(async () => {
        const p = await getPreview();
        return p && p.tasks[0]?.remaining === 3 - attempt ? p : undefined;
      }, `checkpoint after attempt ${attempt}`, 120_000);
      assert.equal(preview.tasks[0].remaining, 3 - attempt);
      assert.equal(preview.tasks[0].checkpoint?.exitCode, 17);
      if (attempt < 3) {
        assert.ok(preview.actions.includes('resume'), JSON.stringify(preview.actions));
        const res = await kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', {
          params: { id: sessionId, runId },
          body: {
            action: 'resume',
            revision: preview.revision,
            expectedSha: preview.expectedSha,
            idempotencyKey: `retry-${attempt}-${runId}`,
            ...seenOn(preview, 'resume'),
          },
        });
        assert.equal(res.status, 200, JSON.stringify(res.body));
      } else {
        assert.deepEqual(preview.actions, ['end']);
        const refused = await kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', {
          params: { id: sessionId, runId },
          body: {
            action: 'resume',
            revision: preview.revision,
            expectedSha: preview.expectedSha,
            idempotencyKey: `retry-exhausted-${runId}`,
          },
        });
        assert.equal(refused.status, 409);
        const ended = await kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', {
          params: { id: sessionId, runId },
          body: {
            action: 'end',
            revision: preview.revision,
            expectedSha: preview.expectedSha,
            idempotencyKey: `end-${runId}`,
          },
        });
        assert.equal(ended.status, 200);
        assert.equal(await getPreview(), undefined);
      }
    }
    assert.deepEqual(events.invalid.map(e => e.message), []);
  }));
});

describe('manual delivery check: draft and baseline refusals, AWAITING_MERGE and concurrent check duplicate', () => {
  let kernel: FlowKernel;
  let events: EventSocket<any>;
  let sessionId: string;
  const steps = new StepTrace();
  const cleanups: Array<() => unknown> = [];
  const t = { after: (fn: () => unknown) => { cleanups.push(fn); } };

  before(steps.hook(async () => {
    kernel = await startFlowKernel(t, {
      script: {
        plan: { tasks: [task('warmup', 'warmup.txt')] },
        workers: [{ match: '[执行单] warmup ', write: { 'warmup.txt': 'ok\n' } }],
      },
    });
    events = await kernel.ws<any>();
    sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace) })).status, 200);
    await grantTestCommand(kernel, events, sessionId);
  }));
  after(async () => { for (const fn of cleanups.reverse()) await fn(); });

  it('refuses check with workspace draft or unmerged baseline, then accepts manual fast-forward with duplicate handling', { timeout: 240_000 }, steps.test(async () => {
    const base = kernel.git('rev-parse', 'HEAD');
    const draftPath = path.join(kernel.workspace, 'draft.txt');
    writeFileSync(draftPath, '未保存\n');

    kernel.setScript({
      plan: { markdown: '## 手工快进核对', tasks: [task('manual', 'manual.txt')] },
      review: { verdict: 'PASS' },
      workers: [{ match: '[执行单] manual ', write: { 'manual.txt': 'ok\n' } }],
    });

    const runId = await approveNextPlan(kernel, events, sessionId);
    await waitForDelivery(kernel, sessionId, runId, ['AWAITING_MERGE'], 180_000);
    await until(
      () => events.events.find(e => e.type === 'MESSAGE_ADDED' && e.message.type === 'EXECUTION_FEEDBACK' &&
        String(e.message.content ?? '').includes('manual.txt')),
      'execution feedback for awaiting merge run',
      60_000,
    );
    const awaiting = await waitForDelivery(kernel, sessionId, runId, ['AWAITING_MERGE'], 30_000);
    const sha = String(awaiting.candidate ?? '');
    assert.match(sha, /^[0-9a-f]{40}$/);
    assert.notEqual(sha, base);
    assert.equal(kernel.git('rev-parse', 'HEAD'), base, 'workspace draft prevents auto-merge');
    assert.equal(readFileSync(draftPath, 'utf8'), '未保存\n');

    const check = () => kernel.api<any>('POST /api/sessions/{id}/deliveries/{runId}/check', {
      params: { id: sessionId, runId },
      body: { revision: awaiting.revision, candidate: sha },
    });

    // Refused while draft is present.
    const withDraft = await check();
    assert.equal(withDraft.status, 409, JSON.stringify(withDraft.body));
    assert.match(String(withDraft.body?.error ?? ''), /草稿/, JSON.stringify(withDraft.body));
    assert.equal(readFileSync(draftPath, 'utf8'), '未保存\n');

    // Refused after removing draft when HEAD is still at baseline.
    unlinkSync(draftPath);
    const atBase = await check();
    assert.equal(atBase.status, 409, JSON.stringify(atBase.body));
    assert.match(String(atBase.body?.error ?? ''), /基线/, JSON.stringify(atBase.body));

    // Manual fast-forward keeps AWAITING_MERGE until checked, then concurrent checks deduplicate.
    kernel.git('merge', '--ff-only', sha);
    assert.equal(kernel.git('rev-parse', 'HEAD'), sha);
    const beforeCheck = await waitForDelivery(kernel, sessionId, runId, ['AWAITING_MERGE'], 30_000);
    assert.equal(beforeCheck.reason, 'AWAITING_MERGE');

    const [c1, c2] = await Promise.all([check(), check()]);
    assert.deepEqual([c1.status, c2.status], [200, 200], JSON.stringify([c1.body, c2.body]));
    assert.deepEqual([c1.body.duplicate, c2.body.duplicate].sort(), [false, true]);

    const c3 = await check();
    assert.equal(c3.status, 200);
    assert.equal(c3.body.duplicate, true);

    const merged = await waitForDelivery(kernel, sessionId, runId, ['MERGED'], 30_000);
    assert.equal(merged.reason, 'MERGED');
    assert.deepEqual(events.invalid.map(e => e.message), []);
  }));
});
