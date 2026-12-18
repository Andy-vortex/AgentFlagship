import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import { DeliveryChangedError, RunIntegration, type RecoveryGitCandidate } from '../src/pty/run-integration.js';

// Directory junctions need no extra privilege on Windows; elsewhere use a normal symlink.
const dirLink = process.platform === 'win32' ? 'junction' : 'dir';

function git(cwd: string, ...args: string[]): string {
  return execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
}

function commit(cwd: string, file: string, value: string): string {
  writeFileSync(path.join(cwd, file), value);
  git(cwd, 'add', '--', file);
  git(cwd, 'commit', '-m', file);
  return git(cwd, 'rev-parse', 'HEAD');
}

async function fixture(t: TestContext) {
  const workspace = realpathSync.native(mkdtempSync(path.join(os.tmpdir(), 'recovery-git-')));
  t.after(() => rmSync(workspace, { recursive: true, force: true }));
  git(workspace, 'init', '-b', 'main');
  git(workspace, 'config', 'core.autocrlf', 'false');
  git(workspace, 'config', 'core.eol', 'lf');
  git(workspace, 'config', 'user.name', 'Recovery Test');
  git(workspace, 'config', 'user.email', 'recovery@example.test');
  git(workspace, 'config', 'commit.gpgsign', 'false');
  const originalSha = commit(workspace, 'base', 'original');
  const run = await RunIntegration.open(workspace, 'recovery');
  const candidatePath = run.executionPath;
  const scratch = path.dirname(candidatePath);
  t.after(() => rmSync(scratch, { recursive: true, force: true }));
  const input: RecoveryGitCandidate = {
    workspace, repository: path.join(workspace, '.git'), originalBranch: 'refs/heads/main', originalSha,
    candidatePath, candidateBranch: run.candidateBranch, candidateSha: originalSha,
  };
  const child = path.join(scratch, 'attempt');
  git(workspace, 'worktree', 'add', '-b', 'agentoffice/task', child, originalSha);
  return { input, workspace, child, candidatePath, originalSha, run };
}

test('reconnect preserves the registered candidate and distinguishes an already advanced target', async (t) => {
  const { input, workspace, candidatePath, originalSha } = await fixture(t);
  const candidateSha = commit(candidatePath, 'result', 'delivered');
  const before = git(workspace, 'worktree', 'list', '--porcelain');
  const run = await RunIntegration.reconnect({ ...input, candidateSha });
  assert.equal(run.sourceRef, candidateSha);
  await run.assertReady();
  assert.equal(await RunIntegration.checkTarget(input), originalSha);
  assert.equal(git(workspace, 'worktree', 'list', '--porcelain'), before);
  git(workspace, 'merge', '--ff-only', candidateSha);
  assert.equal(await RunIntegration.checkTarget(input), candidateSha);
  await assert.rejects(run.assertReady());
  assert.equal(git(workspace, 'rev-parse', 'HEAD'), candidateSha);
});

test('target resolution accepts filesystem aliases of the same registered workspace root', async (t) => {
  const { input, workspace, candidatePath, originalSha } = await fixture(t);
  const alias = path.join(path.dirname(candidatePath), 'target');
  symlinkSync(workspace, alias, dirLink);
  const aliased = { ...input, workspace: alias };
  assert.equal(await RunIntegration.checkTarget(aliased), originalSha);
  const recovered = await RunIntegration.reconnect(aliased);
  assert.equal(recovered.workspace, workspace);
  await recovered.assertReady();
  await assert.rejects(RunIntegration.inspectAttempt(aliased, workspace, 'main', originalSha));
});

test('target checks reject a different repository, branch or dirty workspace without touching user files', async (t) => {
  const { input, workspace, run } = await fixture(t);
  await assert.rejects(RunIntegration.checkTarget({ ...input, repository: workspace }));
  git(workspace, 'switch', '-c', 'alternate');
  await assert.rejects(RunIntegration.checkTarget(input));
  git(workspace, 'switch', 'main');
  writeFileSync(path.join(workspace, 'user'), 'keep');
  await assert.rejects(RunIntegration.checkTarget(input));
  await assert.rejects(run.assertReady());
  assert.equal(readFileSync(path.join(workspace, 'user'), 'utf8'), 'keep');
  assert.equal(git(workspace, 'status', '--porcelain'), '?? user');
});

