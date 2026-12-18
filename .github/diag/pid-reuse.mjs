// Diagnostic repro (debug/windows-ci-diag only). Usage: node pid-reuse.mjs <variant> [iterations]
// Starts short node-pty programs that exit on their own while other short processes (git --version)
// start and end all the time, then closes each pseudo console in one of four ways:
//   kill-on-exit  pty.kill() from onExit, as PtyManager does since 9c0e083
//   none          nothing (PtyManager before 9c0e083)
//   close-only    close the pseudo console and node-pty's output thread without the console-list step
//   conpty-dll    spawn with useConptyDll: true and pty.kill() from onExit
// and reports which processes node-pty's process.kill() reached, how many short processes ended
// with a non-zero code, console hosts still running and active handles left in this process.
import { createRequire } from 'node:module';
import * as cp from 'node:child_process';

const require = createRequire(new URL('../../packages/kernel/package.json', import.meta.url));
const childProcess = require('node:child_process');
const pty = require('node-pty');
const variant = process.argv[2] ?? 'kill-on-exit';
const iterations = Number(process.argv[3] ?? 24);
const t0 = Date.now();
const env = { ...process.env }; delete env.NODE_OPTIONS;

// Short processes, four at a time, for the whole run.
const flood = []; let flooding = true;
const floodOne = () => {
  if (!flooding) return;
  const rec = { start: Date.now() };
  const c = cp.execFile('git', ['--version'], { env, windowsHide: true }, () => {});
  rec.pid = c.pid;
  c.on('exit', (code, signal) => { rec.end = Date.now(); rec.code = code; rec.signal = signal; floodOne(); });
  flood.push(rec);
};
for (let i = 0; i < 4; i++) floodOne();

// What node-pty does after a pty.kill(): console-list agents and process.kill().
let agents = 0; const agentExits = {};
const fork = childProcess.fork;
childProcess.fork = function () { agents++; const c = fork.apply(this, arguments); c.on('exit', (code) => { agentExits[code] = (agentExits[code] || 0) + 1; }); return c; };
const kills = [];
const kill = process.kill;
process.kill = function (pid, sig) {
  const at = Date.now();
  const victim = flood.find((f) => f.pid === pid && f.start <= at && (f.end === undefined || f.end >= at - 20));
  const shell = shells.find((s) => s.pid === pid);
  let ok = true;
  try { return kill.apply(this, arguments); } catch (e) { ok = false; throw e; }
  finally { kills.push({ pid, ok, msAfterShellExit: shell?.exit ? at - shell.exit : null, victim: victim ? 'git --version (started ' + (at - victim.start) + ' ms earlier)' : null }); }
};

const shells = [];
const one = () => new Promise((resolve) => {
  const p = pty.spawn(process.execPath, ['-e', 'setTimeout(()=>{},200)'], { cols: 80, rows: 24, cwd: process.cwd(), env, useConptyDll: variant === 'conpty-dll' });
  const s = { pid: p.pid };
  shells.push(s);
  p.onData(() => {});
  p.onExit(() => {
    s.exit = Date.now();
    if (variant === 'kill-on-exit' || variant === 'conpty-dll') p.kill();
    else if (variant === 'close-only') {
      const a = p._agent;
      p._close();
      a._inSocket.readable = false; a._outSocket.readable = false;
      a._ptyNative.kill(a._pty, a._useConptyDll);
      a._conoutSocketWorker.dispose();
    }
    resolve();
  });
});
const pending = [];
for (let i = 0; i < iterations; i++) { pending.push(one()); await new Promise((r) => setTimeout(r, 1000)); }
await Promise.all(pending);
await new Promise((r) => setTimeout(r, 7000));
flooding = false;
await new Promise((r) => setTimeout(r, 500));

let hosts = 'n/a';
try {
  hosts = cp.execFileSync('powershell', ['-NoProfile', '-Command', `(Get-CimInstance Win32_Process -Filter "ParentProcessId=${process.pid}" | Group-Object Name | ForEach-Object { $_.Name + '=' + $_.Count }) -join ' '`], { encoding: 'utf8', env }).trim() || 'none';
} catch (e) { hosts = 'ERR ' + e.message.slice(0, 80); }
const res = {}; for (const r of process.getActiveResourcesInfo()) res[r] = (res[r] || 0) + 1;
const hits = kills.filter((k) => k.ok);
const bad = flood.filter((f) => f.end !== undefined && (f.code !== 0 || f.signal));
console.log(`PIDREUSE variant=${variant} seconds=${((Date.now() - t0) / 1000).toFixed(0)} ptys=${shells.length} exited=${shells.filter((s) => s.exit).length}`);
console.log(`  console-list agents forked=${agents} exit codes=${JSON.stringify(agentExits)}`);
console.log(`  node-pty process.kill calls=${kills.length} reached a live process=${hits.length} ESRCH=${kills.length - hits.length}`);
for (const k of hits) console.log(`    pid ${k.pid}: ${k.msAfterShellExit === null ? 'not a pty shell pid' : k.msAfterShellExit + ' ms after that pty program exited'}; now held by: ${k.victim ?? 'a process outside this script'}`);
console.log(`  short processes=${flood.length} ended non-zero=${bad.length} ${JSON.stringify(bad.slice(0, 5).map((b) => ({ pid: b.pid, code: b.code, signal: b.signal, ms: b.end - b.start })))}`);
console.log(`  children of this process still running: ${hosts}`);
console.log(`  active resources in this process: ${JSON.stringify(res)}`);
process.exit(0);
