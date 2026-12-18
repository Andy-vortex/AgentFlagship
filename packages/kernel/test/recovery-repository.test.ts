import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, realpathSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test, { type TestContext } from 'node:test';
import type { RecoveryRequest } from '@agent-office/shared';
import { initDatabase } from '../src/db/database.js';
import { KernelRepository } from '../src/db/repository.js';

function fixture(t: TestContext, gitWorkspace = true) {
  const root = mkdtempSync(join(tmpdir(), 'recovery-db-'));
  const workspace = join(root, '测试 仓库');
  mkdirSync(workspace);
  const file = join(root, 'runs.sqlite');
  let db = initDatabase(file);
  t.after(() => { db.close(); rmSync(root, { recursive: true, force: true }); });
  function restart() {
    db.close();
    db = initDatabase(file);
    return new KernelRepository(db);
  }
  const git = (...args: string[]) => execFileSync('git', args, { cwd: workspace, encoding: 'utf8' }).trim();
  if (gitWorkspace) {
    git('init', '-q', '-b', 'release/v1');
    git('config', 'core.autocrlf', 'false');
    git('config', 'core.eol', 'lf');
    git('-c', 'user.name=Tester', '-c', 'user.email=test@example.org', 'commit', '--allow-empty', '-qm', 'baseline');
  }
  const repo = new KernelRepository(db);
  const sessionId = repo.createSession({}, workspace, 'supervisor').id;
  const other = repo.createSession({}, workspace, 'another').id;
  const runId = 'run_approved';
  repo.persistPlanMessage({
    sessionId, supervisorId: 'supervisor', supervisorName: '主控', lockedAgentIds: { task: 'worker' },
    plan: {
      runId, planId: 'approved', revisionCount: 2, status: 'APPROVED', planMarkdown: '方案',
      proposedTasks: [{ id: 'task', agentId: 'worker', title: '实现', executionSpec: '执行', targetFiles: ['a.ts'] }],
    },
  });
  const run = repo.getManagedRun(runId)!;
  return { file, db, repo, workspace, sessionId, other, runId, run, restart, git };
}

function thread(repo: KernelRepository, sessionId: string, done = false) {
  const created = repo.createThread({
    sessionId, agentId: 'worker', agentName: '执行者', title: '实现', status: done ? 'DONE' : 'RUNNING',
    progress: done ? 100 : 20, executionSpec: '执行', targetFiles: [], attachments: [], latestLine: '现场',
    logSnapshot: '', attempt: 1, maxAttempts: 3,
    receipt: done ? { status: 'PASSED', durationMs: 1, filesChanged: 1, additions: 1, deletions: 0,
      summary: '已交付', files: [], verifiedAt: 100 } : undefined,
  });
  return repo.getThreadById(created.id)!;
}

test('审批快照锁定 Git 基线、授权和工作区原始路径，后续部分更新保留证据并递增修订号', t => {
  const { repo, workspace, runId, run, git } = fixture(t);
  const baseline = git('rev-parse', 'HEAD');
  assert.equal(run.schemaVersion, 1);
  assert.equal(run.revision, 1);
  assert.equal(run.repository, realpathSync.native(join(workspace, '.git')));
  assert.equal(run.workspaceKey, workspace);
  assert.equal(run.workspace, realpathSync.native(workspace));
  assert.equal(run.originalBranch, 'refs/heads/release/v1');
  assert.equal(run.originalSha, baseline);
  assert.equal(run.supervisorId, 'supervisor');
  assert.equal(run.allowAutoPublish, true);
  repo.saveManagedRun(runId, { ...run, phase: 'RUNNING', originalSha: 'changed', taskThreads: { task: 'thread' } });
  repo.saveManagedRun(runId, { ...run, phase: 'RUNNING', originalBranch: undefined, taskThreads: undefined });
  const saved = repo.getManagedRun(runId)!;
  assert.equal(saved.revision, 3);
  assert.equal(saved.originalSha, baseline);
  assert.equal(saved.originalBranch, 'refs/heads/release/v1');
  assert.deepEqual(saved.taskThreads, { task: 'thread' });
  assert.deepEqual(saved.lockedAgentIds, { task: 'worker' });
});

