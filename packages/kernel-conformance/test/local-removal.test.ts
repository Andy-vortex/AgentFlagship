import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { GOAL, startFlowKernel, until } from '../src/flow.js';
import { type World, copyOf, id, importFolder, open, snapshot } from './local.js';

// Nothing of a copy is deleted before the user was told what is in it, and only what they were told of.
const git = (dir: string, ...args: string[]) =>
  execFileSync('git', ['-c', 'user.name=x', '-c', 'user.email=x@localhost.invalid', ...args], { cwd: dir, encoding: 'utf8' }).trim();
const remove = (w: World, project: { id: string }, query?: Record<string, string>) => w.kernel.api<any>('DELETE /api/local-projects/{id}', { ...id(project), query });
const kinds = (answer: { body: any }): string[] => (answer.body.check?.found ?? []).map((one: any) => one.kind);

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
    assert.equal((await remove(w, project, { seen: last.body.check.digest })).status, 200);
    assert.ok(!existsSync(copy));
    assert.equal((await remove(w, project)).status, 404);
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
});
