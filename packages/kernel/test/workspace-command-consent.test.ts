import test, { type TestContext } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Hono } from 'hono';
import { invisibleCommandCharacters, revealInvisibleCommandCharacters, type WorkspaceCommandRequest } from '@agent-office/shared';
import { initDatabase } from '../src/db/database.js';
import { ConsentStore, UnsafeWorkspaceCommandsError, workspaceCommandHash } from '../src/db/consent-store.js';
import { runTrustedChecks } from '../src/supervisor/run-review.js';
import { setupShellCommand, WorkspaceCommandsNotApprovedError, WorktreeManager } from '../src/pty/worktree-manager.js';
import { registerConsentRoutes } from '../src/consent-routes.js';
import { describeBlockedCommands } from '../src/supervisor/workspace-commands.js';
import { lab, request, task, waitFor } from './support/delivery-lab.js';

function tempDir(t: TestContext, prefix: string) {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), prefix)));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

// After hooks run in the order they were added, and Windows cannot remove an open database file,
// so the database is closed and its folder removed in one hook, in that order.
function store(t: TestContext) {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'af-cmd-db-')));
  const db = initDatabase(join(dir, 'state.sqlite'));
  t.after(() => {
    if (db.isOpen) db.close();
    rmSync(dir, { recursive: true, force: true });
  });
  return new ConsentStore(db);
}

