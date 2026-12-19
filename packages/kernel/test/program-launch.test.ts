import assert from 'node:assert/strict';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import {
  cmdBatchCommandLine, findWindowsProgram, quoteForCmd, quoteWindowsArg, resolveProgramLaunch, windowsCommandLine,
  type LaunchFiles,
} from '../src/pty/cli-launch.js';
import { PtyManager } from '../src/pty/pty-manager.js';

const windows = process.platform === 'win32';

// The cmd-shim form npm writes (the same as cli-launch.test.ts and the conformance stubs).
const npmShim = (script: string) => ['@ECHO off', 'GOTO start', ':find_dp0', 'SET dp0=%~dp0', 'EXIT /b', ':start', 'SETLOCAL',
  'CALL :find_dp0', '', 'IF EXIST "%dp0%\\node.exe" (', '  SET "_prog=%dp0%\\node.exe"', ') ELSE (', '  SET "_prog=node"',
  '  SET PATHEXT=%PATHEXT:;.JS;=;%', ')', '',
  `endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%"  "%dp0%\\${script}" %*`, ''].join('\r\n');

function files(entries: Record<string, string>): LaunchFiles {
  const key = (file: string) => file.toLowerCase();
  const map = new Map(Object.entries(entries).map(([file, text]) => [key(file), text]));
  return { isFile: (file) => map.has(key(file)), readText: (file) => map.get(key(file)) };
}

/** The C runtime's split of a command line (the rules node.exe and the CLIs built on it use). */
function splitWindowsCommandLine(line: string): string[] {
  const out: string[] = [];
  let i = 0;
  while (i < line.length) {
    while (line[i] === ' ' || line[i] === '\t') i++;
    if (i >= line.length) break;
    let arg = '';
    let quoted = false;
    for (; i < line.length; i++) {
      const ch = line[i];
      if (!quoted && (ch === ' ' || ch === '\t')) break;
      if (ch === '\\') {
        let n = 0;
        while (line[i] === '\\') { n++; i++; }
        if (line[i] === '"') {
          // 2n backslashes and a quote: n backslashes, and the quote opens or closes; 2n+1: a literal quote.
          arg += '\\'.repeat(Math.floor(n / 2));
          if (n % 2) arg += '"'; else quoted = !quoted;
          continue;
        }
        arg += '\\'.repeat(n);
        i--;
        continue;
      }
      if (ch === '"') { quoted = !quoted; continue; }
      arg += ch;
    }
    out.push(arg);
  }
  return out;
}

// What a prompt can hold. Every character here must reach the worker as sent.
const PROMPT = '写入 src/core.ts\n第二行: "quoted" & | < > ^ % ! (x) 100% !VAR! %PATH%\r\nemoji 👨\u200d💻 tab\there \\"\\ trailing\\';
const ARGS = ['-p', PROMPT, '"starts and ends with quotes"', '', 'C:\\dir\\', 'plain'];

test('Windows arguments: the C runtime gets back exactly what was quoted', () => {
  for (const arg of ARGS) assert.deepEqual(splitWindowsCommandLine(quoteWindowsArg(arg)), [arg], JSON.stringify(arg));
  assert.deepEqual(splitWindowsCommandLine(windowsCommandLine(ARGS)), ARGS);
  assert.equal(quoteWindowsArg('plain'), 'plain');
  assert.equal(quoteWindowsArg(''), '""');
  assert.equal(quoteWindowsArg('a\\b c\\'), '"a\\b c\\\\"');
  assert.throws(() => quoteWindowsArg('nul\0'), /NUL/);
});

test('cmd.exe arguments: quoted, or refused when cmd.exe could change them', () => {
  assert.equal(quoteForCmd('a&b|c<d>e^f(g) h'), '"a&b|c<d>e^f(g) h"');
  assert.equal(quoteForCmd('C:\\dir\\'), '"C:\\dir\\\\"');
  assert.equal(quoteForCmd('中文 参数'), '"中文 参数"');
  for (const bad of ['say "hi"', '%PATH%', '50%', 'wow!', 'line\nbreak', 'cr\rx', 'nul\0', 'bell\u0007']) {
    assert.throws(() => quoteForCmd(bad), /cmd\.exe/, JSON.stringify(bad));
  }
  assert.equal(cmdBatchCommandLine('C:\\Program Files\\x\\run.bat', ['install', '-g', '@scope/pkg']),
    '/d /v:off /s /c ""C:\\Program Files\\x\\run.bat" "install" "-g" "@scope/pkg""');
});

