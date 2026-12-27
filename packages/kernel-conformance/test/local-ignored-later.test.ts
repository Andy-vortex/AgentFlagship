import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, renameSync, rmSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { waitForDelivery } from '../src/flow.js';
import { traced } from '../src/steps.js';
import { copyOf, deliver, id, importFolder, openForWork, settled } from './local.js';

const DIARY = '私人/日记.txt';
const git = (cwd: string, ...args: string[]) => execFileSync('git', ['-c', 'core.quotepath=false', '-C', cwd, ...args], { encoding: 'utf8', windowsHide: true, timeout: 30_000 });

// OLD_CONTENT_LINES in packages/ui/src/localFolder/model.ts tells the user exactly this. A change here changes what the panel must say.
describe('local folder projects: a folder ignored after it was imported', () => {
  it('is no longer given to members but stays in the history they can read; the folder under a new name starts without it', { timeout: 170_000 }, traced(async t => {
    const p = await openForWork(t, { [DIARY]: '以前的日记\n' });
    const project = (await p.kernel.api<any>('GET /api/local-projects')).body.projects[0];
    p.events.clear();
    assert.equal((await p.kernel.api('PATCH /api/local-projects/{id}', { ...id(project), body: { ignore: ['/私人/'] } })).status, 200);
    // The change is announced as well; only what comes after it tells of the refresh.
    await settled(p, project.id);
    p.events.clear();
    assert.equal((await p.kernel.api('POST /api/local-projects/{id}/refresh', id(project))).status, 202);
    assert.equal((await settled(p, project.id)).problem, null);
    const { report } = (await p.kernel.api<any>('GET /api/local-projects/{id}', id(project))).body;
    assert.deepEqual(report.ignoredFolders.items, [{ path: '私人/' }]);

    let seen: unknown;
    const run = await deliver(p, { 'a.txt': '成员写的\n' }, async () => {
      const cwd = String(p.kernel.calls().filter(c => c.event === 'worker').at(-1)!.cwd);
      const added = git(cwd, 'log', '--format=%H', '--diff-filter=A', '--', DIARY).trim();
      seen = { inFolder: existsSync(path.join(cwd, DIARY)), inHistory: added && git(cwd, 'show', `${added}:${DIARY}`) };
    });
    assert.deepEqual(seen, { inFolder: false, inHistory: '以前的日记\n' });
    await waitForDelivery(p.kernel, p.sessionId, run, ['MERGED']);

    // The way out the panel gives: written back, the content moved out, the folder renamed and opened again.
    rmSync(path.join(p.folder, '私人'), { recursive: true });
    const renamed = p.folder + ' 新';
    renameSync(p.folder, renamed);
    const again = await importFolder({ ...p, folder: renamed });
    assert.deepEqual([again.problem, again.hasCopy, again.id === project.id], [null, true, false]);
    const history = (of: { id: string }) => git(path.join(copyOf(p, of), 'mirror'), 'log', '--all', '--format=', '--name-only');
    assert.ok(history(project).includes(DIARY), 'the old project keeps it');
    assert.ok(history(again).includes('a.txt') && !history(again).includes(DIARY), history(again));
  }));
});
