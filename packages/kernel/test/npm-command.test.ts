import assert from 'node:assert/strict';
import test from 'node:test';
import { defaultNpmCache } from '../src/supervisor/preflight.js';
import { npmCommand } from '../src/supervisor/run-review.js';

test('npm starts through cmd.exe on Windows with plain arguments only', () => {
  assert.deepEqual(npmCommand(['run', 'test'], 'linux'), { file: 'npm', args: ['run', 'test'] });
  assert.deepEqual(npmCommand(['--offline', 'run', 'test'], 'win32', 'C:\\Windows\\system32\\cmd.exe'), {
    file: 'C:\\Windows\\system32\\cmd.exe', args: ['/d', '/s', '/c', '"npm.cmd --offline run test"'], windowsVerbatimArguments: true,
  });
  assert.equal(npmCommand(['cache', 'add', './pkg-1.0.0.tgz'], 'win32', '').file, 'cmd.exe');
  for (const arg of ['a b', 'x&calc', '%PATH%', 'a|b', '"q"', 'a^b', '>out', ''])
    assert.throws(() => npmCommand(['run', arg], 'win32'), /cmd\.exe/);
});

test('the default npm cache follows npm on each platform', () => {
  assert.equal(defaultNpmCache('linux', {}, '/home/u'), '/home/u/.npm');
  assert.equal(defaultNpmCache('win32', { LOCALAPPDATA: 'C:\\Users\\u\\AppData\\Local' }, 'C:\\Users\\u'),
    'C:\\Users\\u\\AppData\\Local\\npm-cache');
  assert.equal(defaultNpmCache('win32', {}, 'C:\\Users\\u'), 'C:\\Users\\u\\npm-cache');
});