for (const [point, phase] of [
  ['派发前', 'PREPARING'], ['执行中', 'RUNNING'], ['提交后', 'RUNNING'], ['验收中', 'REVIEWING'], ['合入中', 'PUBLISHING'],
]) {
  test(`${point}连续重启两次保留已交付线程和其他会话，仅记录一次中断`, t => {
    const { repo, sessionId, other, runId, run, restart } = fixture(t);
    const done = thread(repo, sessionId, true);
    const active = thread(repo, sessionId);
    const foreign = thread(repo, other);
    const candidateSha = ['派发前', '执行中'].includes(point) ? undefined : 'c'.repeat(40);
    repo.saveManagedRun(runId, { ...run, phase, threadIds: [done.id, active.id, foreign.id], candidateSha });
    repo.saveManagedRun('other', { ...run, sessionId: other, phase: 'PUBLISHED', threadIds: [foreign.id] });
    for (let i = 0; i < 2; i++) {
      const reopened = restart();
      reopened.recoverManagedRuns();
      assert.deepEqual(reopened.getThreadById(done.id), done);
      assert.deepEqual(reopened.getThreadById(foreign.id), foreign);
      assert.equal(reopened.getThreadById(active.id)?.status, 'FAILED');
      const snapshot = reopened.getManagedRun(runId)!;
      assert.equal(snapshot.phase, 'INTERRUPTED');
      assert.equal(snapshot.interruptedPhase, phase);
      assert.equal(snapshot.candidateSha, candidateSha);
      assert.equal(snapshot.revision, 3);
      assert.deepEqual(reopened.listManagedRuns(sessionId), [snapshot]);
      assert.equal(reopened.listManagedRuns().length, 2);
      assert.equal(reopened.listMessagesBySession(sessionId).filter(m => m.type === 'SYSTEM_EVENT').length, 1);
      assert.equal(reopened.listMessagesBySession(other).length, 0);
    }
  });
}

test('启动写入提示失败时回滚线程和快照，下次启动仍能识别取消意图', t => {
  const { db, repo, runId, run, sessionId, restart } = fixture(t);
  const active = thread(repo, sessionId);
  repo.saveManagedRun(runId, { ...run, threadIds: [active.id], cancelled: true });
  const cancelled = repo.getManagedRun(runId)!;
  db.exec(`CREATE TRIGGER fail_message BEFORE INSERT ON messages BEGIN SELECT RAISE(ABORT, 'disk full'); END`);
  assert.throws(() => repo.recoverManagedRuns(), /disk full/);
  assert.deepEqual(repo.getManagedRun(runId), cancelled);
  assert.equal(repo.getThreadById(active.id)?.status, 'RUNNING');
  db.exec('DROP TRIGGER fail_message');
  repo.saveManagedRun(runId, { ...cancelled, cancelled: false });
  const reopened = restart();
  reopened.recoverManagedRuns();
  assert.equal(reopened.getManagedRun(runId)?.cancelled, true);
  assert.equal(reopened.getManagedRun(runId)?.phase, 'INTERRUPTED');
});

test('跨连接确认校验归属、预期提交和修订号，重启后相同请求幂等，复用键改派其他成员被拒绝', t => {
  const { repo, file, sessionId, other, runId, run, restart, git } = fixture(t);
  const expectedSha = 'c'.repeat(40);
  repo.saveManagedRun(runId, { ...run, candidateSha: expectedSha, phase: 'INTERRUPTED' });
  const request: RecoveryRequest = { action: 'reassign', revision: 2, expectedSha, idempotencyKey: 'key', taskId: 'task', agentId: 'worker' };
  assert.throws(() => repo.claimRecovery(other, runId, request), /会话/);
  assert.throws(() => repo.claimRecovery(sessionId, runId, { ...request, expectedSha: git('rev-parse', 'HEAD') }), /提交|SHA/);
  assert.throws(() => repo.claimRecovery(sessionId, runId, { ...request, idempotencyKey: ' ' }), /幂等/);
  assert.throws(() => repo.claimRecovery(sessionId, runId, { ...request, agentId: undefined }), /改派/);
  assert.throws(() => repo.claimRecovery(sessionId, runId, { ...request, taskId: 'missing' }), /改派/);
  const db2 = initDatabase(file);
  try {
    const another = new KernelRepository(db2);
    assert.equal(another.isRecoveryDuplicate(sessionId, runId, request), false);
    assert.equal(repo.claimRecovery(sessionId, runId, request), 'claimed');
    assert.equal(another.claimRecovery(sessionId, runId, request), 'duplicate');
    assert.throws(() => another.claimRecovery(sessionId, runId, { ...request, idempotencyKey: 'other' }), /版本|修订/);
  } finally { db2.close(); }
  const reopened = restart();
  assert.equal(reopened.isRecoveryDuplicate(sessionId, runId, request), true);
  assert.throws(() => reopened.isRecoveryDuplicate(other, runId, request), /会话/);
  assert.throws(() => reopened.claimRecovery(sessionId, runId, { ...request, agentId: 'another' }), /幂等/);
  assert.throws(() => reopened.claimRecovery(sessionId, runId, { ...request, action: 'resume' }), /幂等/);
  assert.equal(reopened.getManagedRun(runId)?.revision, 3);
  assert.equal(reopened.getManagedRun(runId)?.phase, 'INTERRUPTED');
});

