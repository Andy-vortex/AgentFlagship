import assert from 'node:assert/strict';
import test from 'node:test';
import { gitPathKey, isRegisteredWorktree, sameGitPath } from '../src/pty/git-paths.js';

// Git for Windows prints C:/x/y; Node's realpath gives C:\x\y. Both name the same directory.
test('Windows path spellings from Git and Node compare equal', () => {
  assert.ok(sameGitPath('C:/Users/runneradmin/AppData/Local/Temp/run/checkout',
    'C:\\Users\\runneradmin\\AppData\\Local\\Temp\\run\\checkout', 'win32'));
  assert.ok(sameGitPath('c:/Work/Repo', 'C:\\work\\repo', 'win32'));
  assert.ok(sameGitPath('D:/a/repo/', 'D:\\a\\repo', 'win32'));
  assert.ok(sameGitPath('//server/share/repo', '\\\\server\\share\\repo', 'win32'));
  assert.equal(gitPathKey('C:/', 'win32'), 'c:\\');
});

test('different Windows directories stay different', () => {
  assert.ok(!sameGitPath('C:/work/repo', 'C:\\work\\repo2', 'win32'));
  assert.ok(!sameGitPath('C:/work/repo', 'D:\\work\\repo', 'win32'));
  assert.ok(!sameGitPath('C:/work/repo/sub', 'C:\\work\\repo', 'win32'));
  // An 8.3 short name is a different spelling only the file system can resolve; no guessing here.
  assert.ok(!sameGitPath('C:/Users/RUNNER~1/repo', 'C:\\Users\\runneradmin\\repo', 'win32'));
});

test('paths elsewhere compare exactly, case and separators included', () => {
  assert.ok(sameGitPath('/tmp/repo', '/tmp/repo', 'linux'));
  assert.ok(!sameGitPath('/tmp/Repo', '/tmp/repo', 'linux'));
  assert.ok(!sameGitPath('/tmp/repo', '\\tmp\\repo', 'darwin'));
});

test('a worktree counts as registered only with its own entry and every attribute', () => {
  const sha = 'a'.repeat(40);
  const listing = [
    'worktree C:/work/repo', `HEAD ${sha}`, 'branch refs/heads/main', '',
    'worktree C:/Users/runneradmin/.agenthub/worktrees/s/t', `HEAD ${sha}`, 'branch refs/heads/agentoffice/t', '',
    'worktree C:/elsewhere', `HEAD ${sha}`, 'detached', '', '',
  ].join('\0');
  assert.ok(isRegisteredWorktree(listing, 'C:\\work\\repo', ['branch refs/heads/main', `HEAD ${sha}`], 'win32'));
  assert.ok(isRegisteredWorktree(listing, 'C:\\Users\\runneradmin\\.agenthub\\worktrees\\s\\t', ['branch refs/heads/agentoffice/t'], 'win32'));
  // The branch belongs to another entry.
  assert.ok(!isRegisteredWorktree(listing, 'C:\\work\\repo', ['branch refs/heads/agentoffice/t'], 'win32'));
  assert.ok(!isRegisteredWorktree(listing, 'C:\\work\\repo', [`HEAD ${'b'.repeat(40)}`], 'win32'));
  assert.ok(!isRegisteredWorktree(listing, 'C:\\elsewhere', ['branch refs/heads/main'], 'win32'));
  assert.ok(!isRegisteredWorktree(listing, 'C:\\work', [], 'win32'));
  // Without the Windows rules the backslash spelling is another path.
  assert.ok(!isRegisteredWorktree(listing, 'C:\\work\\repo', ['branch refs/heads/main'], 'linux'));
  assert.ok(isRegisteredWorktree('worktree /srv/repo\0branch refs/heads/main\0\0', '/srv/repo', ['branch refs/heads/main'], 'linux'));
});
