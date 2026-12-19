import { isRegisteredWorktree } from './git-paths.js';
import { deleteBranch, withWorktreeMetadata } from './worktree-queue.js';
import { execFile } from 'node:child_process';
import { realpathSync } from 'node:fs';
import { lstat, mkdtemp, realpath, rmdir } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import type { WorktreeContext } from './worktree-manager.js';

const execFileAsync = promisify(execFile);

export class DeliveryChangedError extends Error {
  constructor(readonly files: string[]) {
    super('Delivered files changed in a subsequent Git integration');
    this.name = 'DeliveryChangedError';
  }
}

/**
 * 移除候选工作树之前的占用检查：目录内仍有进程停留时只报告、不结束，并隔离该目录。
 * 返回 true 表示目录已被隔离，不得移除。
 */
export type CandidateRemovalGuard = (target: { executionPath: string; workspacePath: string }) => Promise<boolean>;

const CANDIDATE_SCRATCH_PREFIX = 'agentoffice-run-';

/** 判断路径是否为 RunIntegration 创建的候选工作树（系统临时目录下 agentoffice-run-*\/checkout）。 */
export function isRunCandidatePath(target: string): boolean {
  const resolved = path.resolve(target);
  const scratch = path.dirname(resolved);
  if (path.basename(resolved) !== 'checkout' || !path.basename(scratch).startsWith(CANDIDATE_SCRATCH_PREFIX)) return false;
  const parent = path.dirname(scratch);
  const tmp = os.tmpdir();
  let realTmp = tmp;
  try { realTmp = realpathSync(tmp); } catch { /* 临时目录不可解析时只比较原始路径 */ }
  return parent === path.resolve(tmp) || parent === path.resolve(realTmp);
}

export interface RecoveryGitBase {
  workspace: string;
  repository: string;
  originalBranch: string;
  originalSha: string;
}

export interface RecoveryGitCandidate extends RecoveryGitBase {
  candidateBranch: string;
  candidatePath: string;
  candidateSha: string;
}

async function git(cwd: string, ...args: string[]): Promise<string> {
  const { stdout } = await withWorktreeMetadata(cwd, args, () => execFileAsync('git', args, {
    cwd,
    timeout: 30_000,
    maxBuffer: 10 * 1024 * 1024,
    windowsHide: true,
  }));
  return stdout;
}

function detail(error: unknown): string {
  if (error instanceof Error) {
    return (error as Error & { stderr?: string }).stderr?.trim() || error.message;
  }
  return String(error);
}

function paths(output: string): string[] {
  return output.split('\0').filter(Boolean);
}

function gitPathLine(output: string): string {
  return output.replace(/\r?\n$/, '');
}

function head(cwd: string): Promise<string> {
  return git(cwd, 'rev-parse', '--verify', 'HEAD').then((out) => out.trim());
}

function checkedOutBranch(cwd: string): Promise<string> {
  return git(cwd, 'symbolic-ref', '--quiet', 'HEAD').then((out) => out.trim());
}

async function isClean(cwd: string): Promise<boolean> {
  return !await git(cwd, '--no-optional-locks', 'status', '--porcelain=v1', '-z', '--untracked-files=all', '--ignore-submodules=none');
}

async function commonDir(cwd: string): Promise<string> {
  return realpath(gitPathLine(await git(cwd, 'rev-parse', '--path-format=absolute', '--git-common-dir')));
}

async function assertAncestor(cwd: string, base: string, tip: string): Promise<void> {
  try {
    await git(cwd, 'merge-base', '--is-ancestor', base, tip);
  } catch (error) {
    throw new Error(`Git history does not descend from the expected base: ${detail(error)}`, { cause: error });
  }
}