test('尚无候选时使用审批基线，外层事务回滚后可重试，后续快照更新不丢失幂等记录', t => {
  const { repo, sessionId, runId, run, git, restart } = fixture(t);
  const request: RecoveryRequest = { action: 'resume', revision: 1, expectedSha: git('rev-parse', 'HEAD'), idempotencyKey: 'one' };
  assert.throws(() => repo.atomicRun(() => {
    repo.claimRecovery(sessionId, runId, request);
    repo.saveManagedRun(runId, { ...run, phase: 'RUNNING' });
    throw new Error('abort');
  }), /abort/);
  assert.deepEqual(repo.getManagedRun(runId), run);
  repo.atomicRun(() => {
    assert.throws(() => repo.atomicRun(() => {
      repo.claimRecovery(sessionId, runId, request);
      throw new Error('rollback nested');
    }), /rollback nested/);
    assert.equal(repo.claimRecovery(sessionId, runId, request), 'claimed');
  });
  repo.saveManagedRun(runId, { ...run, phase: 'RUNNING' });
  assert.equal(restart().claimRecovery(sessionId, runId, request), 'duplicate');
});

test('非 Git 与旧快照仅供查看，缺失的审批证据不会在重启时补造', t => {
  const { db, run, runId, sessionId, restart, workspace } = fixture(t, false);
  assert.equal(run.originalSha, undefined);
  assert.equal(run.repository, undefined);
  db.prepare('INSERT INTO app_settings(key,value_json,updated_at) VALUES (?,?,?)').run('orchestration_run:old',
    JSON.stringify({ sessionId, workspace, threadIds: [], phase: 'RUNNING', originalSha: 'old', goal: '旧记录' }), 1);
  const reopened = restart();
  reopened.recoverManagedRuns();
  assert.equal(reopened.getManagedRun('old')?.schemaVersion, undefined);
  for (const id of [runId, 'old']) {
    const snapshot = reopened.getManagedRun(id)!;
    assert.throws(() => reopened.claimRecovery(sessionId, id, {
      action: 'resume', revision: snapshot.revision!, expectedSha: snapshot.originalSha ?? '', idempotencyKey: id,
    }), /依据|证据|审批/);
  }
});

test('事件和状态同事务写入；故障回滚，重试只增加一条记录', t=>{
  const f=fixture(t);
  const count=()=>f.db.prepare('SELECT count(*) AS n FROM delivery_events WHERE run_id=?').get(f.runId)?.n;
  assert.equal(count(),1);
  f.db.exec("CREATE TRIGGER stop_event BEFORE INSERT ON delivery_events BEGIN SELECT RAISE(ABORT,'disk failure'); END");
  const update=()=>f.repo.saveManagedRun(f.runId,{...f.run,phase:'RUNNING'});
  assert.throws(update,/disk failure/);
  assert.equal(count(),1);
  assert.equal(f.repo.getManagedRun(f.runId)?.revision,f.run.revision);
  f.db.exec('DROP TRIGGER stop_event');
  update();
  assert.equal(count(),2);
  assert.equal(f.repo.getManagedRun(f.runId)?.phase,'RUNNING');
});

test('两次写入同一前序方案的下一张卡，持久层拒绝第二张', t=>{
  const f=fixture(t);
  const save=(planId:string)=>f.repo.persistPlanMessage({sessionId:f.sessionId,supervisorId:'supervisor',supervisorName:'主控',
    plan:{planId,previousPlanId:'approved',revisionCount:0,status:'PENDING',planMarkdown:'后续阶段',proposedTasks:f.run.tasks!}});
  save('next1');
  assert.throws(()=>save('next2'),/UNIQUE/);
  const cards=f.restart().listMessagesBySession(f.sessionId).filter(m=>m.planPayload?.previousPlanId==='approved');
  assert.equal(cards.length,1);
  assert.equal(cards[0].planPayload?.planId,'next1');
});
