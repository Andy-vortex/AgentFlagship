import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, it, type TestContext } from 'node:test';
import { approveAsShown, policyFor, requestPlan, startFlowKernel, task, until } from '../src/flow.js';
import { startKernel, type Kernel } from '../src/kernel.js';

// Deleting a conversation: what its members left in their work trees is named to the user first, and goes only with a
// yes to exactly that. And what a start does with the candidate of a project that is out of reach.

const git = (cwd: string, ...args: string[]) =>
  execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@example.invalid', '-c', 'commit.gpgsign=false', ...args], { cwd, stdio: 'pipe', encoding: 'utf8', windowsHide: true });

function project(root: string): string {
  const repo = path.join(root, 'member-project');
  mkdirSync(repo);
  git(repo, 'init', '-q', '-b', 'main');
  writeFileSync(path.join(repo, 'a.txt'), 'a\n');
  git(repo, 'add', '-A');
  git(repo, 'commit', '-q', '-m', 'first');
  return repo;
}

/** A conversation and a way to give it members with a work tree, as the kernel makes one. */
async function conversation(kernel: Kernel, repo: string) {
  const created = await kernel.api<any>('POST /api/sessions', { body: { title: '有成果的对话' } });
  const id: string = created.body.session.session.id;
  const member = (thread: string) => {
    const dir = path.join(kernel.home, '.agenthub', 'worktrees', id, thread);
    git(repo, 'worktree', 'add', '-q', '-b', 'agentoffice/' + thread, dir, 'HEAD');
    return dir;
  };
  const remove = (discard?: string) => kernel.api<any>('DELETE /api/sessions/{id}', { params: { id }, ...(discard ? { query: { discard } } : {}) });
  const there = async () => (await kernel.api<any>('GET /api/sessions/{id}', { params: { id } })).status === 200;
  return { id, member, remove, there };
}

const branches = (repo: string) => git(repo, 'branch', '--list', 'agentoffice/*', '--format=%(refname:short)').trim().split('\n');

/** The kernel's list of folders no conversation uses. */
function leftovers(kernel: Kernel): any[] {
  const file = path.join(kernel.home, '.agenthub', 'worktree-leftovers.json');
  return existsSync(file) ? JSON.parse(readFileSync(file, 'utf8')).entries : [];
}

