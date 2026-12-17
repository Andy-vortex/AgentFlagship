import { withWorktreeMetadata } from './worktree-queue.js';
import { execFile } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { promisify } from 'node:util';
import type { FileDiffEntry, WorkspaceCommand, WorkspaceCommandStatus } from '@agent-office/shared';
import { getAgentHubRootDir } from '../db/database.js';

const execFileAsync = promisify(execFile);

export interface WorktreeContext {
  /** 是否使用了真实的 Git Worktree 隔离 */
  isGitWorktree: boolean;
  /** 原始工作区路径 */
  workspacePath: string;
  /** 子任务实际执行目录 */
  executionPath: string;
  /** 隔离分支名（仅 Git Worktree 模式） */
  branchName?: string;
  /** 托管运行显式指定的起始提交 */
  baseCommit?: string;
  /** 本次在 worktree 中建立的共享依赖软链相对路径清单（清理/合入前自动移除） */
  sharedLinks?: string[];
  /** .agentoffice.json setupCommands 执行附注 */
  setupNotes?: string[];
}

export interface AgentOfficeProjectConfig {
  worktree?: {
    sharedDirs?: string[];
    setupCommands?: string[];
  };
}

const DEFAULT_SHARED_PATTERNS = [
  'node_modules',
  'packages/*/node_modules',
  'apps/*/node_modules',
  '.venv',
  '.turbo',
  '.next/cache',
];

interface ExecResult {
  ok: boolean;
  stdout: string;
  stderr: string;
}

async function runGit(cwd: string, args: string[]): Promise<ExecResult> {
  try {
    const { stdout, stderr } = await withWorktreeMetadata(cwd, args, () => execFileAsync('git', args, {
      cwd,
      timeout: 15000,
      maxBuffer: 10 * 1024 * 1024,
    }));
    return { ok: true, stdout: stdout ?? '', stderr: stderr ?? '' };
  } catch (err) {
    const error = err as { stdout?: string; stderr?: string; message?: string };
    return {
      ok: false,
      stdout: error.stdout ?? '',
      stderr: error.stderr ?? error.message ?? '',
    };
  }
}

function readAgentOfficeConfig(workspacePath: string): AgentOfficeProjectConfig {
  const cfgPath = path.join(workspacePath, '.agentoffice.json');
  try {
    if (!fs.existsSync(cfgPath)) return {};
    const parsed = JSON.parse(fs.readFileSync(cfgPath, 'utf8')) as AgentOfficeProjectConfig;
    return parsed && typeof parsed === 'object' ? parsed : {};
  } catch {
    return {};
  }
}

function expandSharedDirCandidates(workspacePath: string, customDirs?: string[]): string[] {
  const resolvedRoot = path.resolve(workspacePath);
  const candidates = new Set<string>();

  const tryAddSafeRel = (relPath: string) => {
    const clean = relPath.trim().replace(/\\/g, '/').replace(/^\/+|\/+$/g, '');
    if (!clean || clean === '.' || clean === '.git' || clean.startsWith('.git/')) return;
    if (path.isAbsolute(clean) || clean.split('/').includes('..')) return;
    const abs = path.resolve(resolvedRoot, clean);
    if (abs !== resolvedRoot && !abs.startsWith(`${resolvedRoot}${path.sep}`)) return;
    try {
      const stat = fs.statSync(abs);
      if (stat.isDirectory()) candidates.add(clean);
    } catch {
      // ignore missing path
    }
  };

  for (const pattern of DEFAULT_SHARED_PATTERNS) {
    if (!pattern.includes('*')) {
      tryAddSafeRel(pattern);
      continue;
    }
    const [parentDir, wildcardPart, ...restParts] = pattern.split('/');
    if (wildcardPart !== '*') continue;
    const parentAbs = path.join(resolvedRoot, parentDir);
    if (!fs.existsSync(parentAbs)) continue;
    try {
      const subDirs = fs.readdirSync(parentAbs, { withFileTypes: true });
      for (const entry of subDirs) {
        if (!entry.isDirectory()) continue;
        tryAddSafeRel([parentDir, entry.name, ...restParts].join('/'));
      }
    } catch {
      // ignore read dir errors
    }
  }

  for (const raw of customDirs ?? []) {
    if (typeof raw === 'string') {
      tryAddSafeRel(raw);
    }
  }

  return Array.from(candidates);
}

