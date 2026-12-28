import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, realpathSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { GOAL, approveAsShown, approveNextPlan, requestPlan, startFlowKernel, task, until } from '../src/flow.js';
import { kernelFeatures, startKernel } from '../src/kernel.js';
import { type Work, type World, copyOf, id, importFolder, open, openForWork, recoveryOf, snapshot } from './local.js';
import { begin, planOf, session as openSession, workers } from './schedule.js';

// Nothing of a copy is deleted before the user was told what is in it, and only what they were told of.
const git = (dir: string, ...args: string[]) =>
  execFileSync('git', ['-c', 'user.name=x', '-c', 'user.email=x@localhost.invalid', ...args], { cwd: dir, encoding: 'utf8' }).trim();
const remove = (w: World, project: { id: string }, query?: Record<string, string>) => w.kernel.api<any>('DELETE /api/local-projects/{id}', { ...id(project), query });
const kinds = (answer: { body: any }): string[] => (answer.body.check?.found ?? []).map((one: any) => one.kind);
/** As a kernel notes that these copies are to be deleted. */
const mark = (file: string, ids: string[]) => {
  const notes = existsSync(file) ? JSON.parse(readFileSync(file, 'utf8')) : {};
  writeFileSync(file, JSON.stringify({ ...notes, moved: [...new Set([...(notes.moved ?? []), ...ids])] }));
};