describe('deleting a conversation', () => {
  it('names what only its members have, and deletes it only with a yes to exactly that', async t => {
    const kernel = await startKernel(t);
    const repo = project(kernel.root);
    const chat = await conversation(kernel, repo);
    const [changed, fresh, committed, untouched] = ['thr_changed', 'thr_new', 'thr_committed', 'thr_untouched'].map(chat.member);
    writeFileSync(path.join(changed, 'a.txt'), 'hours of work\n');
    writeFileSync(path.join(fresh, 'new.txt'), 'not recorded\n');
    writeFileSync(path.join(committed, 'done.txt'), 'committed\n');
    git(committed, 'add', '-A');
    git(committed, 'commit', '-q', '-m', 'done');

    const asked = await chat.remove();
    assert.equal(asked.status, 409, 'not deleted without a word');
    assert.equal(asked.body.code, 'SESSION_HAS_WORK');
    assert.equal(asked.body.changed, false);
    assert.deepEqual(asked.body.members.map((m: any) => m.thread), ['thr_changed', 'thr_committed', 'thr_new'], 'and not the one with nothing in it');
    const of = (body: any, thread: string) => body.members.find((m: any) => m.thread === thread);
    assert.match(of(asked.body, 'thr_changed').goes.join(), /a\.txt/);
    assert.match(of(asked.body, 'thr_new').goes.join(), /new\.txt/);
    assert.deepEqual(of(asked.body, 'thr_committed').goes, [], 'a commit on the branch of the member stays');
    assert.match(of(asked.body, 'thr_committed').stays.join(), /有提交还没有合入.*分支 agentoffice\/thr_committed 留着/);
    assert.match(of(asked.body, 'thr_new').stays.join(), /分支 agentoffice\/thr_new 留着/);
    assert.deepEqual(asked.body.members.flatMap((m: any) => m.unclear), []);
    assert.ok(await chat.there());
    assert.equal(readFileSync(path.join(changed, 'a.txt'), 'utf8'), 'hours of work\n');

    // The yes is to what was shown: it does not cover another file the member writes between the two clicks, …
    writeFileSync(path.join(fresh, 'second.txt'), 'not recorded either\n');
    const more = await chat.remove(asked.body.seen);
    assert.deepEqual([more.status, more.body.changed], [409, true], JSON.stringify(more.body));
    assert.match(of(more.body, 'thr_new').goes.join(), /second\.txt/);
    assert.ok(await chat.there());
    // … nor what is written to a file that was shown.
    writeFileSync(path.join(fresh, 'new.txt'), 'not recorded, and more\n');
    const again = await chat.remove(more.body.seen);
    assert.equal(again.status, 409);
    assert.equal(again.body.changed, true);
    assert.notEqual(again.body.seen, asked.body.seen);
    assert.ok(await chat.there());
    assert.equal(readFileSync(path.join(fresh, 'new.txt'), 'utf8'), 'not recorded, and more\n');

    const gone = await chat.remove(again.body.seen);
    assert.equal(gone.status, 200, JSON.stringify(gone.body));
    assert.match(gone.body.stays.join(), /分支 agentoffice\/thr_changed、agentoffice\/thr_committed、agentoffice\/thr_new、agentoffice\/thr_untouched 留着/);
    assert.equal(await chat.there(), false);
    await until(() => [changed, fresh, committed, untouched].every(dir => !existsSync(dir)), 'the work trees are gone');
    assert.deepEqual(branches(repo), ['agentoffice/thr_changed', 'agentoffice/thr_committed', 'agentoffice/thr_new', 'agentoffice/thr_untouched']);
    assert.equal(git(repo, 'show', 'agentoffice/thr_committed:done.txt'), 'committed\n');
    // Each was put down before it went.
    const list = await until(() => {
      const all = leftovers(kernel);
      return all.every(one => one.state === 'removed') ? all : undefined;
    }, 'the list says that they are gone');
    assert.deepEqual(list.map(one => one.thread).sort(), ['thr_changed', 'thr_committed', 'thr_new', 'thr_untouched']);
    assert.ok(list.every(one => one.confirmedAt), JSON.stringify(list));
  });

  it('asks nothing when the members left nothing', async t => {
    const kernel = await startKernel(t);
    const chat = await conversation(kernel, project(kernel.root));
    const dir = chat.member('thr_untouched');
    const gone = await chat.remove();
    assert.equal(gone.status, 200, JSON.stringify(gone.body));
    assert.equal(gone.body.stays.length, 1);
    assert.match(gone.body.stays[0], /^分支 agentoffice\/thr_untouched 留着/);
    await until(() => !existsSync(dir), 'the work tree is gone');
  });

  it('stays when nobody can tell what its members left', { skip: process.getuid?.() === 0 && 'root reads every folder' }, async t => {
    const kernel = await startKernel(t);
    const chat = await conversation(kernel, project(kernel.root));
    const file = path.join(chat.member('thr_hidden'), 'w.txt');
    writeFileSync(file, 'not recorded\n');
    const dir = path.join(kernel.home, '.agenthub', 'worktrees', chat.id);
    const closed = (yes: boolean) => {
      if (process.platform === 'win32') execFileSync('icacls', [dir, ...(yes ? ['/deny', '*S-1-1-0:(RD)'] : ['/remove:d', '*S-1-1-0'])], { stdio: 'ignore', windowsHide: true });
      else chmodSync(dir, yes ? 0o300 : 0o700);
    };
    closed(true);
    try {
      for (const discard of [undefined, '0'.repeat(64)]) {
        const refused = await chat.remove(discard);
        assert.deepEqual([refused.status, refused.body.code], [409, 'SESSION_FOLDERS_STAY'], JSON.stringify(refused.body));
        assert.ok(refused.body.error.includes(dir) && /原因：.*os error \d+.*把权限改回来.*然后再删一次/.test(refused.body.error), refused.body.error);
        assert.ok(await chat.there());
      }
    } finally {
      closed(false);
    }
    const asked = await chat.remove();
    assert.match(asked.body.members[0].goes.join(), /w\.txt/);
    assert.equal(asked.body.members[0].whole, true);
    assert.equal((await chat.remove(asked.body.seen)).status, 200);
    assert.ok(!existsSync(file));
  });

  it('is refused while a program is in a folder, and asks again from the start afterwards', async t => {
    const kernel = await startKernel(t);
    const chat = await conversation(kernel, project(kernel.root));
    const dirs = ['thr_a', 'thr_b'].map(chat.member);
    for (const dir of dirs) writeFileSync(path.join(dir, 'w.txt'), 'not recorded\n');
    const asked = await chat.remove();
    const program = spawn(process.execPath, ['-e', 'console.log(1); setInterval(() => {}, 1000)'], { cwd: dirs[1], stdio: ['ignore', 'pipe', 'ignore'], windowsHide: true });
    t.after(() => { program.kill(); });
    await once(program.stdout, 'data');
    const refused = await chat.remove(asked.body.seen);
    assert.deepEqual([refused.status, refused.body.code], [409, 'SESSION_FOLDERS_STAY'], JSON.stringify(refused.body));
    assert.match(refused.body.error, /thr_b（有程序正在用它）/);
    assert.ok(dirs.every(dir => existsSync(path.join(dir, 'w.txt'))), 'none of them is gone');
    assert.deepEqual(leftovers(kernel), []);
    program.kill();
    await once(program, 'exit');
    // Not quarantined for it: it is asked for as before, and goes.
    const again = await until(async () => {
      const answer = await chat.remove();
      return answer.body.code === 'SESSION_HAS_WORK' ? answer : undefined;
    }, 'the user is asked again');
    assert.equal(again.body.seen, asked.body.seen);
    const gone = await chat.remove(again.body.seen);
    assert.equal(gone.status, 200, JSON.stringify(gone.body));
    assert.ok(dirs.every(dir => !existsSync(dir)));
  });

  it('is refused while a member is at work, and its work tree stays', { timeout: 180_000 }, async t => {
    const kernel = await startFlowKernel(t);
    const events = await kernel.ws<any>();
    const id = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
    assert.equal((await kernel.api<any>('PUT /api/routing-policy', { body: policyFor(kernel.workspace, { checks: false, review: false }) })).status, 200);
    kernel.setScript({ plan: { tasks: [task('w', 'src/w.ts')] }, workers: [{ match: '[执行单] w ', write: { 'src/w.ts': 'export const w = 1;\n' }, hang: true }] });
    const card = await requestPlan(kernel, events, id);
    assert.equal((await approveAsShown(kernel, id, { planId: card.message.planPayload.planId, messageId: card.message.id })).status, 200);
    const running = await events.waitFor('THREAD_UPDATED', e => e.thread.sessionId === id && e.thread.status === 'RUNNING' && e.thread.worktreePath, 45_000);
    const file = path.join(running.thread.worktreePath, 'src', 'w.ts');
    await until(() => existsSync(file), 'the member has written its file');

    const refused = await kernel.api<any>('DELETE /api/sessions/{id}', { params: { id } });
    assert.equal(refused.status, 409, JSON.stringify(refused.body));
    assert.equal(refused.body.code, 'SESSION_AT_WORK');
    assert.ok(existsSync(file));
    assert.equal((await kernel.api<any>('GET /api/sessions/{id}', { params: { id } })).status, 200);

    // Once it has been stopped there is an answer again. Stopping a member leaves its work tree with what is only there.
    assert.equal((await kernel.api<any>('POST /api/sessions/{id}/stop-all', { params: { id } })).status, 200);
    const dir = running.thread.worktreePath;
    await events.waitFor('THREAD_UPDATED', e => e.thread.id === running.thread.id && e.thread.status === 'FAILED', 45_000);
    assert.equal(readFileSync(file, 'utf8'), 'export const w = 1;\n');
    const then = await until(async () => {
      const answer = await kernel.api<any>('DELETE /api/sessions/{id}', { params: { id } });
      return answer.body.code === 'SESSION_AT_WORK' ? undefined : answer;
    }, 'nobody is at work any more');
    assert.equal(then.body.code, 'SESSION_HAS_WORK', JSON.stringify(then.body));
    const [member] = then.body.members;
    assert.deepEqual([member.name, member.title], [running.thread.agentName, running.thread.title], 'the user is told who it was');
    assert.ok(member.name);
    // It was put on the quarantine list for that, so a deletion would not take it along, and says so.
    assert.deepEqual(member.goes, []);
    assert.ok(member.stays.some((line: string) => line.includes(path.basename(dir)) && line.includes('会留着不删') && line.includes('src/w.ts')), JSON.stringify(member));
  });
});