/** 工作区配置里写好的命令，交给调用方按内容确认。 */
export interface WorkspaceCommandCheck {
  workspaceKey: string;
  source: string;
  origin: string;
  commands: WorkspaceCommand[];
}

export class WorkspaceCommandsNotApprovedError extends Error {
  constructor(readonly check: WorkspaceCommandCheck, readonly status: WorkspaceCommandStatus) {
    super(status === 'refused'
      ? '你之前选择了不执行这个工作区的初始化命令，本次没有执行'
      : '这个工作区的初始化命令需要你确认后才会执行，本次没有执行');
    this.name = 'WorkspaceCommandsNotApprovedError';
  }
}

/** 只保留会真正执行的命令（前 3 条非空），确认的和执行的是同一份。 */
function setupCommandList(commands?: unknown): WorkspaceCommand[] {
  if (!Array.isArray(commands)) return [];
  return commands.slice(0, 3)
    .map((raw) => (typeof raw === 'string' ? raw.trim() : ''))
    .flatMap((command, i) => (command ? [{ name: `setup ${i + 1}`, command }] : []));
}

/**
 * Git Worktree 隔离与 Diff 收集管理器
 */
export class WorktreeManager {
  /**
   * confirmCommands 返回用户对这组命令的确认状态；未提供时一律视为未确认，不执行任何工作区命令。
   */
  constructor(
    private readonly confirmCommands?: (check: WorkspaceCommandCheck) => WorkspaceCommandStatus,
  ) {}

  private getWorktreesBaseDir(): string {
    return path.join(getAgentHubRootDir(), 'worktrees');
  }

  /**
   * 检测目录是否为包含有效 HEAD 的 Git 仓库
   */
  async isGitRepoWithHead(workspacePath: string): Promise<boolean> {
    if (!fs.existsSync(workspacePath)) return false;
    const inside = await runGit(workspacePath, ['rev-parse', '--is-inside-work-tree']);
    if (!inside.ok || inside.stdout.trim() !== 'true') {
      return false;
    }
    const head = await runGit(workspacePath, ['rev-parse', '--verify', 'HEAD']);
    return head.ok;
  }