test('Windows programs: a bare name is looked up on PATH only, never in the current folder', () => {
  const env = { PATH: 'C:\\tools;C:\\node', PATHEXT: '.COM;.EXE;.BAT;.CMD' };
  const fs = files({ 'C:\\node\\claude.cmd': npmShim('node_modules\\x\\cli.js'), 'C:\\node\\node_modules\\x\\cli.js': '',
    'C:\\node\\node.exe': '', 'C:\\tools\\git.exe': '', 'claude.cmd': '' });
  assert.equal(findWindowsProgram('git', env, fs), 'C:\\tools\\git.exe');
  assert.equal(findWindowsProgram('claude', env, fs), 'C:\\node\\claude.cmd');
  assert.throws(() => findWindowsProgram('missing', env, fs), /找不到程序/);
});

test('Windows launches: npm shim as node, other batch files only through the narrow cmd.exe path, the rest refused', () => {
  const env = { PATH: 'C:\\node', PATHEXT: '.COM;.EXE;.BAT;.CMD', SystemRoot: 'C:\\Windows' };
  const fs = files({ 'C:\\node\\claude.cmd': npmShim('node_modules\\x\\cli.js'), 'C:\\node\\node_modules\\x\\cli.js': '',
    'C:\\node\\node.exe': '', 'C:\\node\\tool.bat': '@echo off\r\necho %*\r\n', 'C:\\node\\script.ps1': '' });
  const shim = resolveProgramLaunch('claude', ARGS, 'win32', env, fs);
  assert.equal(shim.file, 'C:\\node\\node.exe');
  assert.deepEqual(shim.args, ['C:\\node\\node_modules\\x\\cli.js', ...ARGS]);
  assert.deepEqual(splitWindowsCommandLine(shim.commandLine!), shim.args);
  assert.equal(shim.viaCmd, undefined);

  const batch = resolveProgramLaunch('tool', ['a b', 'c&d'], 'win32', env, fs);
  assert.equal(batch.file, 'C:\\Windows\\System32\\cmd.exe');
  assert.equal(batch.viaCmd, true);
  assert.deepEqual(batch.args, ['/d /v:off /s /c ""C:\\node\\tool.bat" "a b" "c&d""']);
  // A prompt cmd.exe would change is refused, not handed over.
  assert.throws(() => resolveProgramLaunch('tool', ['-p', PROMPT], 'win32', env, fs), /cmd\.exe/);
  assert.throws(() => resolveProgramLaunch('script.ps1', [], 'win32', { ...env, PATHEXT: '.COM;.EXE;.BAT;.CMD;.PS1' }, fs), /无法直接启动/);

  assert.deepEqual(resolveProgramLaunch('/usr/bin/claude', ARGS, 'linux', {}, files({})), { file: '/usr/bin/claude', args: ARGS });
});

function tempDir(t: TestContext, prefix: string): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), prefix));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

/**
 * An installed CLI that records its arguments: on Windows an npm `.cmd` shim of the standard form,
 * elsewhere an executable script, so each platform starts it the way it starts a real CLI.
 */
function recordingCli(dir: string): { command: string; out: string } {
  const out = path.join(dir, 'argv.json');
  const script = `require('node:fs').writeFileSync(${JSON.stringify(out)}, JSON.stringify(process.argv.slice(2)));\n`;
  if (windows) {
    mkdirSync(path.join(dir, 'node_modules', 'rec'), { recursive: true });
    writeFileSync(path.join(dir, 'node_modules', 'rec', 'cli.cjs'), script);
    writeFileSync(path.join(dir, 'rec.cmd'), npmShim('node_modules\\rec\\cli.cjs'));
    return { command: path.join(dir, 'rec.cmd'), out };
  }
  const file = path.join(dir, 'rec');
  writeFileSync(file, `#!${process.execPath}\n${script}`);
  chmodSync(file, 0o755);
  return { command: file, out };
}

async function run(pool: PtyManager, command: string, args: string[], cwd: string): Promise<number> {
  return new Promise<number>((resolve, reject) => {
    pool.spawnProcess({ command, args, cwd, closeStdin: true, onData() {}, onExit() {}, onClosed: resolve }).catch(reject);
  });
}

