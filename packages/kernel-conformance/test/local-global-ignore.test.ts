import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { waitForDelivery } from '../src/flow.js';
import { traced } from '../src/steps.js';
import { contents, deliver, openForWork } from './local.js';

// The user keeps an ignore list for all their repositories at git's default place. It is about those, not about the
// kernel's internal copy: what a member writes reaches the folder, or the user would never hear that it did not.
const cases: { name: string; old: boolean; files: Record<string, string> }[] = [
  // One file the plan names, and one more beside it.
  { name: 'a file beside the one the plan names, in a new copy', old: false, files: { 'src/new.txt': '新\n', 'src/notes.log': '花钱写的\n' } },
  // The file the plan names is itself on the list; the copy has neither the setting nor the file it points at.
  { name: 'the file the plan names, in a copy of an older version', old: true, files: { 'src/named.log': '点名要的\n', 'src/more.log': '另一份\n' } },
];

describe('local folder projects: the global git ignore list of the user', () => {
  for (const { name, old, files } of cases) it('does not hide ' + name, { timeout: 170_000 }, traced(async t => {
    // The list must be the only one: nothing from the machine's own git settings.
    const p = await openForWork(t, {}, { GIT_CONFIG_NOSYSTEM: '1' });
    const lists = path.join(p.kernel.home, '.config', 'git');
    mkdirSync(lists, { recursive: true });
    writeFileSync(path.join(lists, 'ignore'), '*.log\n');
    // Git as the kernel starts it: with the kernel's home, and no setting of this machine.
    const env = { PATH: process.env.PATH, SystemRoot: process.env.SystemRoot, HOME: p.kernel.home, USERPROFILE: p.kernel.home, GIT_CONFIG_NOSYSTEM: '1' };
    const git = (cwd: string, ...args: string[]) => execFileSync('git', ['-C', cwd, ...args], { encoding: 'utf8', windowsHide: true, timeout: 30_000, env });
    const hidden = (cwd: string) => {
      writeFileSync(path.join(cwd, 'x.log'), '');
      const listed = git(cwd, 'ls-files', '--others', '--exclude-standard');
      rmSync(path.join(cwd, 'x.log'));
      return listed === '';
    };
    const plain = path.join(p.kernel.root, 'plain');
    mkdirSync(plain);
    git(plain, 'init', '-q');
    assert.ok(hidden(plain), 'the list is not in force, so this test would show nothing');
    const ownList = path.join(p.mirror, '.git', 'agentoffice-no-ignores');
    if (old) {
      git(p.mirror, 'config', '--local', '--unset', 'core.excludesFile');
      rmSync(ownList);
    }
    assert.equal(hidden(p.mirror), old);

    const workers = () => p.kernel.calls().filter(c => c.event === 'worker').length;
    const [before, calls] = [contents(p.folder), workers()];
    const run = await deliver(p, files);
    const receipt = await waitForDelivery(p.kernel, p.sessionId, run, d => d.reason === 'MERGED' || d.execution === 'incomplete');
    assert.equal(receipt.reason, 'MERGED', JSON.stringify(receipt));
    assert.deepEqual(contents(p.folder), { ...before, ...files });
    assert.equal(workers() - calls, 1, 'the member was asked again');
    assert.ok(existsSync(ownList));
  }));
});