  /**
   * 为子任务线程创建隔离工作区（Git 仓库使用 git worktree，非 Git 目录使用安全沙箱或工作区）
   */
  async prepareWorktree(
    workspacePath: string,
    sessionId: string,
    threadId: string,
    baseRef?: string,
  ): Promise<WorktreeContext> {
    if (baseRef !== undefined) {
      if (!await this.isGitRepoWithHead(workspacePath)) {
        throw new Error('An explicit base ref requires a Git worktree with a valid HEAD');
      }
      if (![sessionId, threadId].every((id) => /^[a-zA-Z0-9_-]+$/.test(id))) {
        throw new Error('Invalid Git worktree session or thread identifier');
      }
      const base = await runGit(workspacePath, ['rev-parse', '--verify', '--end-of-options', `${baseRef}^{commit}`]);
      if (!base.ok) throw new Error(`Invalid Git worktree base ref: ${base.stderr.trim()}`);
      const baseCommit = base.stdout.trim();
      const executionPath = path.join(this.getWorktreesBaseDir(), sessionId, threadId);
      const branchName = `agentoffice/${threadId}`;
      if (fs.existsSync(executionPath)) throw new Error('The managed Git worktree already exists');
      fs.mkdirSync(path.dirname(executionPath), { recursive: true });
      const added = await runGit(workspacePath, ['worktree', 'add', '-b', branchName, executionPath, baseCommit]);
      if (!added.ok) throw new Error(`Cannot create Git worktree from the explicit base: ${added.stderr.trim()}`);
      // 托管运行不得继承原工作区的可写共享目录或执行其 setupCommands。
      return { isGitWorktree: true, workspacePath, executionPath, branchName, baseCommit };
    }

    const isGit = await this.isGitRepoWithHead(workspacePath);
    if (!isGit) {
      // 非 Git 目录：确保目标目录存在，若不存在则创建安全临时工作目录
      if (fs.existsSync(workspacePath)) {
        return {
          isGitWorktree: false,
          workspacePath,
          executionPath: workspacePath,
        };
      }
      const sandboxDir = path.join(this.getWorktreesBaseDir(), sessionId, threadId);
      fs.mkdirSync(sandboxDir, { recursive: true });
      return {
        isGitWorktree: false,
        workspacePath,
        executionPath: sandboxDir,
      };
    }

    const worktreeDir = path.join(this.getWorktreesBaseDir(), sessionId, threadId);
    const branchName = `agentoffice/${threadId}`;

    // 若之前存在残留 worktree，先安全清理
    if (fs.existsSync(worktreeDir)) {
      await runGit(workspacePath, ['worktree', 'remove', '--force', worktreeDir]);
      if (fs.existsSync(worktreeDir)) {
        await fs.promises.rm(worktreeDir, { recursive: true, force: true });
      }
    }
    await runGit(workspacePath, ['branch', '-D', branchName]);

    fs.mkdirSync(path.dirname(worktreeDir), { recursive: true });
    const added = await runGit(workspacePath, [
      'worktree',
      'add',
      '-b',
      branchName,
      worktreeDir,
      'HEAD',
    ]);

    if (added.ok && fs.existsSync(worktreeDir)) {
      const config = readAgentOfficeConfig(workspacePath);
      const setupCommands = setupCommandList(config.worktree?.setupCommands);
      if (setupCommands.length) {
        const check: WorkspaceCommandCheck = {
          workspaceKey: workspacePath,
          source: '.agentoffice.json',
          origin: '.agentoffice.json 里的 worktree.setupCommands',
          commands: setupCommands,
        };
        const status = this.confirmCommands?.(check) ?? 'pending';
        if (status !== 'approved') {
          await this.cleanupWorktree({ isGitWorktree: true, workspacePath, executionPath: worktreeDir, branchName });
          throw new WorkspaceCommandsNotApprovedError(check, status);
        }
      }
      const sharedLinks = await this.linkSharedDirs(
        workspacePath,
        worktreeDir,
        config.worktree?.sharedDirs
      );
      const setupNotes = await this.runSetupCommands(worktreeDir, setupCommands);
      return {
        isGitWorktree: true,
        workspacePath,
        executionPath: worktreeDir,
        branchName,
        ...(sharedLinks.length > 0 ? { sharedLinks } : {}),
        ...(setupNotes.length > 0 ? { setupNotes } : {}),
      };
    }

    // 若创建 worktree 失败，回退至原工作区执行
    return {
      isGitWorktree: false,
      workspacePath,
      executionPath: workspacePath,
    };
  }

  private async linkSharedDirs(
    workspacePath: string,
    worktreeDir: string,
    customSharedDirs?: string[]
  ): Promise<string[]> {
    const relDirs = expandSharedDirCandidates(workspacePath, customSharedDirs);
    if (relDirs.length === 0) return [];

    const linked: string[] = [];
    for (const rel of relDirs) {
      const srcAbs = path.resolve(workspacePath, rel);
      const dstAbs = path.resolve(worktreeDir, rel);
      if (!dstAbs.startsWith(`${path.resolve(worktreeDir)}${path.sep}`)) continue;
      // 若 worktree 中已存在受 Git 跟踪的文件或目录，绝不覆盖
      if (fs.existsSync(dstAbs)) continue;

      try {
        fs.mkdirSync(path.dirname(dstAbs), { recursive: true });
        fs.symlinkSync(srcAbs, dstAbs, 'dir');
        linked.push(rel);
      } catch {
        // 忽略权限或系统不支持符号链接的情况
      }
    }

    if (linked.length > 0) {
      await this.appendToGitInfoExclude(worktreeDir, linked);
    }
    return linked;
  }

