import { deleteBranch, withWorktreeMetadata } from './worktree-queue.js';
import { execFile } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { promisify } from 'node:util';
import type { FileDiffEntry, WorkspaceCommand, WorkspaceCommandStatus } from '@agent-office/shared';
import { getAgentHubRootDir } from '../db/database.js';
import { unsafeWorkspaceCommands } from '../db/consent-store.js';
import { appendKernelLog } from '../utils/logger.js';
import { processesInside } from './process-probe.js';
import { isRunCandidatePath } from './run-integration.js';
import { WorktreeQuarantine, type QuarantineEntry } from './worktree-quarantine.js';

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
    const error = err as { stdout?: string; stderr?: string; message?: string; code?: unknown; signal?: unknown };
    // A Git process that is ended from outside, or that fails without writing anything, leaves
    // stderr empty; report the exit status instead so the failure still explains itself.
    const stderr = error.stderr?.trim()
      ? error.stderr
      : `${error.message?.trim() || 'git failed'} (exit ${String(error.code)}${error.signal ? `, signal ${String(error.signal)}` : ''})`;
    return {
      ok: false,
      stdout: error.stdout ?? '',
      stderr,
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

/** How a confirmed setup command is handed to the platform shell. */
export interface SetupShellCommand {
  file: string;
  args: string[];
  windowsVerbatimArguments?: boolean;
}

/**
 * Runs one setup command through the shell exactly as written, the way Node's own `shell: true`
 * does. On Windows the command goes to cmd.exe verbatim between one pair of quotes that `/s`
 * strips again; passed as an ordinary argument, Node would escape its inner quotes with
 * backslashes, which cmd.exe does not understand, and a command with quotes would run as
 * something other than what was confirmed.
 */
export function setupShellCommand(
  command: string, platform: NodeJS.Platform = process.platform, comspec = process.env.ComSpec,
): SetupShellCommand {
  if (platform !== 'win32') return { file: '/bin/sh', args: ['-c', command] };
  return { file: comspec || 'cmd.exe', args: ['/d', '/s', '/c', `"${command}"`], windowsVerbatimArguments: true };
}

export interface WorktreeManagerOptions {
  /** 隔离清单；默认只在内存中保存。 */
  quarantine?: WorktreeQuarantine;
  /** 返回用户对这组工作区命令的确认状态；未提供时一律视为未确认，不执行任何工作区命令。 */
  confirmCommands?: (check: WorkspaceCommandCheck) => WorkspaceCommandStatus;
}

/** 需要隔离的工作树位置。 */
export interface QuarantineTarget {
  executionPath: string;
  workspacePath: string;
  branchName?: string;
}

/** 同一线程最多尝试多少个候选目录（原目录被隔离时改用带序号的新目录）。 */
const MAX_SLOT_CANDIDATES = 50;

/**
 * Git Worktree 隔离与 Diff 收集管理器
 */
export class WorktreeManager {
  readonly quarantine: WorktreeQuarantine;
  private readonly confirmCommands?: (check: WorkspaceCommandCheck) => WorkspaceCommandStatus;

  constructor(options: WorktreeManagerOptions = {}) {
    this.quarantine = options.quarantine ?? new WorktreeQuarantine();
    this.confirmCommands = options.confirmCommands;
  }

  private getWorktreesBaseDir(): string {
    return path.join(getAgentHubRootDir(), 'worktrees');
  }

  /**
   * 只有内核托管目录（worktrees 根目录之下）才会被隔离、清理或复用；
   * 运行集成的候选工作树（系统临时目录下 agentoffice-run-*\/checkout）也可被隔离。
   */
  private isManagedPath(target: string): boolean {
    const base = path.resolve(this.getWorktreesBaseDir());
    return path.resolve(target).startsWith(`${base}${path.sep}`) || isRunCandidatePath(target);
  }

  isQuarantined(target: string): boolean {
    return this.quarantine.has(target);
  }

  /** 把工作树加入隔离清单：此后不再清理或复用，返工改用新目录。 */
  quarantineWorktree(target: QuarantineTarget, reason: string, pids: number[]): boolean {
    if (!this.isManagedPath(target.executionPath)) return false;
    const entry: QuarantineEntry = {
      path: target.executionPath, workspacePath: target.workspacePath,
      ...(target.branchName ? { branchName: target.branchName } : {}),
      reason, pids, at: Date.now(),
    };
    this.quarantine.add(entry);
    appendKernelLog('WARN', 'WORKTREE', `工作树已隔离：${target.executionPath}；${reason}；存活 PID：${pids.join(', ') || '无'}`);
    return true;
  }

  /**
   * 清理或准备工作树之前检查是否仍有进程停留在其中：只报告，从不结束这些进程，
   * 发现时按退出未确认处理并隔离该目录。返回 true 表示目录已被隔离、不能使用。
   */
  private async guardOccupied(target: QuarantineTarget, action: string): Promise<boolean> {
    if (this.isQuarantined(target.executionPath)) {
      appendKernelLog('WARN', 'WORKTREE', `工作树处于隔离中，跳过${action}：${target.executionPath}`);
      return true;
    }
    const pids = await processesInside(target.executionPath);
    if (pids === null) {
      appendKernelLog('WARN', 'WORKTREE', `无法检查工作树内的进程，按原流程${action}：${target.executionPath}`);
      return false;
    }
    if (pids.length === 0) return false;
    appendKernelLog('WARN', 'WORKTREE', `${action}前发现进程仍停留在工作树内（仅报告，未结束）：PID ${pids.join(', ')}`);
    return this.quarantineWorktree(target, `${action}前发现进程仍停留在工作树内`, pids);
  }

  /**
   * 运行集成移除候选工作树之前的占用检查（与清理托管工作树同一规则）：
   * 目录内仍有进程时只报告、不结束，并隔离该目录。返回 true 表示已隔离、不得移除。
   */
  guardCandidateRemoval(target: { executionPath: string; workspacePath: string }): Promise<boolean> {
    return this.guardOccupied(target, '移除候选工作树');
  }

  /** 选出可用的执行目录：跳过已隔离或仍有进程停留的目录。 */
  private async pickSlot(workspacePath: string, sessionId: string, threadId: string): Promise<{ dir: string; branchName: string }> {
    for (let i = 1; i <= MAX_SLOT_CANDIDATES; i++) {
      const id = i === 1 ? threadId : `${threadId}-r${i}`;
      const dir = path.join(this.getWorktreesBaseDir(), sessionId, id);
      const branchName = `agentoffice/${id}`;
      if (this.isQuarantined(dir)) continue;
      if (fs.existsSync(dir) && await this.guardOccupied({ executionPath: dir, workspacePath, branchName }, '准备')) continue;
      return { dir, branchName };
    }
    throw new Error('同一线程的工作树目录均处于隔离中');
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
      const { dir: executionPath, branchName } = await this.pickSlot(workspacePath, sessionId, threadId);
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
      const { dir: sandboxDir } = await this.pickSlot(workspacePath, sessionId, threadId);
      fs.mkdirSync(sandboxDir, { recursive: true });
      return {
        isGitWorktree: false,
        workspacePath,
        executionPath: sandboxDir,
      };
    }

    const { dir: worktreeDir, branchName } = await this.pickSlot(workspacePath, sessionId, threadId);

    // 若之前存在残留 worktree，先安全清理
    if (fs.existsSync(worktreeDir)) {
      await runGit(workspacePath, ['worktree', 'remove', '--force', worktreeDir]);
      if (fs.existsSync(worktreeDir)) {
        await fs.promises.rm(worktreeDir, { recursive: true, force: true });
      }
    }
    await deleteBranch(workspacePath, branchName).catch(() => {});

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
        const unsafe = unsafeWorkspaceCommands(check);
        if (unsafe) {
          await this.cleanupWorktree({ isGitWorktree: true, workspacePath, executionPath: worktreeDir, branchName });
          throw unsafe;
        }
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
    for (const { command: cmd } of commands) {
      try {
        const shell = setupShellCommand(cmd);
        await execFileAsync(shell.file, shell.args, {
          cwd: worktreeDir,
          timeout: 30_000,
          maxBuffer: 1024 * 1024,
          windowsHide: true,
          windowsVerbatimArguments: shell.windowsVerbatimArguments,
        });
        notes.push(`setup OK: ${cmd.slice(0, 60)}`);
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        notes.push(`setup failed (${cmd.slice(0, 40)}): ${msg.slice(0, 100)}`);
      }
    }
    return notes;
  }

  private async unlinkSharedDirs(ctx: Pick<WorktreeContext, 'executionPath' | 'sharedLinks'>): Promise<void> {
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
   * 仅清理临时 worktree 与分支（任务失败或终止时调用）。
   * 已隔离或仍有进程停留的目录不清理，返回 false。
   */
  async cleanupWorktree(ctx: WorktreeContext): Promise<boolean> {
    if (!ctx.isGitWorktree) return true;
    if (await this.guardOccupied(ctx, '清理')) return false;
    await this.removeWorktree(ctx);
    return true;
  }

  private async removeWorktree(ctx: Pick<WorktreeContext, 'workspacePath' | 'executionPath' | 'branchName' | 'sharedLinks'>): Promise<void> {
    await this.unlinkSharedDirs(ctx);
    await runGit(ctx.workspacePath, ['worktree', 'remove', '--force', ctx.executionPath]);
    if (fs.existsSync(ctx.executionPath)) {
      await fs.promises.rm(ctx.executionPath, { recursive: true, force: true }).catch(() => {});
    }
    if (ctx.branchName) {
      await deleteBranch(ctx.workspacePath, ctx.branchName).catch(() => {});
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
      const kept: string[] = [];
      for (const entry of entries) {
        if (!entry.isDirectory()) continue;
        const threadDir = path.join(sessionDir, entry.name);
        // 隔离中或仍有进程停留的目录保持原样。
        if (await this.guardOccupied({ executionPath: threadDir, workspacePath: threadDir }, '清理')) {
          kept.push(entry.name);
          continue;
        }
        if (fs.existsSync(path.join(threadDir, '.git'))) {
          await runGit(threadDir, ['worktree', 'remove', '--force', threadDir]).catch(() => {});
        }
      }
      if (kept.length === 0) {
        await fs.promises.rm(sessionDir, { recursive: true, force: true }).catch(() => {});
      } else {
        for (const entry of entries) {
          if (kept.includes(entry.name)) continue;
          await fs.promises.rm(path.join(sessionDir, entry.name), { recursive: true, force: true }).catch(() => {});
        }
      }
    } catch {
      // 忽略单次清理异常
    }
  }

  /**
   * 内核启动时检查隔离清单：目录内已无进程的回收清理并移出清单，其余继续隔离。
   */
  async reclaimQuarantined(): Promise<{ reclaimed: string[]; kept: string[] }> {
    const reclaimed: string[] = [];
    const kept: string[] = [];
    for (const entry of this.quarantine.list()) {
      if (!fs.existsSync(entry.path)) {
        this.quarantine.remove(entry.path);
        reclaimed.push(entry.path);
        appendKernelLog('INFO', 'WORKTREE', `隔离目录已不存在，移出清单：${entry.path}`);
        continue;
      }
      const pids = await processesInside(entry.path);
      if (pids === null || pids.length > 0) {
        kept.push(entry.path);
        appendKernelLog('WARN', 'WORKTREE', pids === null
          ? `无法检查隔离目录内的进程，继续隔离：${entry.path}`
          : `隔离目录内仍有进程（仅报告，未结束），继续隔离：${entry.path}；PID ${pids.join(', ')}`);
        continue;
      }
      if (fs.existsSync(entry.workspacePath)) {
        await this.removeWorktree({ workspacePath: entry.workspacePath, executionPath: entry.path, branchName: entry.branchName });
      } else {
        await fs.promises.rm(entry.path, { recursive: true, force: true }).catch(() => {});
      }
      if (fs.existsSync(entry.path)) {
        kept.push(entry.path);
        appendKernelLog('WARN', 'WORKTREE', `隔离目录回收失败，继续隔离：${entry.path}`);
        continue;
      }
      // 候选工作树位于专用临时目录中，回收后一并移除已空的临时目录（非空时保留）。
      if (isRunCandidatePath(entry.path)) await fs.promises.rmdir(path.dirname(entry.path)).catch(() => {});
      this.quarantine.remove(entry.path);
      reclaimed.push(entry.path);
      appendKernelLog('INFO', 'WORKTREE', `隔离目录内已无进程，已回收：${entry.path}`);
    }
    return { reclaimed, kept };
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
