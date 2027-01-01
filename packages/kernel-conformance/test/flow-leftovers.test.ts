import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, renameSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { describe, it } from 'node:test';
import { approveAsShown, kernelLogTail, policyFor, requestPlan, startFlowKernel, task, until, WORKER } from '../src/flow.js';
import { kernelFeatures } from '../src/kernel.js';
import { leftoversListed } from '../src/start-writes.js';
import { dbPath } from '../src/world-db.js';

// Nothing that happens without the user's yes may delete a member's folder, its registration in the project or its
// branch: not a start, not the recovery of a run, not the quarantine list. This asks the whole program, not a function of
// it, so whatever clean-up is put into a start again under whichever name fails here.

/** Every file below `dir` with its bytes; folders and links by themselves. */
function contents(dir: string): Map<string, string> {
  const all = new Map<string, string>();
  const walk = (at: string) => {
    for (const name of readdirSync(at)) {
      const file = path.join(at, name);
      const kind = lstatSync(file);
      if (kind.isDirectory()) { all.set(file, 'folder'); walk(file); }
      else all.set(file, kind.isSymbolicLink() ? 'link' : readFileSync(file).toString('base64'));
    }
  };
  if (existsSync(dir)) walk(dir);
  return all;
}

const skip = kernelFeatures().includes('process-containment') ? false : 'only the Rust kernel keeps a list of leftovers';