function normalizeScope(entries?: string[]): string[] | undefined {
  return entries?.map((entry) => {
    const normalized = entry.replace(/\\/g, '/').replace(/^\.\//, '').replace(/\/+$/, '');
    if (!normalized || normalized.includes('\0') || normalized.startsWith('/') || /^[a-z]:/i.test(normalized) ||
        normalized.split('/').some((segment) => ['', '.', '..', '.git'].includes(segment.toLowerCase()))) {
      throw new Error(`Invalid write scope: ${JSON.stringify(entry)}`);
    }
    return normalized;
  });
}

function assertScope(changed: string[], scope?: string[]): void {
  if (!scope) return;
  const outside = changed.find((file) => !scope.some((entry) => file === entry || file.startsWith(`${entry}/`)));
  if (outside !== undefined) throw new Error(`Path outside write scope: ${JSON.stringify(outside)}`);
}

async function assertHistoryScope(cwd: string, base: string, tip: string, scope?: string[]): Promise<void> {
  if (!scope || base === tip) return;
  // 检查整个即将合入的历史，而不只检查生成树的最终差异。关闭 rename 检测以同时验证移动前后的路径。
  const changed = await git(cwd, 'log', '--format=', '--name-only', '-z', '--no-renames', '-m', `${base}..${tip}`, '--');
  assertScope(paths(changed), scope);
}

async function assertCommits(cwd: string, ...shas: string[]): Promise<void> {
  await Promise.all([...new Set(shas)].map(async (sha) => {
    if (!/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(sha) ||
        (await git(cwd, 'rev-parse', '--verify', '--end-of-options', `${sha}^{commit}`)).trim() !== sha) {
      throw new Error('Expected an exact Git commit SHA');
    }
  }));
}

/** 仅信任原仓库登记的工作树根目录，不能从子目录或另一仓库接管同名分支。 */
async function registeredHead(input: Pick<RecoveryGitBase, 'workspace' | 'repository'>, cwd: string, ref: string): Promise<string> {
  const [repository, branch, sha, worktrees] = await Promise.all([
    commonDir(cwd), checkedOutBranch(cwd), head(cwd),
    git(input.workspace, 'worktree', 'list', '--porcelain', '-z'),
  ]);
  const registered = isRegisteredWorktree(worktrees, cwd, [`branch ${ref}`, `HEAD ${sha}`]);
  if (repository !== input.repository || !registered || branch !== ref || !ref.startsWith('refs/heads/')) {
    throw new Error('Git repository, worktree or branch does not match the recovery record');
  }
  return sha;
}

async function changedPaths(cwd: string, from: string, to: string): Promise<string[]> {
  if (from === to) return [];
  return paths(await git(cwd, 'diff', '--no-ext-diff', '--no-textconv', '--name-only', '-z', '--no-renames',
    '--ignore-submodules=none', from, to, '--'));
}

async function historyPaths(cwd: string, from: string, to: string): Promise<string[]> {
  if (from === to) return [];
  // 合并提交只比较集成前的第一父提交，避免把其他并行任务的成果算进本次交付。
  return paths(await git(cwd, 'log', '--format=', '--name-only', '-z', '--no-renames',
    '--diff-merges=first-parent', `${from}..${to}`, '--'));
}

async function attemptPreview(cwd: string, base: string, untracked: string[]): Promise<string> {
  const limit = 8192;
  const tooLarge = '差异超过 8 KiB，请在本地工作树查看。';
  try {
    const { stdout } = await execFileAsync('git', [
      '--no-optional-locks', 'diff', '--no-ext-diff', '--no-textconv', '--no-color', base, '--',
    ], { cwd, timeout: 30_000, maxBuffer: limit, windowsHide: true });
    const preview = stdout + untracked.map((file) => `?? ${JSON.stringify(file)}\n`).join('');
    return Buffer.byteLength(preview) > limit ? tooLarge : preview;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ERR_CHILD_PROCESS_STDIO_MAXBUFFER') return tooLarge;
    throw error;
  }
}

/** 一个托管运行拥有的 Git 候选分支；只有 publish 会尝试更新原工作区。 */
export class RunIntegration {
  private queue: Promise<void> = Promise.resolve();
  private integratedSha: string;
  private worktreeRemoved = false;
  private closed = false;

  private constructor(
    readonly workspace: string,
    readonly repository: string,
    readonly originalBranch: string,
    readonly originalHead: string,
    readonly candidateBranch: string,
    readonly executionPath: string,
    private readonly scratch: string,
  ) {
    this.integratedSha = originalHead;
  }

  static async open(workspacePath: string, runId: string): Promise<RunIntegration> {
    const workdir = await realpath(workspacePath);
    const workspace = await realpath(gitPathLine(await git(workdir, 'rev-parse', '--show-toplevel')));
    const [repository, originalBranch, originalHead] = await Promise.all([
      commonDir(workspace),
      checkedOutBranch(workspace).catch((error) => { throw new Error(`Cannot start on a detached Git HEAD: ${detail(error)}`); }),
      head(workspace),
    ]);
    const scratch = await realpath(await mkdtemp(path.join(os.tmpdir(), CANDIDATE_SCRATCH_PREFIX)));
    const executionPath = path.join(scratch, 'checkout');
    const safeId = runId.replace(/[^a-zA-Z0-9_-]/g, '-').slice(0, 32) || 'run';
    const candidateBranch = `agentoffice/run-${safeId}-${path.basename(scratch).slice(-6)}`;
    try {
      await git(workspace, 'worktree', 'add', '-b', candidateBranch, executionPath, originalHead);
    } catch (error) {
      await rmdir(scratch).catch(() => {});
      throw new Error(`Cannot create Git candidate worktree: ${detail(error)}`, { cause: error });
    }
    return new RunIntegration(workspace, repository, originalBranch, originalHead, candidateBranch, executionPath, scratch);
  }

  static async targetHead(input: RecoveryGitBase): Promise<string> {
    return registeredHead(input, await realpath(input.workspace), input.originalBranch);
  }

  static async checkTarget(input: RecoveryGitBase): Promise<string> {
    const workspace = await realpath(input.workspace);
    const current = await registeredHead(input, workspace, input.originalBranch);
    if (!await isClean(workspace)) throw new Error('Original Git worktree has uncommitted changes');
    return current;
  }

  static async verifyLanding(input: RecoveryGitBase, expected: string): Promise<void> {
    try {
      await assertCommits(input.workspace, input.originalSha, expected);
      await assertAncestor(input.workspace, input.originalSha, expected);
      const head = await RunIntegration.checkTarget(input);
      if (head === expected && head !== input.originalSha) return;
      if (head === input.originalSha) throw new Error('目标仍在基线，请先手动快进到候选提交。');
      throw new Error('目标提交已变化，压缩合并或其他提交不能沿用验收，请重新验证。');
    } catch (error) {
      const message = error instanceof Error ? error.message : '';
      if (message.startsWith('目标')) throw error;
      throw new Error(message.includes('uncommitted') ? '原目录有草稿，请先自行保存并清理。' : '仓库、分支或提交链不匹配，请重新核对。', { cause: error });
    }
  }

  static async reconnect(input: RecoveryGitCandidate): Promise<RunIntegration> {
    const { repository, originalBranch, originalSha, candidatePath, candidateBranch, candidateSha } = input;
    const workspace = await realpath(input.workspace);
    const scratch = path.dirname(candidatePath);
    // close() 仅能清理由 open() 创建的候选和临时目录。
    if (candidatePath === workspace || path.basename(candidatePath) !== 'checkout' ||
        !path.basename(scratch).startsWith('agentoffice-run-') || !candidateBranch.startsWith('agentoffice/run-') ||
        !candidateBranch.endsWith(`-${path.basename(scratch).slice(-6)}`)) {
      throw new Error('Unexpected Git candidate worktree path or branch');
    }
    await RunIntegration.checkTarget({ ...input, workspace });
    const run = new RunIntegration(workspace, repository, originalBranch, originalSha, candidateBranch, candidatePath, scratch);
    run.integratedSha = candidateSha;
    await run.checkRecoveryCandidate();
    return run;
  }

  private async checkRecoveryCandidate(): Promise<void> {
    if (this.closed || this.worktreeRemoved) throw new Error('Git candidate worktree is closed');
    if (await realpath(this.executionPath) !== this.executionPath) throw new Error('Git candidate worktree path changed');
    const candidate = await registeredHead(this, this.executionPath, `refs/heads/${this.candidateBranch}`);
    if (candidate !== this.integratedSha || !await isClean(this.executionPath)) {
      throw new Error('Git candidate HEAD or worktree changed since the last integration');
    }
    await assertCommits(this.executionPath, this.originalHead);
    await assertAncestor(this.executionPath, this.originalHead, candidate);
  }

  assertReady(): Promise<void> {
    return this.serialize(async () => {
      const target = await RunIntegration.checkTarget({ ...this, originalSha: this.originalHead });
      if (target !== this.originalHead) throw new Error('Original Git HEAD changed since the run started');
      await this.checkRecoveryCandidate();
    });
  }

  verifyDelivery(base: string, before: string, after: string, scope?: string[]): Promise<string[]> {
    return this.serialize(async () => {
      const cwd = this.executionPath;
      const allowed = normalizeScope(scope);
      await this.checkRecoveryCandidate();
      await assertCommits(cwd, base, before, after);
      await Promise.all([
        assertAncestor(cwd, this.originalHead, base), assertAncestor(cwd, base, before),
        assertAncestor(cwd, before, after), assertAncestor(cwd, after, this.integratedSha),
      ]);
      if (before === after) return [];
      const changed = await changedPaths(cwd, before, after);
      assertScope(changed, allowed);
      if (allowed) assertScope(await historyPaths(cwd, before, after), allowed);
      // 合并可能舍弃侧分支的文件。既比较最终树，也核对曾被覆盖又恢复的路径。
      const [finalChanges, edits] = await Promise.all([
        changedPaths(cwd, after, this.integratedSha), historyPaths(cwd, after, this.integratedSha),
      ]);
      const subsequent = new Set([...finalChanges, ...edits]);
      const overwritten = changed.filter((file) => subsequent.has(file));
      if (overwritten.length) throw new DeliveryChangedError(overwritten);
      return changed;
    });
  }

  static async inspectAttempt(
    input: RecoveryGitBase, attemptPath: string, branch: string, base: string, onDiff?: (diff: string) => void,
  ): Promise<string[]> {
    const [cwd, workspace] = await Promise.all([realpath(attemptPath), realpath(input.workspace)]);
    if (cwd === workspace || (await lstat(attemptPath)).isSymbolicLink()) {
      throw new Error('Invalid Git attempt worktree');
    }
    await registeredHead(input, workspace, input.originalBranch);
    const tip = await registeredHead(input, cwd, `refs/heads/${branch}`);
    await assertCommits(cwd, input.originalSha, base);
    await Promise.all([assertAncestor(cwd, input.originalSha, base), assertAncestor(cwd, base, tip)]);
    const diff = ['--no-optional-locks', 'diff', '--no-ext-diff', '--no-textconv', '--name-only', '-z', '--no-renames', '--ignore-submodules=none'];
    const [committed, indexed, unstaged, other] = await Promise.all([
      historyPaths(cwd, base, tip), git(cwd, ...diff, '--cached', tip, '--'), git(cwd, ...diff, '--'),
      git(cwd, 'ls-files', '--others', '--exclude-standard', '-z', '--'),
    ]);
    const untracked = paths(other);
    if (onDiff) onDiff(await attemptPreview(cwd, base, untracked));
    return [...new Set([...committed, ...paths(indexed), ...paths(unstaged), ...untracked])].sort();
  }

  get sourceRef(): string {
    return this.integratedSha;
  }

  private serialize<T>(operation: () => Promise<T>): Promise<T> {
    const result = this.queue.then(operation);
    this.queue = result.then(() => {}, () => {});
    return result;
  }

  private async assertCandidate(): Promise<void> {
    if (this.closed || this.worktreeRemoved) throw new Error('Git candidate worktree is closed');
    const [branch, sha, clean] = await Promise.all([
      checkedOutBranch(this.executionPath),
      head(this.executionPath),
      isClean(this.executionPath),
    ]);
    if (branch !== `refs/heads/${this.candidateBranch}` || sha !== this.integratedSha || !clean) {
      throw new Error('Git candidate worktree, branch, or HEAD changed outside this run');
    }
  }

  private async childHead(ctx: WorktreeContext, cwd: string): Promise<string> {
    const [branch, sha, worktrees] = await Promise.all([
      checkedOutBranch(cwd),
      head(cwd),
      git(this.workspace, 'worktree', 'list', '--porcelain', '-z'),
    ]);
    const registered = isRegisteredWorktree(worktrees, cwd, [`branch ${branch}`]);
    if (!registered || branch !== `refs/heads/${ctx.branchName}`) {
      throw new Error('Git child worktree or branch does not match the assigned context');
    }
    return sha;
  }

  stage(ctx: WorktreeContext, expectedBase: string, options?: {
    writeScope?: string[];
    readbackBlobs?: ReadonlyMap<string,string>;
    onIntegrated?: (before: string, after: string, files: string[]) => void;
  }): Promise<{ sha: string; filesChanged: boolean }> {
    return this.serialize(async () => {
      if (!ctx.isGitWorktree || !ctx.branchName) throw new Error('A Git child worktree and branch are required');
      if (!/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(expectedBase) || ctx.baseCommit !== expectedBase) {
        throw new Error('The Git child worktree does not match the expected base');
      }
      const scope = normalizeScope(options?.writeScope);
      await this.assertCandidate();
      const cwd = await realpath(ctx.executionPath);
      const [sourceWorkspace, childRepository] = await Promise.all([
        git(ctx.workspacePath, 'rev-parse', '--show-toplevel').then((out) => realpath(gitPathLine(out))),
        commonDir(cwd),
      ]);
      if (cwd === this.workspace || cwd === this.executionPath || sourceWorkspace !== this.workspace || childRepository !== this.repository) {
        throw new Error('Git child worktree does not belong to this run workspace');
      }
      const child = await this.childHead(ctx, cwd);
      await Promise.all([
        assertAncestor(cwd, expectedBase, child),
        assertAncestor(this.executionPath, expectedBase, this.integratedSha),
      ]);
      await assertHistoryScope(cwd, expectedBase, child, scope);

      const [tracked, indexed, other] = await Promise.all([
        git(cwd, 'diff', '--name-only', '-z', '--no-renames', 'HEAD', '--'),
        git(cwd, 'diff', '--cached', '--name-only', '-z', '--no-renames', 'HEAD', '--'),
        git(cwd, 'ls-files', '--others', '--exclude-standard', '-z', '--'),
      ]);
      const sharedLinks = new Set(ctx.sharedLinks);
      const untracked = [];
      for (const file of paths(other)) {
        if (sharedLinks.has(file) && (await lstat(path.join(cwd, file)).catch(() => null))?.isSymbolicLink()) continue;
        untracked.push(file);
      }
      const modified = [...paths(tracked), ...paths(indexed)];
      assertScope([...modified, ...untracked], scope);
      if (modified.length > 0) await git(cwd, 'add', '-u', '--');
      for (let index = 0; index < untracked.length; index += 64) {
        await git(cwd, '--literal-pathspecs', 'add', '--', ...untracked.slice(index, index + 64));
      }
      const staged = paths(await git(cwd, 'diff', '--cached', '--name-only', '-z', '--no-renames', 'HEAD', '--'));
      assertScope(staged, scope);
      if (staged.length > 0) {
        await git(cwd, 'commit', '-m', `chore(agentoffice): stage ${ctx.branchName}`);
      }
      const snapshot = await this.childHead(ctx, cwd);
      await assertAncestor(cwd, child, snapshot);
      await assertHistoryScope(cwd, child, snapshot, scope);
      // Compare the immutable commit, not another read of a mutable working tree.
      if (options?.readbackBlobs) {
        const expected=options.readbackBlobs;
        const actual=paths(await git(cwd,'diff','--no-renames','--name-only','-z',expectedBase,snapshot,'--'));
        if (actual.length!==expected.size) throw new DeliveryChangedError(actual);
        for (const file of actual) {
          const entry=await git(cwd,'--literal-pathspecs','ls-tree','-z',snapshot,'--',file);
          if (!entry && expected.get(file)==='deleted') continue;
          const blob=/^100(?:644|755) blob ([a-f0-9]+)\t/.exec(entry)?.[1];
          if (!blob || expected.get(file)!==blob) throw new DeliveryChangedError([file]);
        }
      }
      if (!await git(cwd, 'diff', '--name-only', '-z', expectedBase, snapshot, '--')) {
        options?.onIntegrated?.(this.integratedSha, this.integratedSha, []);
        return { sha: this.integratedSha, filesChanged: false };
      }

      await this.assertCandidate();
      const previous = this.integratedSha;
      const mergeBase = (await git(this.executionPath, 'merge-base', previous, snapshot)).trim();
      try {
        if (mergeBase === previous) {
          assertScope(paths(await git(this.executionPath, 'diff', '--name-only', '-z', '--no-renames', previous, snapshot, '--')), scope);
          await git(this.executionPath, 'merge', '--ff-only', '--no-autostash', '--no-overwrite-ignore', snapshot);
        } else if (mergeBase !== snapshot) {
          await git(this.executionPath, 'merge', '--no-ff', '--no-commit', '--no-autostash', '--no-overwrite-ignore', snapshot);
          // Git 可能将原路径上的更改应用到另一子任务已重命名的目标。提交前验证实际结果。
          const result = await git(this.executionPath, 'diff', '--cached', '--name-only', '-z', '--no-renames', previous, '--');
          assertScope(paths(result), scope);
          await git(this.executionPath, 'commit', '--no-edit');
        }
      } catch (error) {
        const mergeInProgress = await git(this.executionPath, 'rev-parse', '--verify', 'MERGE_HEAD').catch(() => '');
        if (mergeInProgress) await git(this.executionPath, 'merge', '--abort');
        throw new Error(`Git candidate merge failed for ${ctx.branchName}: ${detail(error)}`, { cause: error });
      }
      this.integratedSha = await head(this.executionPath);
      const diff = await git(this.executionPath, 'diff', '--name-only', '-z', '--no-renames', previous, this.integratedSha, '--');
      options?.onIntegrated?.(previous, this.integratedSha, paths(diff));
      return { sha: this.integratedSha, filesChanged: diff.length > 0 };
    });
  }

  publish(expectedSha: string): Promise<{ merged: boolean; note?: string }> {
    return this.serialize(async () => {
      try {
        if (expectedSha !== this.integratedSha) throw new Error('Verified SHA does not match the Git candidate');
        await this.assertCandidate();
        const [branch, sha, clean] = await Promise.all([
          checkedOutBranch(this.workspace),
          head(this.workspace),
          isClean(this.workspace),
        ]);
        if (branch !== this.originalBranch || sha !== this.originalHead) {
          throw new Error('Original Git branch or HEAD changed since the run started');
        }
        if (!clean) throw new Error('Original Git worktree has uncommitted changes');
        if (sha === expectedSha) return { merged: false, note: 'Git candidate has no commits to publish' };
        // Git 自身负责拒绝非快进或覆盖工作树文件；关闭自动 stash，不隐藏并发出现的未提交改动。
        await git(this.workspace, 'merge', '--ff-only', '--no-autostash', '--no-overwrite-ignore', expectedSha);
        if (await checkedOutBranch(this.workspace) !== this.originalBranch || await head(this.workspace) !== expectedSha) {
          throw new Error('Published Git branch or HEAD does not match the verified candidate');
        }
        return { merged: true };
      } catch (error) {
        return { merged: false, note: `${detail(error)} (${this.candidateBranch})` };
      }
    });
  }

  /**
   * 移除候选工作树并（除非 keepCandidate）删除候选分支。
   * 提供 guard 时先检查目录内是否仍有进程停留：有则只报告、不结束，目录被隔离而不移除，
   * 候选分支随之保留，本次调用以错误结束以便上层报告现场位置。
   */
  close(keepCandidate = false, guard?: CandidateRemovalGuard): Promise<void> {
    return this.serialize(async () => {
      if (this.closed) return;
      if (!this.worktreeRemoved) {
        try {
          await this.assertCandidate();
        } catch (error) {
          throw new Error(`Git candidate worktree not removed (${this.executionPath}): ${detail(error)}`, { cause: error });
        }
        if (guard && await guard({ executionPath: this.executionPath, workspacePath: this.workspace })) {
          this.closed = true;
          throw new Error(`Git candidate worktree quarantined, not removed: processes remain inside (${this.executionPath}); branch ${this.candidateBranch} kept`);
        }
        try {
          await git(this.workspace, 'worktree', 'remove', this.executionPath);
        } catch (error) {
          throw new Error(`Git candidate worktree not removed (${this.executionPath}): ${detail(error)}`, { cause: error });
        }
        this.worktreeRemoved = true;
        await rmdir(this.scratch);
      }
      if (!keepCandidate) {
        const sha = (await git(this.workspace, 'rev-parse', '--verify', `refs/heads/${this.candidateBranch}`)).trim();
        if (sha !== this.integratedSha) throw new Error(`Git candidate branch changed; not deleting ${this.candidateBranch}`);
        await deleteBranch(this.workspace, this.candidateBranch, { expectedSha: sha, timeoutMs: 30_000 });
      }
      this.closed = true;
    });
  }
}