describe('the candidate of a run at a start', () => {
  /** A temp folder of the kernel's own with a candidate in it whose project is at `gitdir`. */
  function candidate(t: TestContext, gitdir: string) {
    const temp = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'af-conformance-temp-')));
    t.after(() => rmSync(temp, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }));
    const dir = path.join(temp, 'agentoffice-run-0a0b0c0d');
    mkdirSync(path.join(dir, 'checkout'), { recursive: true });
    writeFileSync(path.join(dir, 'checkout', '.git'), `gitdir: ${gitdir}\n`);
    writeFileSync(path.join(dir, 'checkout', 'accepted.txt'), 'accepted, not merged yet\n');
    return { temp, dir };
  }

  it('stays when its project is out of reach and the database does not know it, and is on the list of leftovers', async t => {
    // A drive that is not plugged in, and a database that was lost: nothing names the folder any more.
    const { temp, dir } = candidate(t, path.join(os.tmpdir(), 'af-no-such-drive', 'project', '.git', 'worktrees', 'checkout'));
    const kernel = await startKernel(t, { env: { TMP: temp, TEMP: temp, TMPDIR: temp } });
    const one = await until(() => {
      if (!existsSync(dir)) return { why: 'it was deleted' };
      return leftovers(kernel).find(entry => entry.path === path.join(dir, 'checkout'));
    }, 'the kernel has been through the temp folder');
    assert.match(one.why, /够不着/);
    assert.equal(one.state, 'left');
    assert.equal(readFileSync(path.join(dir, 'checkout', 'accepted.txt'), 'utf8'), 'accepted, not merged yet\n');
  });
});
