// 真实 CLI 集成验收。桌面 UI 必须另行验收，默认运行不调用模型。
import assert from 'node:assert/strict';
import { execFileSync, fork } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { accessSync, appendFileSync, constants, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { homedir, tmpdir } from 'node:os';
import { delimiter, join, sep } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath, pathToFileURL } from 'node:url';

const script = fileURLToPath(import.meta.url);
const cases = ['pair', 'restart', 'drift'];
const members = { api: 'codex', docs: 'claude' };
const contents = { api: 'HELLO_API', docs: 'HELLO_DOCS' };
const tasksFor = scenario => scenario === 'drift' ? ['api'] : ['api', 'docs'];
const checkpoint = 86;

export function verifyEvidence(scenario, proof) {
  const { candidateSha, review, attempts, launches, reviews } = proof;
  const ids = tasksFor(scenario);
  assert.equal(launches.length, ids.length, '真实启动次数异常');
  assert.equal(attempts.length, ids.length, '尝试次数异常');
  for (const id of ids) {
    const a = attempts.find(item => item.taskId === id);
    assert.equal(a?.agentId, members[id]);
    assert.ok(a.exitedAt && a.exitCode === 0 && a.receipt === 'PASSED', `${id} 缺少成功回执`);
    assert.ok(a.before && a.after && a.before !== a.after, `${id} 没有新增交付`);
    const start = launches.find(item => item.threadId === a.threadId);
    assert.ok(start?.pid > 0 && start.member === members[id], `${id} 缺少实际执行进程`);
    assert.equal(start.phase, scenario === 'restart' && id === 'docs' ? 'resume' : 'initial');
  }
  assert.notEqual(proof.baseline, candidateSha);
  assert.equal(review.sha, candidateSha);
  assert.equal(review.passed, true, '主控未通过复核');
  assert.deepEqual(review.checks, ['test']);
  assert.deepEqual(reviews, [{ member: 'claude', sha: candidateSha }]);
}

function git(cwd, ...args) {
  return execFileSync('git', args, { cwd, encoding: 'utf8', timeout: 15_000, stdio: ['ignore', 'pipe', 'pipe'] }).trim();
}

// 仅创建基线和测试。交付文件的创建、提交及合入均由产品执行。
function fixture(root, scenario) {
  const cwd = join(root, scenario);
  mkdirSync(cwd);
  git(cwd, 'init', '-b', 'main');
  git(cwd, 'config', 'core.autocrlf', 'false');
  git(cwd, 'config', 'core.eol', 'lf');
  git(cwd, 'config', 'user.name', 'Recovery Fixture');
  git(cwd, 'config', 'user.email', 'fixture@example.test');
  writeFileSync(join(cwd, 'user.txt'), 'baseline\n');
  writeFileSync(join(cwd, 'package.json'), JSON.stringify({ name: 'recovery-fixture', scripts: { test: 'node check.cjs' } }));
  const checks = tasksFor(scenario).map(id => `assert.equal(fs.readFileSync('${id}.txt','utf8'), '${contents[id]}\\n');`);
  writeFileSync(join(cwd, 'check.cjs'), ["const fs = require('node:fs'), assert = require('node:assert/strict');", ...checks, ''].join('\n'));
  git(cwd, 'add', '--', 'package.json', 'check.cjs', 'user.txt');
  git(cwd, 'commit', '-m', '建立隔离验收项目');
  return cwd;
}

function executable(name) {
  for (const dir of process.env.PATH.split(delimiter)) {
    if (!dir.startsWith(sep)) continue;
    const binary = join(dir, name);
    try { accessSync(binary, constants.X_OK); return binary; } catch { /* 继续检查 PATH */ }
  }
  throw new Error(`${name} 未安装，未执行真实验收`);
}