  private async appendToGitInfoExclude(worktreeDir: string, relPaths: string[]): Promise<void> {
    const res = await runGit(worktreeDir, ['rev-parse', '--git-path', 'info/exclude']);
    if (!res.ok || !res.stdout.trim()) return;
    const excludePath = path.resolve(worktreeDir, res.stdout.trim());
    try {
      fs.mkdirSync(path.dirname(excludePath), { recursive: true });
      const existing = fs.existsSync(excludePath) ? fs.readFileSync(excludePath, 'utf8') : '';
      const existingLines = new Set(existing.split(/\r?\n/).map((l) => l.trim()));
      const additions: string[] = [];
      for (const rel of relPaths) {
        const anchored = `/${rel}`;
        if (!existingLines.has(anchored) && !existingLines.has(rel)) {
          additions.push(anchored);
        }
      }
      if (additions.length > 0) {
        const prefix = existing && !existing.endsWith('\n') ? '\n' : '';
        fs.appendFileSync(excludePath, `${prefix}${additions.join('\n')}\n`, 'utf8');
      }
    } catch {
      // 忽略 exclude 写入异常
    }
  }

  private async runSetupCommands(
    worktreeDir: string,
    commands: WorkspaceCommand[]
  ): Promise<string[]> {
    if (commands.length === 0) return [];
    const notes: string[] = [];
    const shell = process.platform === 'win32' ? 'cmd.exe' : '/bin/sh';
    for (const { command: cmd } of commands) {
      try {
        const args = process.platform === 'win32' ? ['/c', cmd] : ['-c', cmd];
        await execFileAsync(shell, args, {
          cwd: worktreeDir,
          timeout: 30_000,
          maxBuffer: 1024 * 1024,
        });
        notes.push(`setup OK: ${cmd.slice(0, 60)}`);
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        notes.push(`setup failed (${cmd.slice(0, 40)}): ${msg.slice(0, 100)}`);
      }
    }
    return notes;
  }

  private async unlinkSharedDirs(ctx: WorktreeContext): Promise<void> {
    if (!ctx.sharedLinks || ctx.sharedLinks.length === 0) return;
    const resolvedExec = path.resolve(ctx.executionPath);
    for (const rel of ctx.sharedLinks) {
      const target = path.resolve(resolvedExec, rel);
      if (!target.startsWith(`${resolvedExec}${path.sep}`)) continue;
      try {
        const lstat = fs.lstatSync(target);
        if (lstat.isSymbolicLink()) {
          await fs.promises.unlink(target);
        }
      } catch {
        // 已不存在或已清理时忽略
      }
    }
  }

