import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import { RunIntegration } from '../src/pty/run-integration.js';
import { WorktreeManager, type WorktreeContext } from '../src/pty/worktree-manager.js';

// Directory junctions need no extra privilege on Windows; elsewhere use a normal symlink.
const dirLink = process.platform === 'win32' ? 'junction' : 'dir';

function git(cwd: string, ...args: string[]): string {
  return execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
}

// Committed bytes, exactly: a checkout may convert line endings (core.autocrlf on Windows).
function committed(cwd: string, spec: string): string {
  return execFileSync('git', ['show', spec], { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
}

// What a checkout shows, with the line endings Git may have converted read as LF.
function checkedOut(file: string): string {
  return readFileSync(file, 'utf8').replace(/\r\n/g, '\n');
}

function fixture(t: TestContext) {
  const scratch = mkdtempSync(path.join(os.tmpdir(), 'agentoffice-integration-test-'));
  const workspace = path.join(scratch, 'repo');
  const previous = { HOME: process.env.HOME, USERPROFILE: process.env.USERPROFILE, TMPDIR: process.env.TMPDIR, TEMP: process.env.TEMP, TMP: process.env.TMP };
  process.env.HOME = process.env.USERPROFILE = scratch;
  process.env.TMPDIR = process.env.TEMP = process.env.TMP = scratch;
  t.after(() => {
    for (const [key, value] of Object.entries(previous)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
    rmSync(scratch, { recursive: true, force: true });
  });
  mkdirSync(workspace);
  git(workspace, 'init', '-b', 'main');
  git(workspace, 'config', 'core.autocrlf', 'false');
  git(workspace, 'config', 'core.eol', 'lf');
  git(workspace, 'config', 'user.name', 'AgentOffice Test');
  git(workspace, 'config', 'user.email', 'agentoffice@example.test');
  git(workspace, 'config', 'commit.gpgsign', 'false');
  writeFileSync(path.join(workspace, 'base.txt'), 'original\n');
  git(workspace, 'add', '--', 'base.txt');
  git(workspace, 'commit', '-m', 'initial');
  const initial = git(workspace, 'rev-parse', 'HEAD');
  function child(name: string, base = initial): WorktreeContext {
    const executionPath = path.join(scratch, name);
    const branchName = `agentoffice/${name}`;
    git(workspace, 'worktree', 'add', '-b', branchName, executionPath, base);
    return { isGitWorktree: true, workspacePath: workspace, executionPath, branchName, baseCommit: base };
  }
  return { workspace, scratch, initial, child };
}

async function candidateWithChange(t: TestContext) {
  const repo = fixture(t);
  const run = await RunIntegration.open(repo.workspace, 'test-run');
  const child = repo.child('child');
  writeFileSync(path.join(child.executionPath, 'new.txt'), 'candidate\n');
  const { sha } = await run.stage(child, repo.initial);
  return { ...repo, run, sha };
}

test('integrates parallel child snapshots away from the workspace and publishes the exact candidate SHA', async (t) => {
  const { workspace, initial, child } = fixture(t);
  const run = await RunIntegration.open(workspace, 'parallel');
  const first = child('first');
  const second = child('second');
  writeFileSync(path.join(first.executionPath, 'first.txt'), 'first\n');
  writeFileSync(path.join(second.executionPath, 'second.txt'), 'second\n');
  const stages = await Promise.all([run.stage(first, initial), run.stage(second, initial)]);
  assert.deepEqual(stages.map(({ filesChanged }) => filesChanged), [true, true]);
  assert.equal(run.sourceRef, stages[1].sha);
  assert.equal(run.sourceRef, git(run.executionPath, 'rev-parse', 'HEAD'));
  assert.equal(git(workspace, 'rev-parse', 'HEAD'), initial);
  assert.equal(existsSync(path.join(workspace, 'first.txt')), false);
  for (const name of ['first', 'second']) {
    assert.equal(committed(run.executionPath, `${run.sourceRef}:${name}.txt`), `${name}\n`);
    assert.equal(checkedOut(path.join(run.executionPath, `${name}.txt`)), `${name}\n`);
  }
  assert.equal((await run.publish(stages[0].sha)).merged, false);
  assert.equal((await run.publish(stages[1].sha)).merged, true);
  assert.equal(git(workspace, 'rev-parse', 'HEAD'), stages[1].sha);
  assert.equal(git(workspace, 'status', '--porcelain'), '');
  await run.close();
  assert.equal(existsSync(run.executionPath), false);
  assert.equal(git(workspace, 'branch', '--list', run.candidateBranch), '');
});

test('preserves existing workspace edits and the rejected candidate branch', async (t) => {
  const { workspace, initial, run, sha } = await candidateWithChange(t);
  writeFileSync(path.join(workspace, 'base.txt'), 'user edits\n');
  git(workspace, 'add', '--', 'base.txt');
  assert.equal((await run.publish(sha)).merged, false);
  assert.equal(git(workspace, 'rev-parse', 'HEAD'), initial);
  assert.equal(git(workspace, 'show', ':base.txt'), 'user edits');
  await run.close(true);
  assert.equal(existsSync(run.executionPath), false);
  assert.equal(git(workspace, 'rev-parse', run.candidateBranch), sha);
});

test('leaves uncommitted candidate edits intact when closing a blocked run', async (t) => {
  const { workspace, run, sha } = await candidateWithChange(t);
  writeFileSync(path.join(run.executionPath, 'new.txt'), 'local changes on candidate\n');
  assert.equal((await run.publish(sha)).merged, false);
  await assert.rejects(run.close(true));
  assert.equal(readFileSync(path.join(run.executionPath, 'new.txt'), 'utf8'), 'local changes on candidate\n');
  assert.equal(git(workspace, 'rev-parse', run.candidateBranch), sha);
});

test('refuses publication after the target branch has advanced', async (t) => {
  const { workspace, run, sha } = await candidateWithChange(t);
  git(workspace, 'commit', '--allow-empty', '-m', 'new user commit');
  const advanced = git(workspace, 'rev-parse', 'HEAD');
  assert.equal((await run.publish(sha)).merged, false);
  assert.equal(git(workspace, 'rev-parse', 'HEAD'), advanced);
  await run.close(true);
});

test('refuses publication after changing the checked-out branch at the same SHA', async (t) => {
  const { workspace, initial, run, sha } = await candidateWithChange(t);
  git(workspace, 'switch', '-c', 'another-branch');
  assert.equal((await run.publish(sha)).merged, false);
  assert.equal(git(workspace, 'rev-parse', 'HEAD'), initial);
  await run.close(true);
});

test('does not overwrite an ignored workspace file at a path introduced by the candidate', async (t) => {
  const { workspace, run, sha } = await candidateWithChange(t);
  writeFileSync(path.join(workspace, '.git', 'info', 'exclude'), '/new.txt\n');
  writeFileSync(path.join(workspace, 'new.txt'), 'local ignored file\n');
  assert.equal((await run.publish(sha)).merged, false);
  assert.equal(readFileSync(path.join(workspace, 'new.txt'), 'utf8'), 'local ignored file\n');
  await run.close(true);
});

test('checks that the child checkout matches the worktree context before changing its index', async (t) => {
  const { workspace, initial, child } = fixture(t);
  const run = await RunIntegration.open(workspace, 'exact-checkout');
  const other = child('other');
  const expected = child('expected');
  writeFileSync(path.join(other.executionPath, 'other.txt'), 'other\n');
  await assert.rejects(run.stage({ ...expected, executionPath: other.executionPath }, initial), /worktree|branch/i);
  assert.equal(git(other.executionPath, 'status', '--porcelain'), '?? other.txt');
  assert.equal(run.sourceRef, initial);
  await run.close();
});

test('rejects a child whose history does not descend from the declared base', async (t) => {
  const { workspace, initial, child } = fixture(t);
  const run = await RunIntegration.open(workspace, 'wrong-base');
  const first = child('first');
  writeFileSync(path.join(first.executionPath, 'first.txt'), 'first\n');
  const { sha } = await run.stage(first, initial);
  const stale = child('stale');
  writeFileSync(path.join(stale.executionPath, 'stale.txt'), 'stale\n');
  await assert.rejects(run.stage({ ...stale, baseCommit: sha }, sha), /base/i);
  assert.equal(git(stale.executionPath, 'status', '--porcelain'), '?? stale.txt');
  assert.equal(run.sourceRef, sha);
  await run.close();
});

// Windows cannot create a file whose name contains a line break, so this case runs elsewhere only.
test('enforces repository-relative write scope for untracked files before staging them', {
  skip: process.platform === 'win32' ? 'Windows file names cannot contain a line break' : false,
}, async (t) => {
  const { workspace, initial, child } = fixture(t);
  const run = await RunIntegration.open(workspace, 'scope-untracked');
  const ctx = child('untracked');
  mkdirSync(path.join(ctx.executionPath, 'scope-extra'));
  writeFileSync(path.join(ctx.executionPath, 'scope-extra', 'disallowed\nname.txt'), 'outside\n');
  await assert.rejects(run.stage(ctx, initial, { writeScope: ['scope'] }), /scope/i);
  assert.equal(git(ctx.executionPath, 'diff', '--cached', '--name-only'), '');
  assert.equal(run.sourceRef, initial);
  await run.close();
});

test('rejects out-of-scope content in already-created child commits even when it was subsequently removed', async (t) => {
  const { workspace, initial, child } = fixture(t);
  const run = await RunIntegration.open(workspace, 'scope-history');
  const ctx = child('history');
  writeFileSync(path.join(ctx.executionPath, 'outside.txt'), 'outside\n');
  git(ctx.executionPath, 'add', '--', 'outside.txt');
  git(ctx.executionPath, 'commit', '-m', 'outside');
  git(ctx.executionPath, 'rm', '--', 'outside.txt');
  git(ctx.executionPath, 'commit', '-m', 'remove outside');
  writeFileSync(path.join(ctx.executionPath, 'allowed.txt'), 'allowed\n');
  await assert.rejects(run.stage(ctx, initial, { writeScope: ['allowed.txt'] }), /scope/i);
  assert.equal(run.sourceRef, initial);
  await run.close();
});

test('excludes shared dependency links from a scoped candidate', async (t) => {
  const { workspace, initial, child, scratch } = fixture(t);
  const run = await RunIntegration.open(workspace, 'shared-links');
  const ctx = child('shared');
  const dependencyDir = path.join(scratch, 'deps');
  mkdirSync(dependencyDir);
  symlinkSync(dependencyDir, path.join(ctx.executionPath, 'node_modules'), dirLink);
  writeFileSync(path.join(ctx.executionPath, 'allowed.txt'), 'allowed\n');
  const { sha } = await run.stage({ ...ctx, sharedLinks: ['node_modules'] }, initial, { writeScope: ['allowed.txt'] });
  assert.equal(git(run.executionPath, 'diff', '--name-only', initial, sha), 'allowed.txt');
  assert.equal(existsSync(path.join(ctx.executionPath, 'node_modules')), true);
  await run.close();
});

test('refuses a merge that redirects a scoped edit outside its authorized path', async (t) => {
  const { workspace, initial, child } = fixture(t);
  const run = await RunIntegration.open(workspace, 'merge-scope');
  const rename = child('rename');
  const edit = child('edit');
  git(rename.executionPath, 'mv', 'base.txt', 'renamed.txt');
  writeFileSync(path.join(edit.executionPath, 'base.txt'), 'original\nadditional line\n');
  const { sha } = await run.stage(rename, initial, { writeScope: ['base.txt', 'renamed.txt'] });
  await assert.rejects(run.stage(edit, initial, { writeScope: ['base.txt'] }), /scope/i);
  assert.equal(run.sourceRef, sha);
  assert.equal(git(run.executionPath, 'status', '--porcelain'), '');
  assert.equal(committed(run.executionPath, `${sha}:renamed.txt`), 'original\n');
  assert.equal(checkedOut(path.join(run.executionPath, 'renamed.txt')), 'original\n');
  await run.close();
});

test('preserves the previous candidate after staging a conflicting child and can integrate another child', async (t) => {
  const { workspace, initial, child } = fixture(t);
  const run = await RunIntegration.open(workspace, 'conflict');
  const first = child('first');
  const second = child('second');
  const third = child('third');
  writeFileSync(path.join(first.executionPath, 'base.txt'), 'first\n');
  writeFileSync(path.join(second.executionPath, 'base.txt'), 'second\n');
  writeFileSync(path.join(third.executionPath, 'third.txt'), 'third\n');
  const { sha } = await run.stage(first, initial);
  await assert.rejects(run.stage(second, initial), /merge|conflict/i);
  assert.equal(run.sourceRef, sha);
  assert.equal(git(run.executionPath, 'status', '--porcelain'), '');
  assert.equal((await run.stage(third, initial)).filesChanged, true);
  await run.close();
});

test('creates a child checkout from the exact explicit Git base instead of current workspace HEAD', async (t) => {
  const { workspace, initial, run, sha } = await candidateWithChange(t);
  const manager = new WorktreeManager();
  const ctx = await manager.prepareWorktree(workspace, 'test-session', 'dependent', sha);
  assert.equal(ctx.baseCommit, sha);
  assert.equal(git(ctx.executionPath, 'rev-parse', 'HEAD'), sha);
  assert.equal(committed(ctx.executionPath, `${sha}:new.txt`), 'candidate\n');
  assert.equal(checkedOut(path.join(ctx.executionPath, 'new.txt')), 'candidate\n');
  assert.equal(git(workspace, 'rev-parse', 'HEAD'), initial);
  await manager.cleanupWorktree(ctx);
  await run.close();
});

test('does not run ambient setup commands or link workspace dependencies for an explicit base', async (t) => {
  const { workspace, initial } = fixture(t);
  mkdirSync(path.join(workspace, 'node_modules'));
  writeFileSync(path.join(workspace, '.agentoffice.json'), JSON.stringify({
    worktree: { setupCommands: ['touch ambient-setup-ran'] },
  }));
  const manager = new WorktreeManager();
  const ctx = await manager.prepareWorktree(workspace, 'test-session', 'no-ambient-setup', initial);
  assert.equal(existsSync(path.join(ctx.executionPath, 'node_modules')), false);
  assert.equal(existsSync(path.join(ctx.executionPath, 'ambient-setup-ran')), false);
  await manager.cleanupWorktree(ctx);
});

test('a setup command with its own double quotes runs as written', async (t) => {
  const { workspace } = fixture(t);
  // The shape a user writes in .agentoffice.json; on Windows cmd.exe must get the quotes as they are.
  writeFileSync(path.join(workspace, '.agentoffice.json'), JSON.stringify({
    worktree: { setupCommands: [`node -e "require('fs').writeFileSync('setup-ran.txt','x')"`] },
  }));
  git(workspace, 'add', '--', '.agentoffice.json');
  git(workspace, 'commit', '-m', 'setup');
  const manager = new WorktreeManager();
  const ctx = await manager.prepareWorktree(workspace, 'test-session', 'quoted-setup');
  assert.ok(existsSync(path.join(ctx.executionPath, 'setup-ran.txt')), JSON.stringify(ctx.setupNotes));
  await manager.cleanupWorktree(ctx);
});

test('does not fall back to running in the original workspace when an explicit base cannot be used', async (t) => {
  const { workspace, scratch, initial } = fixture(t);
  const manager = new WorktreeManager();
  await assert.rejects(manager.prepareWorktree(workspace, 'test-session', 'bad-base', 'invalid-ref'), /base|ref/i);
  await assert.rejects(manager.prepareWorktree(scratch, 'test-session', 'not-git', initial), /git/i);
  assert.equal(git(workspace, 'rev-parse', 'HEAD'), initial);
  assert.equal(git(workspace, 'branch', '--list', 'agentoffice/bad-base'), '');
});

test('回读与暂存之间内容或文件集合被更改时，错误版本不得进入候选',async t=>{
  const {workspace,initial,child}=fixture(t);
  const run=await RunIntegration.open(workspace,'readback');
  const ctx=child('proof');const file=path.join(ctx.executionPath,'report.txt');
  writeFileSync(file,'original content');
  const expected=new Map([['report.txt',git(ctx.executionPath,'hash-object','report.txt')]]);
  writeFileSync(file,'changed content');
  await assert.rejects(run.stage(ctx,initial,{readbackBlobs:expected}),/Delivered files changed/);
  assert.equal(run.sourceRef,initial);assert.equal(git(workspace,'rev-parse','HEAD'),initial);
});

test('自愈边界：回读后额外删除的文件不能进入候选',async t=>{
  const {workspace,initial,child}=fixture(t);const run=await RunIntegration.open(workspace,'readback-delete');
  const ctx=child('proof');rmSync(path.join(ctx.executionPath,'base.txt'));
  await assert.rejects(run.stage(ctx,initial,{readbackBlobs:new Map()}),/Delivered files changed/);
  assert.equal(run.sourceRef,initial);
});