describe('local folder projects: removing one', () => {
  it('tells first what is only in the copy, and deletes exactly what was agreed to', { timeout: 300_000 }, async t => {
    const w = await open(t, { '说明.txt': '第一版\n', 'src/a.js': 'a' });
    const project = await importFolder(w);
    const copy = realpathSync.native(copyOf(w, project));
    const mirror = path.join(copy, 'mirror');

    // B2: a branch, files a write-back kept, a stash.
    git(mirror, 'checkout', '-q', '-b', 'agentoffice/run-x');
    writeFileSync(path.join(mirror, '说明.txt'), '成员写的\n');
    git(mirror, 'commit', '-qam', 'member');
    git(mirror, 'checkout', '-q', 'main');
    writeFileSync(path.join(mirror, '说明.txt'), '存起来的\n');
    git(mirror, 'stash', '-q');
    mkdirSync(path.join(copy, 'replaced', 'wb-1'), { recursive: true });
    writeFileSync(path.join(copy, 'replaced', 'wb-1', '说明.txt'), '用户自己的版本\n');
    const before = snapshot(copy);
    const told = await remove(w, project);
    assert.deepEqual([told.status, told.body.code], [409, 'LOCAL_PROJECT_UNMERGED'], JSON.stringify(told.body));
    assert.deepEqual(snapshot(copy), before);
    for (const kind of ['branches', 'stash', 'kept']) assert.ok(kinds(told).includes(kind), `${kind}: ${JSON.stringify(told.body)}`);
    assert.deepEqual([told.body.check.changed, told.body.check.folder.state, told.body.check.files, told.body.check.path], [false, 'there', 2, copy]);

    // B5: a yes is for what was shown, not for what came since; and there is no yes without it.
    writeFileSync(path.join(mirror, '后来写的.txt'), 'x');
    for (const query of [{ seen: told.body.check.digest }, { discardUnmerged: 'true' }, { seen: 'x' }] as Record<string, string>[]) {
      const again = await remove(w, project, query);
      assert.deepEqual([again.status, kinds(again).includes('files'), existsSync(path.join(mirror, '后来写的.txt'))], [409, true, true], JSON.stringify(query));
      assert.equal(again.body.check.changed, 'seen' in query);
    }

    // The user's folder is away: this may be the last of its files, and nothing says that they are safe.
    rmSync(w.folder, { recursive: true });
    const last = await remove(w, project);
    assert.equal(last.body.check.folder.state, 'notThere');
    const said = last.body.check.about.join('\n');
    assert.ok(said.includes('这可能是这些文件的最后一份') && said.includes(copy), said);
    assert.doesNotMatch(said, /不会动/);
    w.events.clear();
    assert.equal((await remove(w, project, { seen: last.body.check.digest })).status, 200);
    assert.ok(!existsSync(copy));
    // How far it was: the looks, which can be stopped, and then the deletion.
    await w.events.waitFor('LOCAL_COPY_PROGRESS', e => e.id === project.id && e.step === 'deleting', 60_000);
    const steps = w.events.events.filter(e => e.type === 'LOCAL_COPY_PROGRESS' && e.id === project.id).map(e => e.step);
    assert.deepEqual([...new Set(steps)], ['looking', 'deleting'], JSON.stringify(steps));
    assert.equal((await remove(w, project)).status, 404);
  });

  // Of a copy no project uses the user is told and asked just as well, and what they agreed to is of this one.
  it('a copy no project uses has the same question, its own answer, and nothing that a cancel could find afterwards', { timeout: 300_000 }, async t => {
    const w = await open(t, { 'a.txt': 'a' });
    const [one, two] = ['aaaaaaaaaaaa', 'bbbbbbbbbbbb'];
    const place = (name: string) => path.join(w.kernel.home, '.agenthub', 'local', name);
    for (const name of [one, two]) {
      mkdirSync(path.join(place(name), 'kept'), { recursive: true });
      writeFileSync(path.join(place(name), 'kept', 'x.txt'), 'x');
    }
    const leftover = (name: string, seen?: string) => w.kernel.api<any>('DELETE /api/local-projects/leftovers/{name}', { params: { name }, query: seen === undefined ? undefined : { seen } });
    const told = await leftover(one);
    assert.deepEqual([told.status, told.body.code], [409, 'LOCAL_PROJECT_UNMERGED'], JSON.stringify(told.body));
    const other = await leftover(two, told.body.check.digest);
    assert.deepEqual([other.status, other.body.code, existsSync(path.join(place(two), 'kept', 'x.txt'))], [409, 'LOCAL_PROJECT_UNMERGED', true], JSON.stringify(other.body));
    assert.equal((await leftover(one, told.body.check.digest)).status, 200);
    assert.deepEqual([existsSync(place(one)), existsSync(place(two))], [false, true]);
    assert.equal((await w.kernel.api('POST /api/local-projects/{id}/cancel', id({ id: one }))).status, 404);
  });

  // What still points at a project that is gone must not take the user's own folder for a project to work in.
  it('a plan that waited and a scheduled task do nothing in the folder once the project was removed', { timeout: 300_000, skip: kernelFeatures().includes('world') ? false : 'AO_KERNEL_FEATURES does not list world' }, async t => {
    const kernel = await startFlowKernel(t, { script: { plan: { tasks: [task('one', 'src/one.ts')] }, workers: [{ write: { 'src/one.ts': 'export {};\n' } }] } });
    const folder = path.join(kernel.root, 'docs');
    mkdirSync(folder);
    writeFileSync(path.join(folder, 'a.txt'), 'a');
    const w: World = { kernel, events: await kernel.ws<any>(), folder };
    const project = await importFolder(w);
    const before = snapshot(folder);
    const sessionId = await openSession(kernel, folder);
    const card = await requestPlan(kernel, w.events as any, sessionId);
    const { planId } = card.message.planPayload as any;
    const told = await remove(w, project);
    assert.equal(told.body.code, 'LOCAL_PROJECT_UNMERGED', JSON.stringify(told.body));
    assert.equal((await remove(w, project, { seen: told.body.check.digest })).status, 200);
    const approved = await approveAsShown(kernel, sessionId, { planId, messageId: card.message.id });
    // There is no project and no repository to work in any more: nothing starts, and the card says so and stays.
    assert.equal(approved.status, 404, JSON.stringify(approved.body));
    assert.match(approved.body.error, /没有开始.*没有动你的文件夹.*方案还在/);
    // A schedule waits for as long as the card does.
    const cancelled = await kernel.api<any>('POST /api/sessions/{id}/plan/cancel', { params: { id: sessionId }, body: { planId, messageId: card.message.id } });
    assert.equal(cancelled.status, 200, JSON.stringify(cancelled.body));
    assert.deepEqual([workers(kernel), snapshot(folder)], [0, before]);
    await begin(kernel, sessionId);
    const next = await planOf(kernel, sessionId, [planId]);
    assert.equal(next.planPayload.status, 'PENDING');
    assert.deepEqual([workers(kernel), snapshot(folder), existsSync(copyOf(w, project))], [0, before, false]);
  });

  // B3
  it('is refused while the supervisor plans in the copy, and nothing of it goes', { timeout: 300_000 }, async t => {
    const kernel = await startFlowKernel(t, { script: { plan: { hang: true } } });
    const folder = path.join(kernel.root, 'docs');
    mkdirSync(folder);
    for (let n = 0; n < 30; n++) writeFileSync(path.join(folder, `f${n}.txt`), 'x' + n);
    const w: World = { kernel, events: await kernel.ws<any>(), folder };
    const project = await importFolder(w);
    const session = await kernel.api<any>('POST /api/sessions', { body: { title: 'p', workspacePath: folder } });
    assert.equal((await kernel.api<any>('POST /api/sessions/{id}/messages', { params: { id: session.body.session.session.id }, body: { content: GOAL } })).status, 201);
    const call = await until(async () => kernel.calls().find(c => c.role === 'supervisor' && c.event === 'plan'), 'the supervisor to start');
    const mirror = path.join(copyOf(w, project), 'mirror');
    assert.equal(realpathSync.native(String(call.cwd)), realpathSync.native(mirror));
    for (const query of [undefined, { discardUnmerged: 'true' }, { seen: 'x' }] as (Record<string, string> | undefined)[]) {
      const refused = await remove(w, project, query);
      assert.deepEqual([refused.status, refused.body.code], [409, 'LOCAL_PROJECT_IN_USE'], JSON.stringify(refused.body));
      assert.deepEqual([readFileSync(path.join(mirror, 'f0.txt'), 'utf8'), readFileSync(path.join(mirror, 'f29.txt'), 'utf8')], ['x0', 'x29']);
    }
    assert.equal((await kernel.api('POST /api/sessions/{id}/stop-all', { params: { id: session.body.session.session.id } })).status, 200);
    const told = await until(async () => {
      const answer = await remove(w, project);
      return answer.body.code === 'LOCAL_PROJECT_IN_USE' ? undefined : answer;
    }, 'the planning to end');
    assert.deepEqual([told.status, told.body.code], [409, 'LOCAL_PROJECT_UNMERGED']);
    assert.equal((await remove(w, project, { seen: told.body.check.digest })).status, 200);
  });

  // D3: a yes is for the kernel that asked. One that was killed after it had begun with the copy takes it along.
  it('a yes from before a restart deletes nothing, however far the deletion had come', { timeout: 300_000 }, async t => {
    const w = await open(t, { 'a.txt': 'a' });
    const second: World = { ...w, folder: path.join(w.kernel.root, '另一个') };
    mkdirSync(second.folder);
    writeFileSync(path.join(second.folder, 'b.txt'), 'b');
    const projects = [(await importFolder(w)).id, (await importFolder(second)).id] as string[];
    const place = (name: string) => path.join(w.kernel.home, '.agenthub', 'local', name);
    const copies = ['aaaaaaaaaaaa', 'bbbbbbbbbbbb'];
    for (const name of copies) {
      mkdirSync(path.join(place(name), 'kept'), { recursive: true });
      writeFileSync(path.join(place(name), 'kept', 'x.txt'), 'x');
    }
    const ask = (kernel: World['kernel'], name: string, seen?: string) => {
      const query = seen === undefined ? undefined : { seen };
      return projects.includes(name)
        ? kernel.api<any>('DELETE /api/local-projects/{id}', { params: { id: name }, query })
        : kernel.api<any>('DELETE /api/local-projects/leftovers/{name}', { params: { name }, query });
    };
    const all = [...projects, ...copies];
    const yes = new Map<string, string>();
    for (const name of all) {
      const told = await ask(w.kernel, name);
      assert.equal(told.body.code, 'LOCAL_PROJECT_UNMERGED', JSON.stringify(told.body));
      yes.set(name, told.body.check.digest);
    }
    process.kill(w.kernel.pid, 'SIGKILL');
    await w.kernel.exited;
    // As it leaves them: all are noted, and the second of each kind has its other name already.
    mark(place('leftovers.json'), all);
    for (const name of [projects[1], copies[1]]) renameSync(place(name), place(name + '.deleting'));
    const next = await startKernel(t, { reuse: { root: w.kernel.root, home: w.kernel.home, workspace: w.kernel.workspace } });
    for (const name of all) {
      const renamed = name === copies[1];
      const now = renamed ? name + '.deleting' : name;
      const again = await ask(next, now, yes.get(name));
      assert.deepEqual([again.status, again.body.code, again.body.check?.changed], [409, 'LOCAL_PROJECT_UNMERGED', true], name + JSON.stringify(again.body));
      const file = projects.includes(name) ? path.join('mirror', name === projects[0] ? 'a.txt' : 'b.txt') : path.join('kept', 'x.txt');
      assert.ok(existsSync(path.join(again.body.check.path, file)), again.body.check.path);
      assert.equal((await ask(next, now, again.body.check.digest)).status, 200, name);
      assert.ok(!existsSync(place(name)) && !existsSync(place(name + '.deleting')), name);
    }
  });

  // N2: the way back to a run that was cut off leads through the copy as well.
  it('a run that is taken up again says that the removal stopped, and goes on once the copy has its name back', { timeout: 600_000 }, async t => {
    const p = await openForWork(t, { '说明.txt': '第一版\n' });
    const project = path.basename(path.dirname(p.mirror));
    const match = '任务标题: 写入 one.txt';
    // The member has ended before the kernel is killed: one that may still be at work is not taken up again.
    p.kernel.setScript({ plan: { tasks: [task('one', 'one.txt')] }, review: { verdict: 'PASS' }, workers: [{ match, exit: 17, lines: ['没做完'] }] });
    const run = await approveNextPlan(p.kernel, p.events, p.sessionId);
    await until(async () => {
      const list = await p.kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: p.sessionId } });
      return (list.body as any[]).some(one => one.runId === run && one.actions.includes('resume')) || undefined;
    }, 'the run to stop', 150_000);
    process.kill(p.kernel.pid, 'SIGKILL');
    await p.kernel.exited;
    const copy = path.dirname(p.mirror);
    const going = copy + '.deleting';
    mark(path.join(path.dirname(copy), 'leftovers.json'), [project]);
    renameSync(copy, going);
    const kernel = await startFlowKernel(t, { reuse: { root: p.kernel.root, home: p.kernel.home, workspace: p.kernel.workspace } });
    const now: Work = { ...p, kernel, events: await kernel.ws<any>() };
    kernel.setScript({ review: { verdict: 'PASS' }, workers: [{ match, write: { 'one.txt': '一\n' }, lines: ['已写入'] }] });
    const before = snapshot(going);
    const resume = (seen: any, key: string) => kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: p.sessionId, runId: run },
      body: { action: 'resume', revision: seen.revision, expectedSha: seen.expectedSha, idempotencyKey: key, ...(seen.shown ? { shown: seen.shown } : {}) } });
    const offered = await recoveryOf(now, run);
    for (const said of [offered.reason, (await resume(offered, 'k1')).body.error]) {
      for (const word of ['上次移除这个项目', project + '.deleting', '查看导入情况', '重新读取文件夹']) assert.ok(String(said).includes(word), word + ': ' + said);
    }
    assert.ok(!offered.actions.includes('resume'), JSON.stringify(offered.actions));
    assert.deepEqual([snapshot(going), existsSync(copy)], [before, false]);

    // The button it names. A run still waits for the user, so nothing is read, but the copy has its name again.
    const refresh = await kernel.api<any>('POST /api/local-projects/{id}/refresh', { params: { id: project } });
    assert.equal(refresh.status, 409, JSON.stringify(refresh.body));
    assert.deepEqual([existsSync(copy), existsSync(going)], [true, false]);
    const again = await recoveryOf(now, run);
    assert.ok(again.actions.includes('resume'), JSON.stringify(again));
    const resumed = await resume(again, 'k2');
    assert.equal(resumed.status, 200, JSON.stringify(resumed.body));
    await until(async () => (await recoveryOf(now, run)).actions.includes('publish') || undefined, 'the run to be ready', 180_000);
  });
});