test('reconnect rejects substituted paths, branches, history and dirty or missing candidates', async (t) => {
  const { input, candidatePath, workspace, child, run } = await fixture(t);
  const alias = path.join(path.dirname(child), 'alias');
  symlinkSync(candidatePath, alias, dirLink);
  const unrelated = commit(child, 'other', 'child');
  for (const patch of [
    { candidatePath: alias }, { candidatePath: child }, { candidateBranch: 'agentoffice/task' },
    { candidatePath: workspace, candidateBranch: 'main' }, { repository: child },
    { candidateSha: unrelated }, { originalSha: unrelated }, { originalSha: 'HEAD' },
  ]) await assert.rejects(RunIntegration.reconnect({ ...input, ...patch }));
  writeFileSync(path.join(candidatePath, 'unsaved'), 'hold');
  await assert.rejects(RunIntegration.reconnect(input));
  await assert.rejects(run.assertReady());
  assert.equal(readFileSync(path.join(candidatePath, 'unsaved'), 'utf8'), 'hold');
  rmSync(path.join(candidatePath, 'unsaved'));
  git(workspace, 'worktree', 'remove', candidatePath);
  await assert.rejects(RunIntegration.reconnect(input));
  assert.equal(existsSync(candidatePath), false);
});

test('a replaced worktree directory cannot inherit the original candidate registration through a symlink', async (t) => {
  const { input, candidatePath, run } = await fixture(t);
  const moved = path.join(path.dirname(candidatePath), 'moved');
  renameSync(candidatePath, moved);
  symlinkSync(moved, candidatePath, dirLink);
  await assert.rejects(RunIntegration.reconnect(input));
  await assert.rejects(run.assertReady());
  assert.equal(readFileSync(path.join(moved, 'base'), 'utf8'), 'original');
});

test('delivery checks distinguish parallel merge contributions and reject changed or restored files', async (t) => {
  const { input, candidatePath, originalSha, child } = await fixture(t);
  const first = commit(candidatePath, 'one', 'first');
  const second = commit(child, 'two', 'second');
  git(candidatePath, 'merge', '--no-ff', '--no-edit', second);
  const merged = git(candidatePath, 'rev-parse', 'HEAD');
  const run = await RunIntegration.reconnect({ ...input, candidateSha: merged });
  assert.deepEqual(await run.verifyDelivery(originalSha, originalSha, first, ['one']), ['one']);
  assert.deepEqual(await run.verifyDelivery(originalSha, first, merged, ['two']), ['two']);
  assert.deepEqual(await run.verifyDelivery(originalSha, first, first, []), []);
  await assert.rejects(run.verifyDelivery(first, originalSha, first));
  await assert.rejects(run.verifyDelivery(originalSha, merged, first));
  await assert.rejects(run.verifyDelivery(originalSha, first, merged, ['one']));
  await assert.rejects(run.verifyDelivery('HEAD', first, merged));
  const changed = commit(candidatePath, 'one', 'overwritten');
  const edited = await RunIntegration.reconnect({ ...input, candidateSha: changed });
  await assert.rejects(edited.verifyDelivery(originalSha, originalSha, first),
    (error) => error instanceof DeliveryChangedError && error.files.length === 1 && error.files[0] === 'one');
  await assert.rejects(edited.verifyDelivery(originalSha, originalSha, first, ['two']),
    (error) => error instanceof Error && !(error instanceof DeliveryChangedError));
  const restored = commit(candidatePath, 'one', 'first');
  const recovered = await RunIntegration.reconnect({ ...input, candidateSha: restored });
  await assert.rejects(recovered.verifyDelivery(originalSha, originalSha, first), DeliveryChangedError);
  assert.deepEqual(await recovered.verifyDelivery(originalSha, first, merged), ['two']);
});

test('a merge that discards the entire side branch cannot prove delivery from history alone', async (t) => {
  const { input, candidatePath, originalSha, child } = await fixture(t);
  const discarded = commit(child, 'lost', 'unpublished');
  git(candidatePath, 'merge', '--no-ff', '-s', 'ours', '--no-edit', discarded);
  const candidateSha = git(candidatePath, 'rev-parse', 'HEAD');
  const run = await RunIntegration.reconnect({ ...input, candidateSha });
  await assert.rejects(run.verifyDelivery(originalSha, originalSha, discarded, ['lost']));
});