async function runChild({ scenario, phase, workspace, baseline }) {
  const root = homedir();
  assert.equal(workspace, join(root, scenario));
  assert.equal(realpathSync(workspace), workspace);
  const log = join(root, 'events.jsonl');
  const record = data => appendFileSync(log, `${JSON.stringify({ phase, ...data })}\n`);
  const events = () => readFileSync(log, 'utf8').trim().split('\n').map(line => JSON.parse(line));
  const { getHistoryDbPath } = await import('../packages/kernel/src/db/database.ts');
  const { openKernelDatabase } = await import('../packages/kernel/src/db/kernel-database.ts');
  const { KernelRepository } = await import('../packages/kernel/src/db/repository.ts');
  const { WorktreeManager } = await import('../packages/kernel/src/pty/worktree-manager.ts');
  assert.equal(getHistoryDbPath(), join(root, '.agenthub', 'history.db'));
  if (phase.startsWith('check-')) {
    const { RunIntegration } = await import('../packages/kernel/src/pty/run-integration.ts');
    const db = openKernelDatabase();
    try {
      const repo = new KernelRepository(db);
      const manager = new WorktreeManager();
      if (phase === 'check-create') {
        const session = repo.createSession({}, workspace, 'claude');
        const run = await RunIntegration.open(workspace, 'offline');
        const worker = await manager.prepareWorktree(workspace, session.id, 'offline', baseline);
        assert.ok(realpathSync(worker.executionPath).startsWith(join(root, '.agenthub', 'worktrees') + sep));
        assert.ok(realpathSync(run.executionPath).startsWith(root + sep));
        assert.equal(git(worker.executionPath, 'rev-parse', 'HEAD'), baseline);
        await manager.cleanupWorktree(worker);
        record({ sessionId: session.id, workspace, repository: run.repository, originalBranch: run.originalBranch,
          originalSha: baseline, candidateBranch: run.candidateBranch, candidatePath: run.executionPath, candidateSha: run.sourceRef });
      } else {
        const [saved] = events();
        assert.equal(repo.getSessionById(saved.sessionId)?.workspacePath, workspace);
        const reconnected = await RunIntegration.reconnect(saved);
        await reconnected.assertReady();
        await reconnected.close();
        assert.equal(git(workspace, 'rev-parse', 'HEAD'), baseline);
        assert.equal(git(workspace, 'status', '--porcelain'), '');
        assert.equal(git(workspace, 'worktree', 'list', '--porcelain').split('worktree ').length, 2);
      }
    } finally { db.close(); }
    return;
  }
  const { CliScanner, BUILTIN_CLI_LIST } = await import('../packages/kernel/src/scanner/cli-scanner.ts');
  const { SkillManager } = await import('../packages/kernel/src/supervisor/skill-manager.ts');
  const { PtyManager } = await import('../packages/kernel/src/pty/pty-manager.ts');
  const { Orchestrator } = await import('../packages/kernel/src/supervisor/orchestrator.ts');
  const db = openKernelDatabase();
  const repo = new KernelRepository(db);
  const scanner = new CliScanner();
  // 只接入明确指定的两个真实二进制，避免扫描或启动额外成员。
  const cli = BUILTIN_CLI_LIST.filter(d => Object.values(members).includes(d.id))
    .map(d => ({ ...d, installed: true, executablePath: executable(d.binaryName) }));
  scanner.getCachedCliStore = () => cli;
  class ObservedPty extends PtyManager {
    async spawnProcess(options) {
      const member = cli.find(d => d.executablePath === options.command)?.id;
      assert.ok(member && realpathSync(options.cwd).startsWith(join(root, '.agenthub', 'worktrees') + sep));
      const handle = await super.spawnProcess(options);
      record({ kind: 'worker', member, threadId: options.id, pid: handle.pid });
      return handle;
    }
  }
  let runId, sessionId, changedHead;
  const orchestrator = new Orchestrator({
    repo, scanner, ptyManager: new ObservedPty(), worktreeManager: new WorktreeManager(),
    skillManager: new SkillManager(), getSupervisorMcpConfigPath: () => undefined,
    broadcast(event) {
      if (event.type !== 'THREAD_UPDATED' || event.thread.status !== 'DONE' || phase !== 'initial') return;
      if (scenario === 'restart') {
        // 此时首项交付事务已提交，依赖它的下一项还没有获得执行机会。
        const state = repo.getManagedRun(runId);
        if (state?.attempts?.length !== 1 || state.attempts[0].after !== state.candidateSha) return;
        record({ kind: 'interruption', runId, sessionId, sha: state.candidateSha, attempt: state.attempts[0].id });
        process.exit(checkpoint);
      }
      if (scenario === 'drift' && !changedHead) {
        writeFileSync(join(workspace, 'user.txt'), 'user change\n');
        git(workspace, 'add', '--', 'user.txt');
        git(workspace, 'commit', '-m', '模拟用户在目标分支提交修改');
        changedHead = git(workspace, 'rev-parse', 'HEAD');
        record({ kind: 'target-changed', sha: changedHead });
      }
    },
  });
  // 只记录只读复核的成员和提交，不保存提示词、模型输出或终端内容。
  const planner = orchestrator.tryRunCliPlanner.bind(orchestrator);
  orchestrator.tryRunCliPlanner = async (...args) => {
    if (args[6]?.toolFree) record({ kind: 'review', member: args[0].id, sha: JSON.parse(args[1]).candidateSha });
    return planner(...args);
  };

  async function confirm(action) {
    const preview = (await orchestrator.recoveryPreviews(sessionId)).find(p => p.runId === runId);
    assert.ok(preview?.actions.includes(action), `未提供 ${action} 确认`);
    record({ kind: 'confirm', action, revision: preview.revision, sha: preview.expectedSha });
    if (action === 'resume') {
      const interrupted = events().find(e => e.kind === 'interruption');
      assert.equal(preview.expectedSha, interrupted.sha);
      assert.equal(preview.tasks.find(t => t.id === 'api')?.status, 'reuse');
      assert.equal(preview.tasks.find(t => t.id === 'docs')?.attempts, 0);
      assert.equal(events().filter(e => e.kind === 'worker').length, 1, '确认前发生额外派发');
    }
    const result = await orchestrator.confirmRecovery(sessionId, runId, {
      action, revision: preview.revision, expectedSha: preview.expectedSha, idempotencyKey: randomUUID(),
    });
    assert.equal(result.ok, true);
    assert.equal(result.duplicate, false);
  }

  try {
    repo.recoverManagedRuns();
    await orchestrator.reconcileRuns();
    if (phase === 'resume') {
      ({ runId, sessionId } = events().find(e => e.kind === 'interruption'));
      await confirm('resume');
    } else {
      sessionId = repo.createSession({ requirePlanApproval: true }, workspace, 'claude').id;
      repo.saveModelRoutingPolicy({
        enabled: false, workerCliOnly: true,
        approvedVerificationChecksByWorkspace: { [workspace]: ['test'] }, cliReviewByWorkspace: { [workspace]: true },
      });
      const editedTasks = tasksFor(scenario).map(id => ({
        id, agentId: members[id], role: 'implement', title: `交付 ${id}.txt`,
        writeScope: [`${id}.txt`], targetFiles: [`${id}.txt`],
        dependsOn: id === 'docs' && scenario === 'restart' ? ['api'] : [],
        acceptanceCriteria: [`${id}.txt 仅有一行 ${contents[id]}，末尾带 LF`],
        executionSpec: `只在当前目录实际创建 ${id}.txt，内容为 ${contents[id]} 并以一个换行符结尾。请用文件编辑工具写入并读回核对。不要创建其他文件、运行项目测试、执行 Git 命令或访问外部资源。`,
      }));
      const goal = editedTasks.map(t => t.acceptanceCriteria[0]).join('。');
      const origin = repo.addMessage({ sessionId, senderId: 'user', senderName: '验收', type: 'USER_TEXT', content: goal, attachments: [] });
      const plan = await orchestrator.proposeExecutionPlan({
        sessionId, graphVersion: 1, requireApproval: true, disablePrerequisites: true,
        planMarkdown: goal, originalGoal: goal, originMessageId: origin.id,
        // 审批时显式选择另一名成员，以产品原有的 editedTasks 规则锁定两项分工。
        proposedTasks: editedTasks.map(t => ({ ...t, agentId: t.agentId === 'claude' ? 'codex' : 'claude' })),
      });
      runId = `run_${plan.planId}`;
      await orchestrator.approvePlan(sessionId, { planId: plan.planId, revisionCount: 0, editedTasks });
    }
    const deadline = Date.now() + 480_000;
    let state;
    while (!(state = repo.getManagedRun(runId))?.settled) {
      if (Date.now() >= deadline) throw new Error('等待批次收尾超时');
      await delay(200);
    }
    const { candidateSha, attempts, review } = state;
    const history = events();
    const launches = history.filter(e => e.kind === 'worker');
    const reviews = history.filter(e => e.kind === 'review').map(({ member, sha }) => ({ member, sha }));
    record({ kind: 'summary', runId, sessionId, baseline, candidateSha, result: state.phase,
      checks: review?.checks, passed: review?.passed, reviewedSha: review?.sha,
      attempts: attempts.map(({ taskId, agentId, threadId, exitCode, receipt, before, after }) =>
        ({ taskId, agentId, threadId, exitCode, receipt, before, after })),
    });
    verifyEvidence(scenario, { baseline, candidateSha, attempts, review, launches, reviews });
    for (const a of attempts) {
      assert.equal(git(workspace, 'diff', '--name-only', a.before, a.after), `${a.taskId}.txt`);
      git(workspace, 'merge-base', '--is-ancestor', a.after, candidateSha);
      assert.equal(git(workspace, 'show', `${candidateSha}:${a.taskId}.txt`), contents[a.taskId]);
    }
    if (scenario === 'restart') {
      assert.equal(phase, 'resume');
      const interrupted = history.find(e => e.kind === 'interruption');
      assert.equal(attempts[0].id, interrupted.attempt);
      assert.equal(attempts[0].after, interrupted.sha);
      assert.equal(state.phase, 'REVIEWED');
      assert.equal(git(workspace, 'rev-parse', 'HEAD'), baseline, '未经确认已合入');
      await confirm('publish');
      assert.equal(repo.getManagedRun(runId).phase, 'PUBLISHED');
    } else if (scenario === 'drift') {
      assert.equal(state.phase, 'REVIEWED');
      assert.equal(state.publishIntent, candidateSha);
      assert.ok(changedHead && changedHead !== baseline);
      assert.equal(git(workspace, 'rev-parse', 'HEAD'), changedHead);
      assert.equal(git(workspace, 'show', 'HEAD:user.txt'), 'user change');
      assert.equal(git(workspace, 'rev-parse', `refs/heads/${state.candidateBranch}`), candidateSha);
      // 目标变化时产品可以清理临时 checkout，必须留下可检出的完整候选分支。
      if (existsSync(state.candidatePath)) {
        assert.ok(realpathSync(state.candidatePath).startsWith(root + sep));
        assert.equal(git(state.candidatePath, 'rev-parse', 'HEAD'), candidateSha);
        assert.equal(git(state.candidatePath, 'status', '--porcelain'), '');
      }
    } else assert.equal(state.phase, 'PUBLISHED');
    const head = git(workspace, 'rev-parse', 'HEAD');
    if (scenario !== 'drift') assert.equal(head, candidateSha);
    assert.equal(git(workspace, 'status', '--porcelain'), '');
    assert.deepEqual(events().filter(e => e.kind === 'worker'), launches);
    record({ kind: 'verified', runId, head, candidateSha, scope: 'kernel-cli' });
  } finally {
    await orchestrator.shutdown();
    db.close();
  }
}

