import assert from 'node:assert/strict';
import test from 'node:test';
import { npmShimScript, parsePathext, resolveCliLaunch, type LaunchFiles } from '../src/pty/cli-launch.js';

// The cmd-shim forms npm writes (same fixtures as the Rust kernel's process/resolve.rs).
const NPM_SHIM = '@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\r\n' +
  'IF EXIST "%dp0%\\node.exe" (\r\n  SET "_prog=%dp0%\\node.exe"\r\n) ELSE (\r\n  SET "_prog=node"\r\n  SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\r\n' +
  'endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%"  "%dp0%\\node_modules\\@anthropic-ai\\claude-code\\cli.js" %*\r\n';
const OLD_SHIM = '@IF EXIST "%~dp0\\node.exe" (\r\n  "%~dp0\\node.exe"  "%~dp0\\..\\pkg\\cli.js" %*\r\n) ELSE (\r\n  @SETLOCAL\r\n' +
  '  @SET PATHEXT=%PATHEXT:;.JS;=;%\r\n  node  "%~dp0\\..\\pkg\\cli.js" %*\r\n)';

function files(entries: Record<string, string>): LaunchFiles {
  const key = (file: string) => file.toLowerCase();
  const map = new Map(Object.entries(entries).map(([file, text]) => [key(file), text]));
  return { isFile: (file) => map.has(key(file)), readText: (file) => map.get(key(file)) };
}

test('PATHEXT defaults, order and junk', () => {
  assert.deepEqual(parsePathext(undefined), ['.com', '.exe', '.bat', '.cmd']);
  assert.deepEqual(parsePathext('.EXE;.CMD;;.exe;bad'), ['.exe', '.cmd']);
});

test('only the standard npm shim forms are read as node plus a script', () => {
  assert.equal(npmShimScript(NPM_SHIM), 'node_modules\\@anthropic-ai\\claude-code\\cli.js');
  assert.equal(npmShimScript(OLD_SHIM), undefined, 'the old form ends in a parenthesis line');
  assert.equal(npmShimScript('"%~dp0\\node.exe"  "%~dp0\\..\\pkg\\cli.js" %*'), '..\\pkg\\cli.js');
  for (const notAShim of [
    '@echo off\r\necho hi %*',
    '"%~dp0\\python.exe" "%~dp0\\x.py" %*',
    '"%~dp0\\node.exe" --inspect "%~dp0\\x.js" %*',
    '"%~dp0\\node.exe" "%~dp0\\%EVIL%.js" %*',
    '"%~dp0\\node.exe" "%~dp0\\x.js"',
    NPM_SHIM.replace('SET "_prog=node"', 'SET "_prog=python"'),
  ]) assert.equal(npmShimScript(notAShim), undefined, notAShim);
});

test('POSIX starts the file itself', () => {
  assert.deepEqual(resolveCliLaunch('/usr/local/bin/claude', 'linux', {}, files({})), { file: '/usr/local/bin/claude', prefix: [] });
});

test('Windows starts an npm shim as node with its script, never through cmd.exe', () => {
  const env = { PATH: 'C:\\Tools;C:\\Program Files\\nodejs', PATHEXT: '.COM;.EXE;.BAT;.CMD' };
  const fs = files({
    'C:\\npm\\claude.cmd': NPM_SHIM,
    'C:\\npm\\node_modules\\@anthropic-ai\\claude-code\\cli.js': '// js',
    'C:\\Program Files\\nodejs\\node.exe': '',
    'C:\\npm\\broken.cmd': NPM_SHIM.replace('cli.js', 'gone.js'),
    'C:\\npm\\tool.cmd': '@echo off\r\necho hi %*',
    'C:\\npm\\run.ps1': '',
    'C:\\bin\\codex.exe': '',
  });
  const shim = { file: 'C:\\Program Files\\nodejs\\node.exe', prefix: ['C:\\npm\\node_modules\\@anthropic-ai\\claude-code\\cli.js'] };
  assert.deepEqual(resolveCliLaunch('C:\\npm\\claude.cmd', 'win32', env, fs), shim);
  // A path without its extension is tried with each PATHEXT entry.
  assert.deepEqual(resolveCliLaunch('C:\\npm\\claude', 'win32', env, fs), shim);
  assert.deepEqual(resolveCliLaunch('C:\\bin\\codex.exe', 'win32', env, fs), { file: 'C:\\bin\\codex.exe', prefix: [] });
  assert.deepEqual(resolveCliLaunch('C:\\bin\\codex', 'win32', env, fs), { file: 'C:\\bin\\codex.exe', prefix: [] });
  // The shim folder's own node.exe wins over PATH.
  const own = files({ 'C:\\npm\\claude.cmd': NPM_SHIM, 'C:\\npm\\node.exe': '',
    'C:\\npm\\node_modules\\@anthropic-ai\\claude-code\\cli.js': '' });
  assert.equal(resolveCliLaunch('C:\\npm\\claude.cmd', 'win32', env, own).file, 'C:\\npm\\node.exe');
  // No node, a missing script, another batch file, PowerShell or a missing file: refused.
  assert.throws(() => resolveCliLaunch('C:\\npm\\claude.cmd', 'win32', { PATH: 'C:\\Tools' }, fs), /cmd\.exe/);
  for (const refused of ['C:\\npm\\broken.cmd', 'C:\\npm\\tool.cmd'])
    assert.throws(() => resolveCliLaunch(refused, 'win32', env, fs), /cmd\.exe/, refused);
  // .ps1 is not in PATHEXT, so it is never found.
  for (const missing of ['C:\\npm\\run.ps1', 'C:\\npm\\missing'])
    assert.throws(() => resolveCliLaunch(missing, 'win32', env, fs), /找不到/, missing);
});