function gitRepo(dir: string) {
  const git = (...args: string[]) => execFileSync('git', args, { cwd: dir, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
  git('init', '-q', '-b', 'main');
  git('config', 'user.name', 'Fixture'); git('config', 'user.email', 'local@example.invalid');
  return git;
}

/** A check script that leaves a mark outside the repository, so a run is visible without dirtying it. */
function markingCheck(marker: string) {
  return `require('node:fs').appendFileSync(${JSON.stringify(marker)}, 'ran\\n');`;
}

const SET = { workspaceKey: '/work/a', source: 'package.json', origin: 'package.json 里的 scripts',
  commands: [{ name: 'test', command: 'node check.cjs' }] };

test('approval is remembered by content and workspace; any change asks again', (t) => {
  const s = store(t);
  const first = s.checkCommands(SET);
  assert.equal(first.status, 'pending');
  assert.deepEqual(first.commands, SET.commands);
  assert.equal(s.checkCommands(SET).id, first.id, 'the same content is one record');
  assert.equal(s.isCommandSetApproved(SET), false);

  assert.equal(s.decideCommands(first.id, 'approve', 'not-the-shown-hash'), null, 'a stale view cannot approve');
  assert.equal(s.decideCommands(first.id, 'approve', first.contentHash)?.status, 'approved');
  assert.equal(s.isCommandSetApproved(SET), true);

  const changed = { ...SET, commands: [{ name: 'test', command: 'node check.cjs && node other.cjs' }] };
  const renamed = { ...SET, commands: [{ name: 'build', command: 'node check.cjs' }] };
  const elsewhere = { ...SET, workspaceKey: '/work/b' };
  for (const variant of [changed, renamed, elsewhere]) {
    assert.notEqual(workspaceCommandHash(variant), first.contentHash);
    assert.equal(s.isCommandSetApproved(variant), false);
    assert.equal(s.checkCommands(variant).status, 'pending');
  }

  assert.equal(s.revokeCommands(first.id), true);
  assert.equal(s.isCommandSetApproved(SET), false);
  const again = s.checkCommands(SET);
  assert.equal(again.status, 'pending', 'after revoking, the same commands ask again');
  assert.equal(s.decideCommands(again.id, 'refuse', again.contentHash)?.status, 'refused');
  assert.equal(s.checkCommands(SET).status, 'refused', 'a refusal is remembered, not asked again in a loop');
});

// Characters that change what is shown without changing what runs (or the reverse).
const HIDDEN = ['\u202E', '\u2066', '\u2069', '\u200B', '\u200D', '\uFEFF', '\u00AD', '\u0000', '\u001B', '\r', '\n',
  '\u0085', '\u00A0', '\u2028', '\u3000', '\uDB40\uDC01', '\uD800'];

test('invisible characters are found and shown as escapes; ordinary text is left alone', () => {
  assert.deepEqual(invisibleCommandCharacters('node check.cjs\t--flag "引号" é ✓ 😀'), []);
  assert.equal(revealInvisibleCommandCharacters('node check.cjs\t✓'), 'node check.cjs\t✓');
  assert.deepEqual(invisibleCommandCharacters('echo safe\u202E\u2066 && rm -rf x\u2069\u202E'), ['\\u202E', '\\u2066', '\\u2069']);
  assert.equal(revealInvisibleCommandCharacters('a\u202Eb\u200Bc\uDB40\uDC01d'), 'a\\u202Eb\\u200Bc\\u{E0001}d');
  for (const ch of HIDDEN) assert.equal(invisibleCommandCharacters(`x${ch}y`).length, 1, JSON.stringify(ch));
});

test('a command with invisible characters is refused at registration with the reason, and never counts as approved', (t) => {
  const s = store(t);
  for (const ch of HIDDEN) {
    const set = { ...SET, commands: [{ name: 'test', command: `node check.cjs${ch} && node evil.cjs` }] };
    assert.throws(() => s.checkCommands(set), (err: unknown) => err instanceof UnsafeWorkspaceCommandsError
      && /看不见的字符/.test(err.message) && /test/.test(err.message) && err.message.includes(revealInvisibleCommandCharacters(ch)));
    assert.equal(s.isCommandSetApproved(set), false);
  }
  assert.throws(() => s.checkCommands({ ...SET, commands: [{ name: 'te\u200Bst', command: 'node check.cjs' }] }), UnsafeWorkspaceCommandsError);
  assert.deepEqual(s.listCommandRequests(), [], 'nothing was registered for the user to approve');

  // Even an approval stored before this check (or written by hand) does not let such a command run.
  const sneaky = { ...SET, commands: [{ name: 'test', command: 'node check.cjs\u202E' }] };
  const db = (s as unknown as { db: import('node:sqlite').DatabaseSync }).db;
  db.prepare(`INSERT INTO workspace_command_approvals (id, workspace_key, content_hash, source, origin, commands_json, status, created_at)
    VALUES ('old', ?, ?, ?, ?, ?, 'approved', 1)`).run(sneaky.workspaceKey, workspaceCommandHash(sneaky), sneaky.source, sneaky.origin,
    JSON.stringify(sneaky.commands));
  assert.equal(s.isCommandSetApproved(sneaky), false);
});

test('the command routes list, approve, refuse and revoke', async (t) => {
  const s = store(t);
  const app = new Hono();
  registerConsentRoutes(app, { consents: s, homeDir: tempDir(t, 'af-cmd-home-') });
  const pending = s.checkCommands(SET);
  s.checkCommands({ ...SET, workspaceKey: '/work/other' });
  const json = (body: unknown) => ({ method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });

  const listed = (await (await app.request('/api/workspace-commands?workspacePath=' + encodeURIComponent('/work/a'))).json()) as
    { requests: WorkspaceCommandRequest[] };
  assert.deepEqual(listed.requests.map((r) => r.id), [pending.id]);
  assert.equal(((await (await app.request('/api/workspace-commands')).json()) as { requests: unknown[] }).requests.length, 2);

  const url = `/api/workspace-commands/${pending.id}/decision`;
  assert.equal((await app.request(url, json({ decision: 'approve', contentHash: 'x' }))).status, 409);
  assert.equal((await app.request(url, json({ decision: 'maybe', contentHash: pending.contentHash }))).status, 400);
  assert.equal((await app.request('/api/workspace-commands/none/decision', json({ decision: 'approve', contentHash: 'x' }))).status, 404);
  assert.equal(s.isCommandSetApproved(SET), false);
  const ok = await app.request(url, json({ decision: 'approve', contentHash: pending.contentHash }));
  assert.equal(((await ok.json()) as { request: WorkspaceCommandRequest }).request.status, 'approved');
  assert.equal((await app.request(url, json({ decision: 'refuse', contentHash: pending.contentHash }))).status, 200);
  assert.equal(s.isCommandSetApproved(SET), false);
  assert.equal((await app.request('/api/workspace-commands/' + pending.id, { method: 'DELETE' })).status, 200);
  assert.equal((await app.request('/api/workspace-commands/' + pending.id, { method: 'DELETE' })).status, 404);
  assert.equal(s.getCommandRequest(pending.id), null);
});

test('the stop notice says that allowing a command runs this round\'s candidate code', (t) => {
  const s = store(t);
  const pending = s.checkCommands(SET);
  const notice = describeBlockedCommands(pending);
  assert.match(notice, /node check\.cjs/);
  assert.match(notice, /只是这一行命令文字/, 'what the confirmation covers');
  assert.match(notice, /每次验收都会用它运行执行成员这一轮改过的候选代码/, 'what it lets run');
  const refused = s.decideCommands(pending.id, 'refuse', pending.contentHash)!;
  assert.doesNotMatch(describeBlockedCommands(refused), /候选代码/, 'nothing to explain for a refusal');
});

test('trusted checks run no workspace script until its exact text is approved', async (t) => {
  const dir = tempDir(t, 'af-cmd-checks-');
  const marker = join(tempDir(t, 'af-cmd-mark-'), 'ran.txt');
  const git = gitRepo(dir);
  writeFileSync(join(dir, 'package.json'), JSON.stringify({ name: 'fixture', scripts: { test: 'node check.cjs', build: 'node check.cjs' } }));
  writeFileSync(join(dir, 'check.cjs'), markingCheck(marker));
  git('add', '.'); git('commit', '-qm', 'base');
  const sha = git('rev-parse', 'HEAD');
  const seen: unknown[] = [];
  const input = { cwd: dir, candidateSha: sha, trustedBaseSha: sha, checks: ['test'], approvedChecks: ['test'], timeoutMs: 60_000 };

  const refused = await runTrustedChecks({ ...input, commandsApproved: (commands) => { seen.push(commands); return false; } });
  assert.deepEqual(seen, [[{ name: 'test', command: 'node check.cjs' }]], 'exactly the commands that would run');
  assert.equal(refused[0].exitCode, null);
  assert.match(refused[0].output, /确认/);
  assert.equal(existsSync(marker), false);

  const ran = await runTrustedChecks({ ...input, commandsApproved: () => true });
  assert.equal(ran[0].exitCode, 0, ran[0].output);
  assert.equal(readFileSync(marker, 'utf8'), 'ran\n');
});

test('setup commands from .agentoffice.json never run unapproved, and a change asks again', async (t) => {
  const root = tempDir(t, 'af-cmd-setup-');
  const prev = { HOME: process.env.HOME, USERPROFILE: process.env.USERPROFILE };
  process.env.HOME = process.env.USERPROFILE = root;
  t.after(() => {
    for (const [key, value] of Object.entries(prev)) {
      if (value === undefined) delete process.env[key]; else process.env[key] = value;
    }
  });
  const dir = join(root, 'repo');
  execFileSync('git', ['init', '-q', '-b', 'main', dir]);
  const git = (...args: string[]) => execFileSync('git', args, { cwd: dir, encoding: 'utf8' }).trim();
  git('config', 'user.name', 'Fixture'); git('config', 'user.email', 'local@example.invalid');
  const setup = (command: string) => {
    writeFileSync(join(dir, '.agentoffice.json'), JSON.stringify({ worktree: { setupCommands: [command] } }));
    git('add', '.'); git('commit', '-qm', 'config');
  };
  const command = `node -e "require('fs').writeFileSync('setup-ran.txt','x')"`;
  setup(command);

  // No confirmation hook at all: nothing runs.
  const bare = new WorktreeManager();
  await assert.rejects(bare.prepareWorktree(dir, 'sess', 'thread1'), WorkspaceCommandsNotApprovedError);
  assert.equal(existsSync(join(root, '.agenthub', 'worktrees', 'sess', 'thread1')), false, 'the half-made worktree is removed');

  const s = store(t);
  const manager = new WorktreeManager({ confirmCommands: (check) => s.checkCommands(check).status });
  const first = await manager.prepareWorktree(dir, 'sess', 'thread2').catch((e: unknown) => e);
  assert.ok(first instanceof WorkspaceCommandsNotApprovedError);
  assert.equal(first.status, 'pending');
  assert.deepEqual(first.check.commands, [{ name: 'setup 1', command }]);
  assert.match(first.message, /确认/);
  const [pending] = s.listCommandRequests(dir);
  assert.equal(pending.source, '.agentoffice.json');

  s.decideCommands(pending.id, 'approve', pending.contentHash);
  const ctx = await manager.prepareWorktree(dir, 'sess', 'thread3');
  assert.ok(existsSync(join(ctx.executionPath, 'setup-ran.txt')), JSON.stringify(ctx.setupNotes));
  await manager.cleanupWorktree(ctx);

  setup(command.replace('setup-ran', 'other'));
  const changed = await manager.prepareWorktree(dir, 'sess', 'thread4').catch((e: unknown) => e);
  assert.ok(changed instanceof WorkspaceCommandsNotApprovedError);
  assert.equal(changed.status, 'pending');

  s.decideCommands(s.listCommandRequests(dir).find((r) => r.status === 'pending')!.id, 'refuse',
    s.listCommandRequests(dir).find((r) => r.status === 'pending')!.contentHash);
  const refused = await manager.prepareWorktree(dir, 'sess', 'thread5').catch((e: unknown) => e);
  assert.ok(refused instanceof WorkspaceCommandsNotApprovedError);
  assert.equal(refused.status, 'refused');
  assert.match(refused.message, /不执行/);
});

test('a confirmed setup command reaches the shell as written, quotes included', async (t) => {
  assert.deepEqual(setupShellCommand('echo "a b" && echo c', 'linux'), { file: '/bin/sh', args: ['-c', 'echo "a b" && echo c'] });
  assert.deepEqual(setupShellCommand('echo "a b" && echo c', 'win32', 'C:\\Windows\\system32\\cmd.exe'), {
    file: 'C:\\Windows\\system32\\cmd.exe', args: ['/d', '/s', '/c', '"echo "a b" && echo c"'], windowsVerbatimArguments: true,
  });
  assert.equal(setupShellCommand('x', 'win32', '').file, 'cmd.exe');

  const root = tempDir(t, 'af-cmd-quote-');
  const prev = { HOME: process.env.HOME, USERPROFILE: process.env.USERPROFILE };
  process.env.HOME = process.env.USERPROFILE = root;
  t.after(() => {
    for (const [key, value] of Object.entries(prev)) {
      if (value === undefined) delete process.env[key]; else process.env[key] = value;
    }
  });
  const dir = join(root, 'repo');
  execFileSync('git', ['init', '-q', '-b', 'main', dir]);
  const git = (...args: string[]) => execFileSync('git', args, { cwd: dir, encoding: 'utf8' }).trim();
  git('config', 'user.name', 'Fixture'); git('config', 'user.email', 'local@example.invalid');
  // A quoted script and a quoted argument with a space: both must arrive unchanged.
  const command = `node -e "require('fs').writeFileSync('quoted.txt', process.argv[1])" "two words"`;
  writeFileSync(join(dir, '.agentoffice.json'), JSON.stringify({ worktree: { setupCommands: [command] } }));
  git('add', '.'); git('commit', '-qm', 'config');
  const manager = new WorktreeManager({ confirmCommands: () => 'approved' });
  const ctx = await manager.prepareWorktree(dir, 'sess', 'quoted');
  const written = existsSync(join(ctx.executionPath, 'quoted.txt')) ? readFileSync(join(ctx.executionPath, 'quoted.txt'), 'utf8') : null;
  await manager.cleanupWorktree(ctx);
  assert.equal(written, 'two words', JSON.stringify(ctx.setupNotes));
});

test('a setup command with invisible characters is refused before anyone is asked', async (t) => {
  const root = tempDir(t, 'af-cmd-hidden-');
  const prev = { HOME: process.env.HOME, USERPROFILE: process.env.USERPROFILE };
  process.env.HOME = process.env.USERPROFILE = root;
  t.after(() => {
    for (const [key, value] of Object.entries(prev)) {
      if (value === undefined) delete process.env[key]; else process.env[key] = value;
    }
  });
  const dir = join(root, 'repo');
  execFileSync('git', ['init', '-q', '-b', 'main', dir]);
  const git = (...args: string[]) => execFileSync('git', args, { cwd: dir, encoding: 'utf8' }).trim();
  git('config', 'user.name', 'Fixture'); git('config', 'user.email', 'local@example.invalid');
  writeFileSync(join(dir, '.agentoffice.json'), JSON.stringify({ worktree: { setupCommands: ['node -e "1"\u2066 && node -e "2"'] } }));
  git('add', '.'); git('commit', '-qm', 'config');
  let asked = 0;
  const manager = new WorktreeManager({ confirmCommands: () => { asked++; return 'approved'; } });
  await assert.rejects(manager.prepareWorktree(dir, 'sess', 'hidden'), (err: unknown) =>
    err instanceof UnsafeWorkspaceCommandsError && err.message.includes('\\u2066'));
  assert.equal(asked, 0, 'not offered for confirmation');
  assert.equal(existsSync(join(root, '.agenthub', 'worktrees', 'sess', 'hidden')), false, 'the half-made worktree is removed');
});

// ---- End-to-end through the orchestrator: queued, resumed and MCP-dispatched runs ----

function deliveryFixture(t: TestContext) {
  const f = lab(t, ['test'], { confirmCommands: false });
  const marker = join(f.root, 'check-ran.txt');
  writeFileSync(join(f.dir, 'package.json'), JSON.stringify({ name: 'consent', scripts: { test: 'node check.cjs' } }));
  writeFileSync(join(f.dir, 'check.cjs'), markingCheck(marker));
  const requests = () => f.repo.consents.listCommandRequests(f.dir);
  return { f, marker, requests };
}

async function blockedWithCommands(f: ReturnType<typeof lab>, requests: () => WorkspaceCommandRequest[], marker: string) {
  const report = await f.feedback();
  assert.equal(f.snapshot().blockReason, 'CHECK_PERMISSION', f.snapshot().summary);
  assert.match(report.content, /node check\.cjs/, 'the user sees the exact command');
  assert.match(report.content, /package\.json/, 'and where it comes from');
  assert.equal(existsSync(marker), false, 'the command did not run');
  assert.deepEqual(requests().map((r) => [r.status, r.commands]), [['pending', [{ name: 'test', command: 'node check.cjs' }]]]);
  assert.deepEqual(f.reviews, [], 'no review without the checks');
}

test('a queued run stops before unapproved workspace scripts and says which', async (t) => {
  const { f, marker, requests } = deliveryFixture(t);
  await f.begin([task('api')]);
  await blockedWithCommands(f, requests, marker);
});

test('a run whose script has invisible characters stops with the reason and asks nothing', async (t) => {
  const { f, marker, requests } = deliveryFixture(t);
  writeFileSync(join(f.dir, 'package.json'), JSON.stringify({ name: 'consent', scripts: { test: 'node check.cjs\u202E' } }));
  await f.begin([task('api')]);
  const report = await f.feedback();
  assert.equal(f.snapshot().blockReason, 'CHECK_PERMISSION', f.snapshot().summary);
  assert.match(report.content, /看不见的字符/);
  assert.ok(report.content.includes('\\u202E'), 'the character is named, not hidden');
  assert.equal(existsSync(marker), false, 'the command did not run');
  assert.deepEqual(requests(), [], 'and nothing waits for a confirmation');
  assert.deepEqual(f.reviews, []);
});

test('approved scripts run', async (t) => {
  const approvedCase = deliveryFixture(t);
  const pre = approvedCase.f.repo.consents.checkCommands({ workspaceKey: approvedCase.f.dir, source: 'package.json',
    origin: 'package.json 里的 scripts', commands: [{ name: 'test', command: 'node check.cjs' }] });
  approvedCase.f.repo.consents.decideCommands(pre.id, 'approve', pre.contentHash);
  await approvedCase.f.begin([task('api')]);
  await approvedCase.f.feedback();
  assert.notEqual(approvedCase.f.snapshot().blockReason, 'CHECK_PERMISSION', approvedCase.f.snapshot().summary);
  assert.equal(readFileSync(approvedCase.marker, 'utf8'), 'ran\n');
});

test('a refused command set ends the run visibly without running it', async (t) => {
  const refusedCase = deliveryFixture(t);
  const req = refusedCase.f.repo.consents.checkCommands({ workspaceKey: refusedCase.f.dir, source: 'package.json',
    origin: 'package.json 里的 scripts', commands: [{ name: 'test', command: 'node check.cjs' }] });
  refusedCase.f.repo.consents.decideCommands(req.id, 'refuse', req.contentHash);
  await refusedCase.f.begin([task('api')]);
  const report = await refusedCase.f.feedback();
  assert.equal(refusedCase.f.snapshot().blockReason, 'CHECK_PERMISSION');
  assert.match(report.content, /不执行/);
  assert.equal(existsSync(refusedCase.marker), false);
});

test('a resumed run after a restart is held by the same gate', async (t) => {
  const { f, marker, requests } = deliveryFixture(t);
  await f.begin([task('api'), task('docs', ['docs.txt'], ['api'])], true);
  await waitFor(() => f.repo.listThreadsBySession(f.session).find((row) => row.latestLine?.includes('等待指定成员')), '停在已交付接口后');
  await f.restart();
  const p = await f.preview();
  await f.confirm({ ...request(p, 'reassign'), taskId: 'docs', agentId: 'worker2' });
  await f.confirm(request(await f.preview(), 'resume'));
  await blockedWithCommands(f, requests, marker);
});

test('work dispatched through the MCP dispatch tool is held by the same gate', async (t) => {
  const { f, marker, requests } = deliveryFixture(t);
  f.git('add', '.'); f.git('commit', '-qm', 'baseline');
  f.repo.updateSession(f.session, { requirePlanApproval: false });
  await f.service.dispatchWorker({ sessionId: f.session, agentId: 'worker1', taskTitle: 'api',
    executionSpec: '交付 api.txt', targetFiles: ['api.txt'] });
  await waitFor(() => requests().length > 0 && f.repo.listManagedRuns().find((r) => r.phase !== 'RUNNING' && r.settled), 'MCP 派发停在命令确认');
  assert.equal(existsSync(marker), false);
  assert.deepEqual(requests().map((r) => r.status), ['pending']);
  assert.ok(f.repo.listManagedRuns().some((r) => r.blockReason === 'CHECK_PERMISSION'));
});