  /**
   * 收集任务执行目录的变更统计与逐文件 Unified Diff
   */
  async collectDiff(ctx: WorktreeContext): Promise<FileDiffEntry[]> {
    const targetDir = ctx.executionPath;
    if (!fs.existsSync(targetDir)) return [];

    const isGit = await this.isGitRepoWithHead(targetDir);
    if (!isGit) {
      return [];
    }

    // 标记新产生的未跟踪文件，使其进入 git diff 统计范围（严格跳过共享软链）
    const sharedSet = new Set(ctx.sharedLinks ?? []);
    const isSharedPath = (rel: string) =>
      sharedSet.has(rel) ||
      Array.from(sharedSet).some((link) => rel.startsWith(`${link}/`));

    const untrackedRes = await runGit(targetDir, [
      '-c','core.quotePath=false','ls-files',
      '--others',
      '--exclude-standard',
    ]);
    const untrackedFiles = untrackedRes.ok
      ? untrackedRes.stdout
          .split(/\r?\n/)
          .map((s) => s.trim())
          .filter((s) => Boolean(s) && !isSharedPath(s))
      : [];

    for (const file of untrackedFiles) {
      await runGit(targetDir, ['add', '-N', '--', file]);
    }

    const numstatRes = await runGit(targetDir, ['-c','core.quotePath=false','diff','--no-renames', '--numstat', 'HEAD']);
    if (!numstatRes.ok || !numstatRes.stdout.trim()) {
      return [];
    }

    const statusRes = await runGit(targetDir, ['-c','core.quotePath=false','diff','--no-renames', '--name-status', 'HEAD']);
    const statusMap = new Map<string, 'added' | 'modified' | 'deleted'>();
    if (statusRes.ok) {
      for (const line of statusRes.stdout.split(/\r?\n/)) {
        const trimmed = line.trim();
        if (!trimmed) continue;
        const [code, ...fileParts] = trimmed.split('\t');
        const filePath = fileParts[fileParts.length - 1];
        if (!filePath) continue;
        if (code.startsWith('A')) statusMap.set(filePath, 'added');
        else if (code.startsWith('D')) statusMap.set(filePath, 'deleted');
        else statusMap.set(filePath, 'modified');
      }
    }

    const entries: FileDiffEntry[] = [];
    for (const line of numstatRes.stdout.split(/\r?\n/)) {
      const trimmed = line.trim();
      if (!trimmed) continue;
      const parts = trimmed.split('\t');
      if (parts.length < 3) continue;
      const addCount = parts[0] === '-' ? 0 : Number.parseInt(parts[0], 10) || 0;
      const delCount = parts[1] === '-' ? 0 : Number.parseInt(parts[1], 10) || 0;
      const filePath = parts.slice(2).join('\t');
      if (isSharedPath(filePath)) continue;

      const fileDiffRes = await runGit(targetDir, [
        'diff',
        '--unified=3',
        'HEAD',
        '--',
        filePath,
      ]);

      entries.push({
        path: filePath,
        additions: addCount,
        deletions: delCount,
        status: statusMap.get(filePath) ?? 'modified',
        diff: fileDiffRes.ok ? fileDiffRes.stdout.slice(0, 20000) : '',
      });
    }

    return entries;
  }

  /**
   * 验收通过后：将 worktree 改动安全合入主工作区并清理临时 worktree/分支
   */
  async finalizeAndCleanup(ctx: WorktreeContext): Promise<{ merged: boolean; note?: string }> {
    if (!ctx.isGitWorktree || !ctx.branchName) {
      return { merged: false };
    }

    let merged = false;
    let note: string | undefined;

    try {
      // 提交前先行移除共享软链，确保绝不误把软链打进 git commit
      await this.unlinkSharedDirs(ctx);

      // 检查 worktree 内是否有未提交变更或新增 commit
      const statusRes = await runGit(ctx.executionPath, ['status', '--porcelain']);
      const hasWorkingChanges = statusRes.ok && statusRes.stdout.trim().length > 0;

      if (hasWorkingChanges) {
        await runGit(ctx.executionPath, ['add', '-A']);
        const commitRes = await runGit(ctx.executionPath, [
          'commit',
          '-m',
          `chore(agentoffice): apply ${ctx.branchName}`,
        ]);
        if (!commitRes.ok) {
          note = '临时分支提交跳过（可能未配置 git user）';
        }
      }

      const aheadRes = await runGit(ctx.workspacePath, [
        'rev-list',
        '--count',
        `HEAD..${ctx.branchName}`,
      ]);
      const aheadCount = Number.parseInt(aheadRes.stdout.trim(), 10) || 0;

      if (aheadCount > 0) {
        // 检查主工作区是否干净，避免覆盖用户未提交内容
        const mainStatus = await runGit(ctx.workspacePath, ['status', '--porcelain']);
        if (mainStatus.ok && mainStatus.stdout.trim().length === 0) {
          const mergeRes = await runGit(ctx.workspacePath, [
            'merge',
            '--no-edit',
            ctx.branchName,
          ]);
          merged = mergeRes.ok;
          if (!mergeRes.ok) {
            await runGit(ctx.workspacePath, ['merge', '--abort']);
            note = `自动合并存在冲突，已保留分支 ${ctx.branchName}`;
            return { merged: false, note };
          }
        } else {
          note = `主工作区存在未提交改动，已保留变更分支 ${ctx.branchName}`;
          return { merged: false, note };
        }
      }

      // 安全清理临时 worktree 与分支
      await this.cleanupWorktree(ctx);
      return { merged, note };
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      return { merged: false, note: message };
    }
  }