for (const usePty of [true, false]) {
  const mode = usePty ? 'node-pty' : 'child_process';
  test(`${mode}: a prompt with line breaks, quotes and cmd.exe characters reaches an installed CLI byte for byte`, { timeout: 30_000 }, async (t) => {
    const dir = tempDir(t, 'af-launch-');
    const cli = recordingCli(dir);
    const pool = new PtyManager({ usePty });
    assert.equal(await run(pool, cli.command, ARGS, dir), 0);
    assert.deepEqual(JSON.parse(readFileSync(cli.out, 'utf8')), ARGS);
  });
}

test('child_process: redirection and command separators in arguments stay arguments', { timeout: 30_000 }, async (t) => {
  const dir = tempDir(t, 'af-launch-redirect-');
  const out = path.join(dir, 'argv.json');
  const script = path.join(dir, 'rec.cjs');
  writeFileSync(script, `require('node:fs').writeFileSync(${JSON.stringify(out)}, JSON.stringify(process.argv.slice(2)));\n`);
  const args = ['a > made.txt', '&', 'echo', 'x', '>', 'made2.txt', 'say "hi"', 'two words', '|', 'more'];
  const pool = new PtyManager({ usePty: false });
  assert.equal(await run(pool, process.execPath, [script, ...args], dir), 0);
  assert.deepEqual(JSON.parse(readFileSync(out, 'utf8')), args);
  assert.deepEqual(readdirSync(dir).sort(), ['argv.json', 'rec.cjs'], 'no file made by a redirection');
});

test('Windows: a batch file that is not an npm shim refuses arguments cmd.exe would change, and runs nothing', { skip: !windows, timeout: 30_000 }, async (t) => {
  const dir = tempDir(t, 'af-launch-batch-');
  const marker = path.join(dir, 'ran.txt');
  writeFileSync(path.join(dir, 'tool.bat'), `@echo off\r\necho %* > "${marker}"\r\n`);
  for (const usePty of [true, false]) {
    const pool = new PtyManager({ usePty });
    await assert.rejects(run(pool, path.join(dir, 'tool.bat'), ['-p', 'line one\nline two'], dir), /cmd\.exe/);
    assert.equal(existsSync(marker), false);
  }
  // Plain arguments still go through, quoted.
  const pool = new PtyManager({ usePty: false });
  assert.equal(await run(pool, path.join(dir, 'tool.bat'), ['install', 'a&b'], dir), 0);
  assert.equal(readFileSync(marker, 'utf8').trim(), '"install" "a&b"');
});

test('terminal input: on Windows each line break is sent as Enter (\\r), elsewhere as typed', async () => {
  const { enterKeys } = await import('../src/pty/pty-manager.js');
  assert.equal(enterKeys('继续写\n', 'win32'), '继续写\r');
  assert.equal(enterKeys('a\r\nb\nc\r', 'win32'), 'a\rb\rc\r');
  assert.equal(enterKeys('no break', 'win32'), 'no break');
  assert.equal(enterKeys('继续写\n', 'linux'), '继续写\n');
});

test('node-pty: a line written with \\n reaches a program that reads whole lines', { timeout: 30_000 }, async (t) => {
  const dir = tempDir(t, 'af-launch-input-');
  const script = path.join(dir, 'read-line.cjs');
  writeFileSync(script, "process.stdout.write('ready\\n');\n" +
    "require('node:readline').createInterface({ input: process.stdin }).on('line', (line) => { process.stdout.write('got:' + line + '\\n'); process.exit(0); });\n");
  const pool = new PtyManager();
  let output = '';
  let handle = '';
  let sent = false;
  // Writes once the program is ready and its handle is known, whichever comes last.
  const send = () => { if (!sent && handle && output.includes('ready')) { sent = true; pool.write(handle, '继续写\n'); } };
  const closed = new Promise<number>((resolve, reject) => {
    pool.spawnProcess({ command: process.execPath, args: [script], cwd: dir, onExit() {}, onClosed: resolve,
      onData: (data) => { output += data; send(); } }).then((h) => { handle = h.id; send(); }, reject);
  });
  assert.equal(await closed, 0, output);
  assert.match(output, /got:继续写/);
});
