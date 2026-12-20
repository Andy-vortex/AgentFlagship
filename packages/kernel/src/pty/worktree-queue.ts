import { execFile } from 'node:child_process';
import { realpath } from 'node:fs/promises';
import { promisify } from 'node:util';

const exec = promisify(execFile);
const tails = new Map<string, Promise<void>>();

// Git scans siblings even when adding another branch. Don't expose an unfinished
// commondir to another worktree command. Serialize metadata per common Git dir,
// not by checkout or session; keep unrelated repositories and CLI work parallel.
export async function withWorktreeMetadata<T>(cwd: string, args: string[], run: () => Promise<T>): Promise<T> {
  if (args[0] !== 'worktree' && args[0] !== 'branch') return run();
  return serializeMetadata(cwd, run);
}

async function serializeMetadata<T>(cwd: string, run: () => Promise<T>): Promise<T> {
  const { stdout } = await exec('git', ['rev-parse', '--path-format=absolute', '--git-common-dir'], {
    cwd, timeout: 15_000, windowsHide: true,
  });
  const key = await realpath(stdout.replace(/\r?\n$/, ''));
  const previous = tails.get(key) ?? Promise.resolve();
  const result = previous.then(run);
  const tail = result.then(() => {}, () => {});
  tails.set(key, tail);
  try {
    return await result;
  } finally {
    if (tails.get(key) === tail) tails.delete(key);
  }
}

/**
 * Delete a local branch the kernel created, without `git branch -D`. That command always
 * rewrites .git/config (lock and rename) to drop `branch.<name>.*`, even when there is none,
 * and on Windows a Git process reading the shared config from another worktree at that moment
 * fails with "Permission denied". The kernel writes no config for its branches.
 * Like `branch -D`, refuse a branch that any registered worktree still uses. With
 * `expectedSha`, delete only while the branch still points there. A missing branch is not an
 * error without `expectedSha`, and is one with it.
 */
export function deleteBranch(cwd: string, branch: string, options: { expectedSha?: string; timeoutMs?: number } = {}): Promise<void> {
  const ref = `refs/heads/${branch}`;
  const timeout = options.timeoutMs ?? 15_000;
  return serializeMetadata(cwd, async () => {
    const { stdout } = await exec('git', ['worktree', 'list', '--porcelain', '-z'], { cwd, timeout, maxBuffer: 10 * 1024 * 1024, windowsHide: true });
    if (stdout.split('\0').includes(`branch ${ref}`)) {
      throw Object.assign(new Error(`cannot delete branch '${branch}' used by a worktree`), {
        stderr: `error: cannot delete branch '${branch}' used by a worktree`,
      });
    }
    await exec('git', ['update-ref', '-d', ref, ...(options.expectedSha ? [options.expectedSha] : [])], { cwd, timeout, windowsHide: true });
  });
}