test('delivery checks reject hidden scope violations and commits outside the candidate history', async (t) => {
  const { input, candidatePath, originalSha, child } = await fixture(t);
  const other = commit(child, 'allowed', 'foreign');
  commit(candidatePath, 'outside', 'temporary');
  git(candidatePath, 'rm', 'outside');
  const after = commit(candidatePath, 'allowed', 'good');
  const run = await RunIntegration.reconnect({ ...input, candidateSha: after });
  await assert.rejects(run.verifyDelivery(originalSha, originalSha, after, ['allowed']));
  await assert.rejects(run.verifyDelivery(originalSha, originalSha, other));
  await assert.rejects(run.verifyDelivery(originalSha, originalSha, after, ['../allowed']));
});

test('attempt inspection lists commits, staged and unstaged changes, and untracked paths without staging them', async (t) => {
  const { input, originalSha, child, candidatePath } = await fixture(t);
  const inspect = (base = originalSha) => RunIntegration.inspectAttempt(input, child, 'agentoffice/task', base);
  assert.deepEqual(await inspect(), []);
  commit(child, 'saved', 'commit');
  git(child, 'mv', 'base', 'moved');
  writeFileSync(path.join(child, 'moved'), 'edited');
  writeFileSync(path.join(child, 'untracked file'), 'new');
  const before = git(child, 'status', '--porcelain');
  assert.deepEqual((await inspect()).sort(), ['base', 'moved', 'saved', 'untracked file']);
  assert.equal(git(child, 'status', '--porcelain'), before);
  await assert.rejects(inspect(commit(candidatePath, 'other', 'different history')));
  await assert.rejects(inspect('HEAD'));
  await assert.rejects(RunIntegration.inspectAttempt(input, child, 'wrong', originalSha));
  await assert.rejects(RunIntegration.inspectAttempt(input, input.workspace, 'main', originalSha));
});

test('attempt previews limit tracked diffs and never include untracked file contents', async (t) => {
  const { input, child, originalSha } = await fixture(t);
  const previews: string[] = [];
  const inspect = (branch = 'agentoffice/task') => RunIntegration.inspectAttempt(
    input, child, branch, originalSha, (diff) => previews.push(diff),
  );
  commit(child, 'saved', 'committed');
  writeFileSync(path.join(child, 'base'), 'editing');
  writeFileSync(path.join(child, 'local'), 'private bytes');
  await assert.rejects(inspect('wrong'));
  assert.equal(previews.length, 0);
  await inspect();
  assert.match(previews[0], /\+committed/);
  assert.match(previews[0], /\+editing/);
  assert.match(previews[0], /local/);
  assert.doesNotMatch(previews[0], /private bytes/);
  writeFileSync(path.join(child, 'base'), '长'.repeat(4000));
  await inspect();
  assert.ok(Buffer.byteLength(previews[1]) <= 8192);
  assert.match(previews[1], /本地/);
  assert.doesNotMatch(previews[1], /长/);
});

test('stage records the actual before and after inside the queue, including no changes', async (t) => {
  const { workspace, child, run, originalSha } = await fixture(t);
  const context = { isGitWorktree: true, workspacePath: workspace, baseCommit: originalSha };
  const empty = path.join(path.dirname(child), 'empty');
  git(workspace, 'worktree', 'add', '-b', 'empty', empty, originalSha);
  writeFileSync(path.join(child, 'new'), 'delivered');
  const integrations: string[][] = [];
  const options = { onIntegrated: (before: string, after: string) => integrations.push([before, after, run.sourceRef]) };
  const [first, second] = await Promise.all([
    run.stage({ ...context, executionPath: child, branchName: 'agentoffice/task' }, originalSha, options),
    run.stage({ ...context, executionPath: empty, branchName: 'empty' }, originalSha, options),
  ]);
  assert.notEqual(first.sha, originalSha);
  assert.deepEqual(second, { sha: first.sha, filesChanged: false });
  assert.deepEqual(integrations, [[originalSha, first.sha, first.sha], [first.sha, first.sha, first.sha]]);
});