  /**
   * 仅清理临时 worktree 与分支（任务失败或终止时调用）
   */
  async cleanupWorktree(ctx: WorktreeContext): Promise<void> {
    if (!ctx.isGitWorktree) return;
    await this.unlinkSharedDirs(ctx);
    await runGit(ctx.workspacePath, ['worktree', 'remove', '--force', ctx.executionPath]);
    if (fs.existsSync(ctx.executionPath)) {
      await fs.promises.rm(ctx.executionPath, { recursive: true, force: true }).catch(() => {});
    }
    if (ctx.branchName) {
      await runGit(ctx.workspacePath, ['branch', '-D', ctx.branchName]);
    }
  }

  /**
   * 清理指定会话在 ~/.agenthub/worktrees/<sessionId> 下的所有残留工作树目录
   */
  async cleanupSessionWorktrees(sessionId: string): Promise<void> {
    if (!sessionId || sessionId.includes('/') || sessionId.includes('\\') || sessionId.includes('..')) {
      return;
    }
    const baseDir = path.resolve(this.getWorktreesBaseDir());
    const sessionDir = path.resolve(baseDir, sessionId);
    if (!sessionDir.startsWith(`${baseDir}${path.sep}`)) return;
    if (!fs.existsSync(sessionDir)) return;

    try {
      const entries = await fs.promises.readdir(sessionDir, { withFileTypes: true });
      for (const entry of entries) {
        if (!entry.isDirectory()) continue;
        const threadDir = path.join(sessionDir, entry.name);
        if (fs.existsSync(path.join(threadDir, '.git'))) {
          await runGit(threadDir, ['worktree', 'remove', '--force', threadDir]).catch(() => {});
        }
      }
      await fs.promises.rm(sessionDir, { recursive: true, force: true }).catch(() => {});
    } catch {
      // 忽略单次清理异常
    }
  }

  /**
   * 清理 ~/.agenthub/worktrees/ 中的孤儿或空残留目录
   */
  async pruneStaleWorktrees(activeSessionIds?: Set<string>): Promise<number> {
    const baseDir = path.resolve(this.getWorktreesBaseDir());
    if (!fs.existsSync(baseDir)) return 0;

    let removedCount = 0;
    const now = Date.now();
    const staleThresholdMs = 24 * 60 * 60 * 1000;

    try {
      const sessionEntries = await fs.promises.readdir(baseDir, { withFileTypes: true });
      for (const entry of sessionEntries) {
        const target = path.resolve(baseDir, entry.name);
        if (!target.startsWith(`${baseDir}${path.sep}`)) continue;

        if (!entry.isDirectory()) {
          await fs.promises.rm(target, { force: true }).catch(() => {});
          removedCount++;
          continue;
        }

        const isActive = activeSessionIds ? activeSessionIds.has(entry.name) : false;
        const subEntries = await fs.promises.readdir(target).catch(() => []);
        if (subEntries.length === 0) {
          await fs.promises.rm(target, { recursive: true, force: true }).catch(() => {});
          removedCount++;
          continue;
        }

        if (!isActive) {
          const stat = await fs.promises.stat(target).catch(() => null);
          const isOldOrMissingActiveSet =
            Boolean(activeSessionIds) || (stat !== null && now - stat.mtimeMs > staleThresholdMs);
          if (isOldOrMissingActiveSet) {
            await this.cleanupSessionWorktrees(entry.name);
            removedCount++;
          }
        }
      }
    } catch {
      return removedCount;
    }

    return removedCount;
  }
}
