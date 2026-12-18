import { test, type TestContext } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync, statSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as wait } from 'node:timers/promises';
import { deleteBranch, withWorktreeMetadata } from '../src/pty/worktree-queue.js';

function fixture(t: TestContext) {
  const dir = mkdtempSync(join(tmpdir(), 'af nested repo '));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const repo = join(dir, 'repo'), linked = join(dir, 'linked'), other = join(dir, 'other');
  const git = (...args: string[]) => execFileSync('git', args, { cwd: dir, stdio: 'pipe' });
  git('init', '-b', 'main', repo);
  git('init', '-b', 'main', other);
  for (const r of [repo, other]) {
    git('-C', r, 'config', 'core.autocrlf', 'false');
    git('-C', r, 'config', 'core.eol', 'lf');
  }
  git('-C', repo, '-c', 'user.name=fixture', '-c', 'user.email=fixture@example.invalid', 'commit', '--allow-empty', '-m', 'init');
  git('-C', repo, 'worktree', 'add', '--detach', linked);
  return { repo, linked, other };
}

test('同仓库的不同工作树串行读写元数据，失败不会锁住后继', async t => {
  const {repo, linked} = fixture(t);
  let busy = 0, peak = 0;
  const results = await Promise.allSettled(Array.from({length: 18}, (_, i) =>
    withWorktreeMetadata(i%2 ? repo : linked, [['worktree','add'], ['worktree','list'], ['branch','-D']][i%3], async () => {
      peak = Math.max(peak, ++busy);
      try { await wait(10); if (i === 3) throw new Error('expected'); return i; } finally { busy--; }
    })));
  assert.equal(peak, 1);
  assert.equal(results.filter(r => r.status === 'fulfilled').length, 17);
  assert.equal(results[3].status, 'rejected');
  assert.equal(await withWorktreeMetadata(repo, ['worktree','remove'], async () => 23), 23);
});

test('元数据队列不阻塞不同仓库和普通命令', {timeout: 5000}, async t => {
  const {repo, linked, other} = fixture(t);
  await withWorktreeMetadata(repo, ['worktree','add'], async () => {
    assert.equal(await withWorktreeMetadata(other, ['worktree','add'], async () => 1), 1);
    assert.equal(await withWorktreeMetadata(linked, ['status'], async () => 2), 2);
  });
});

test('删除分支不改写 .git/config，并保留 branch -D 的检查', async t => {
  const {repo} = fixture(t);
  const git = (...args: string[]) => execFileSync('git', ['-C', repo, ...args], { stdio: 'pipe' }).toString().trim();
  const config = join(repo, '.git', 'config');
  const before = statSync(config, { bigint: true });
  const sha = git('rev-parse', 'HEAD');
  git('branch', 'agentoffice/gone');
  git('branch', 'agentoffice/moved');
  git('worktree', 'add', '-b', 'agentoffice/used', join(repo, '..', 'used'), sha);

  await deleteBranch(repo, 'agentoffice/gone');
  assert.equal(git('branch', '--list', 'agentoffice/gone'), '');
  await deleteBranch(repo, 'agentoffice/never-existed');
  await assert.rejects(deleteBranch(repo, 'agentoffice/never-existed', { expectedSha: sha }));
  await assert.rejects(deleteBranch(repo, 'agentoffice/used'), /used by a worktree/);
  assert.equal(git('rev-parse', 'refs/heads/agentoffice/used'), sha);
  await assert.rejects(deleteBranch(repo, 'agentoffice/moved', { expectedSha: '0'.repeat(39) + '1' }));
  assert.equal(git('rev-parse', 'refs/heads/agentoffice/moved'), sha);
  await deleteBranch(repo, 'agentoffice/moved', { expectedSha: sha });
  assert.equal(git('branch', '--list', 'agentoffice/moved'), '');

  const after = statSync(config, { bigint: true });
  assert.equal(after.ino, before.ino);
  assert.equal(after.mtimeNs, before.mtimeNs);
});