describe('folders of members that nobody uses', { skip }, () => {
  it('a start with one of every kind, and an interrupted run, leaves every folder, registration and branch', { timeout: 180_000 }, async t => {
    const first = await startFlowKernel(t, {
      script: { plan: { tasks: [task('left', 'src/left.ts')] }, workers: [{ match: '[执行单] left ', write: { 'src/left.ts': 'export const left = 1;\n' }, hang: true }] },
    });
    const events = await first.ws<any>();
    const sessionId = (await first.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal((await first.api<any>('PUT /api/routing-policy', { body: policyFor(first.workspace) })).status, 200);
    const card = await requestPlan(first, events, sessionId);
    assert.equal((await approveAsShown(first, sessionId, { planId: card.message.planPayload.planId, messageId: card.message.id })).status, 200);
    const running = await events.waitFor('THREAD_UPDATED', e => e.thread.sessionId === sessionId && e.thread.status === 'RUNNING' && e.thread.agentId === WORKER && e.thread.worktreePath, 60_000);
    await until(() => first.calls().some(c => c.event === 'hang'), 'the worker waiting');
    await first.stop();

    const data = path.join(first.home, '.agenthub');
    const base = path.join(data, 'worktrees');
    const temp = path.join(first.root, 'tmp');
    const git = (cwd: string, ...args: string[]) => execFileSync('git', args, { cwd, encoding: 'utf8', stdio: 'pipe', windowsHide: true });
    const member = (session: string, thread: string, repo = first.workspace) => {
      const dir = path.join(base, session, thread);
      git(repo, 'worktree', 'add', '-q', '-b', 'agentoffice/' + thread, dir, 'HEAD');
      return dir;
    };
    // Untouched, with files, with a commit that no branch has, and one whose folder is gone and whose registration is not.
    member('gone', 'thr_untouched');
    writeFileSync(path.join(member('gone', 'thr_files'), 'new.txt'), 'work\n');
    const loose = member('gone', 'thr_loose');
    git(loose, 'checkout', '-q', '--detach');
    git(loose, 'commit', '-q', '--allow-empty', '-m', 'only here');
    rmSync(member('gone', 'thr_away'), { recursive: true });
    // Where a stop came into a probe, a deletion that had not begun and one that had, also in a conversation that is there.
    const probed = member('gone', 'thr_probed');
    renameSync(probed, probed + '.af-probe-1-0');
    const going = member(sessionId, 'thr_going');
    renameSync(going, going + '.deleting');
    const half = member('gone', 'thr_half');
    renameSync(half, half + '.deleting');
    rmSync(path.join(half + '.deleting', '.git'));
    const entry = (dir: string, more: object) => ({ path: dir, repository: first.workspace, why: 'x', foundAt: 1, state: 'removing', confirmedAt: 1, run: 'stopped', ...more });
    writeFileSync(path.join(data, 'worktree-leftovers.json'), JSON.stringify({ version: 1, entries: [entry(going, {}), entry(half, { touched: true })] }));
    // Quarantined: idle and untouched, which is what used to be reclaimed; and a candidate, which is quarantined too.
    const quarantined = member('gone', 'thr_quarantined');
    const candidate = path.join(temp, 'agentoffice-run-quarantined', 'checkout');
    git(first.workspace, 'worktree', 'add', '-q', '-b', 'agentoffice/run-quarantined', candidate, 'HEAD');
    const db = new DatabaseSync(dbPath(first.home));
    const listed = [
      { path: quarantined, branchName: 'agentoffice/thr_quarantined', kind: 'shutdown' },
      { path: candidate, branchName: 'agentoffice/run-quarantined', kind: 'shutdown' },
      { path: path.join(base, 'gone', 'thr_away'), branchName: 'agentoffice/thr_away', kind: 'shutdown' },
    ].map(one => ({ workspacePath: first.workspace, reason: '关机时退出仍未确认', pids: [], at: 1, ...one }));
    db.prepare("INSERT INTO app_settings (key, value_json, updated_at) VALUES ('worktree_quarantine:v1', ?, 1) ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json").run(JSON.stringify(listed));
    db.close();
    // Candidates of nobody: the project answers, or is not there.
    git(first.workspace, 'worktree', 'add', '-q', '-b', 'agentoffice/run-nobody', path.join(temp, 'agentoffice-run-nobody', 'checkout'), 'HEAD');
    const lost = path.join(temp, 'agentoffice-run-lost', 'checkout');
    mkdirSync(lost, { recursive: true });
    writeFileSync(path.join(lost, '.git'), `gitdir: ${path.join(first.root, 'not-plugged-in', '.git', 'worktrees', 'checkout')}\n`);
    writeFileSync(path.join(lost, 'result.txt'), 'work\n');
    // What the program did not put there: a file, a folder that is no work tree, a link.
    writeFileSync(path.join(base, 'notes.md'), 'work\n');
    mkdirSync(path.join(base, 'gone', 'plain', 'deep'), { recursive: true });
    writeFileSync(path.join(base, 'gone', 'plain', 'deep', 'work.txt'), 'work\n');
    mkdirSync(path.join(first.root, 'outside'));
    writeFileSync(path.join(first.root, 'outside', 'precious.txt'), 'work\n');
    symlinkSync(path.join(first.root, 'outside'), path.join(base, 'gone', 'link'), 'junction');

    const places = () => {
      const all = [base, temp, path.join(first.root, 'outside'), path.join(first.workspace, '.git', 'worktrees')].map(contents);
      return {
        files: new Map(all.flatMap(one => [...one])),
        branches: git(first.workspace, 'for-each-ref', '--format=%(refname) %(objectname)'),
        registered: git(first.workspace, 'worktree', 'list', '--porcelain'),
      };
    };
    const before = places();
    assert.ok(existsSync(String(running.thread.worktreePath)), 'the member of the interrupted run has one, too');
    const check = (when: string) => {
      const now = places();
      const less = [...before.files].filter(([file, was]) => now.files.get(file) !== was).map(([file]) => file);
      assert.deepEqual(less, [], when + ': gone or changed' + kernelLogTail(first, 60));
      for (const line of before.branches.trim().split('\n')) assert.ok(now.branches.includes(line), when + ': branch ' + line);
      for (const line of before.registered.trim().split(/\r?\n/)) assert.ok(now.registered.includes(line), when + ': registration ' + line);
    };
    for (const start of ['first', 'second']) {
      const kernel = await startFlowKernel(t, { reuse: { root: first.root, home: first.home, workspace: first.workspace } });
      await until(async () => {
        const lines = (await kernel.api<any>('GET /api/logs/recent')).body.lines.map((line: string) => JSON.parse(line));
        return lines.some((l: any) => l.pid === kernel.pid && l.component === 'WORKTREE' && /不再使用的成员工作目录.*没有动它们/.test(l.message));
      }, 'the log about left-over work trees', 60_000);
      const runs = (await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId } })).body;
      assert.ok(runs.some((run: any) => run.phase === 'INTERRUPTED'), JSON.stringify(runs));
      check(start + ' start');
      // That nothing goes a little later can only be watched for a while.
      await new Promise(done => setTimeout(done, 3_000));
      check(start + ' start, later');
      await kernel.stop();
      check(start + ' stop');
    }
    const list = JSON.parse(readFileSync(path.join(data, 'worktree-leftovers.json'), 'utf8')).entries as { path: string; state: string }[];
    const state = (dir: string) => list.find(e => path.normalize(e.path) === path.normalize(dir))?.state;
    assert.equal(state(going), 'left', 'it was put down and not begun');
    assert.equal(state(half), 'half');
    assert.equal(state(quarantined), 'left');
  });

  it('striking out a gone entry broadcasts WORKTREE_LEFTOVERS_UPDATED', { timeout: 60_000 }, async t => {
    const kernel = await startFlowKernel(t, { script: { plan: { tasks: [] }, workers: [] } });
    const data = path.join(kernel.home, '.agenthub');
    const gonePath = path.join(data, 'worktrees', 'gone', 'thr_strike_ws');
    // The start writes this file, too, and sends the same event for it.
    await leftoversListed(kernel);
    writeFileSync(
      path.join(data, 'worktree-leftovers.json'),
      JSON.stringify({
        version: 1,
        entries: [{ path: gonePath, repository: kernel.workspace, why: '文件夹已不在', foundAt: 1, state: 'gone' }],
      }),
    );
    const events = await kernel.ws<any>();
    const res = await kernel.api<any>('POST /api/worktree-leftovers/strike-out', { body: { path: gonePath } });
    assert.equal(res.status, 200, JSON.stringify(res.body));
    const signal = await events.waitFor('WORKTREE_LEFTOVERS_UPDATED', () => true, 15_000);
    assert.deepEqual(signal, { type: 'WORKTREE_LEFTOVERS_UPDATED' });
    const after = await kernel.api<any>('GET /api/worktree-leftovers');
    assert.equal(after.status, 200);
    assert.equal(after.body.entries.length, 0);
  });
});