async function main() {
  const [mode, selected, ...extra] = process.argv.slice(2);
  if (mode === '--kernel-child' && process.send) {
    const args = await new Promise(resolve => process.once('message', resolve));
    process.disconnect();
    return runChild(args);
  }
  const selfCheck = mode === '--self-check';
  if (!(((mode === '--prepare' || selfCheck) && !selected) || (mode === '--real' && cases.includes(selected) && !extra.length))) {
    console.error('用法：node scripts/verify-desktop-recovery.mjs --self-check | --prepare | --real pair|restart|drift');
    process.exitCode = 2;
    return;
  }
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'agentflagship-verification-')));
  const loginHome = homedir();
  // 不继承外层工作树或索引。CLI 自行处理已有登录配置，无需复制任何凭据。
  for (const key of ['GIT_DIR', 'GIT_WORK_TREE', 'GIT_INDEX_FILE', 'GIT_COMMON_DIR', 'GIT_OBJECT_DIRECTORY', 'GIT_ALTERNATE_OBJECT_DIRECTORIES']) {
    assert.ok(!process.env[key], `请从未指定 ${key} 的终端启动验收`);
  }
  Object.assign(process.env, { HOME: root, TMPDIR: root, USERPROFILE: root });
  if (mode === '--prepare') {
    for (const name of cases) fixture(root, name);
    console.log(root);
    return;
  }
  const scenario = selfCheck ? 'restart' : selected;
  const workspace = fixture(root, scenario);
  const baseline = git(workspace, 'rev-parse', 'HEAD');
  const loader = createRequire(new URL('../packages/kernel/package.json', import.meta.url)).resolve('tsx');
  if (!selfCheck) console.log(`内核 CLI 验收 ${scenario}，隔离目录 ${root}`);
  const launch = phase => new Promise((resolve, reject) => {
    const child = fork(script, ['--kernel-child'], {
      cwd: root, execArgv: ['--import', pathToFileURL(loader).href],
      env: selfCheck ? process.env : { ...process.env, CODEX_HOME: process.env.CODEX_HOME || join(loginHome, '.codex'),
        CLAUDE_CONFIG_DIR: process.env.CLAUDE_CONFIG_DIR || join(loginHome, '.claude') },
    });
    child.once('error', reject);
    child.once('exit', (code, signal) => signal ? reject(new Error(`验收进程因 ${signal} 退出`)) : resolve(code));
    child.send({ scenario, workspace, baseline, phase });
  });
  if (selfCheck) {
    assert.equal(await launch('check-create'), 0);
    assert.equal(await launch('check-reopen'), 0);
    rmSync(root, { recursive: true });
    console.log('离线自检通过。两个独立进程已验证 HOME、SQLite、工作树隔离与候选重连。未调用模型。');
    return;
  }
  const code = await launch('initial');
  if (scenario === 'restart') {
    assert.equal(code, checkpoint, '未在首项交付后中断');
    assert.equal(await launch('resume'), 0, '续做未通过');
  } else assert.equal(code, 0, '内核验收未通过');
  const last = readFileSync(join(root, 'events.jsonl'), 'utf8').trim().split('\n').at(-1);
  assert.equal(JSON.parse(last).kind, 'verified');
  if (!selfCheck) console.log(`内核 CLI 验收通过，桌面 UI 仍需单独验收。证据 ${join(root, 'events.jsonl')}`);
}

if (process.argv[1] === script) await main();
