'use strict';
// Diagnostic preload (debug/windows-ci-diag only). Loaded into every node process of the kernel
// test run through NODE_OPTIONS=--require. Appends JSON lines to AF_DIAG_DIR/p-<pid>.jsonl.
const dir = process.env.AF_DIAG_DIR;
if (dir && require('node:worker_threads').isMainThread) {
  const fs = require('node:fs');
  const path = require('node:path');
  const cp = require('node:child_process');
  const Module = require('node:module');
  const file = path.join(dir, `p-${process.pid}.jsonl`);
  const iid = process.pid + '.' + Date.now();
  const w = (o) => { try { fs.appendFileSync(file, JSON.stringify({ t: Date.now(), pid: process.pid, i: iid, ...o }) + '\n'); } catch {} };
  const short = (s, n = 100) => String(s).replace(/\\/g, '/').slice(-n);
  const stack = () => new Error().stack.split('\n').slice(2, 12).map((s) => s.trim().replace(/\\/g, '/').replace(/^at .*node_modules\/\.pnpm\//, 'at ~'));
  w({ ev: 'start', ppid: process.ppid, argv: process.argv.slice(1).map((s) => short(s, 120)), execArgv: process.execArgv.map((s) => short(s, 80)), testCtx: process.env.NODE_TEST_CONTEXT ?? null });

  const origSpawn = cp.ChildProcess.prototype.spawn;
  cp.ChildProcess.prototype.spawn = function (opts) {
    const start = Date.now();
    const r = origSpawn.apply(this, arguments);
    const child = this.pid;
    const f = short(opts && opts.file, 60);
    const all = ((opts && opts.args) || []).slice(1);
    const args = (all.length > 8 ? [...all.slice(0, 3), '...', ...all.slice(-3)] : all).map((s) => short(s, 70));
    w({ ev: 'spawn', child, file: f, args });
    this.once('exit', (code, signal) => w({ ev: 'cexit', child, file: f, args: args.length > 4 ? [...args.slice(0, 3), args.at(-1)] : args, code, signal, ms: Date.now() - start }));
    return r;
  };

  const origKill = process.kill;
  process.kill = function (pid, sig) {
    let image = null;
    if (process.platform === 'win32' && typeof pid === 'number' && pid > 0 && pid !== process.pid && sig !== 0) {
      try {
        image = cp.execFileSync('tasklist', ['/FI', `PID eq ${pid}`, '/FO', 'CSV', '/NH'], { encoding: 'utf8', timeout: 5000, windowsHide: true }).trim().slice(0, 160);
      } catch (e) { image = 'ERR ' + String(e.message).slice(0, 60); }
    }
    let ok = true; let err = null;
    try { return origKill.apply(this, arguments); }
    catch (e) { ok = false; err = e.code; throw e; }
    finally { if (sig !== 0) w({ ev: 'kill', target: pid, sig: sig ?? 'SIGTERM', image, ok, err, stack: stack() }); }
  };

  const origLoad = Module._load;
  Module._load = function (request) {
    const m = origLoad.apply(this, arguments);
    if (m && !m.__afDiag && typeof m.spawn === 'function' && /node-pty([\\/]lib[\\/]index(\.js)?)?$/.test(String(request))) {
      const spawn = m.spawn;
      m.spawn = function (fileArg, args) {
        const p = spawn.apply(this, arguments);
        const pid = p.pid;
        w({ ev: 'pty', ptyPid: pid, file: short(fileArg, 60), args: (args || []).slice(0, 3).map((s) => short(s, 60)) });
        p.onExit((e) => w({ ev: 'ptyexit', ptyPid: pid, exitCode: e.exitCode, signal: e.signal ?? null }));
        const kill = p.kill;
        p.kill = function () { w({ ev: 'ptykill', ptyPid: pid, stack: stack() }); return kill.apply(this, arguments); };
        return p;
      };
      try { Object.defineProperty(m, '__afDiag', { value: true }); } catch {}
    }
    return m;
  };

  process.on('uncaughtExceptionMonitor', (e, origin) => w({ ev: 'uncaught', origin, message: String(e && e.message).slice(0, 200), stack: String(e && e.stack).split('\n').slice(0, 6), argv2: process.argv[2] ?? null }));
  process.on('unhandledRejection', (e) => w({ ev: 'unhandledRejection', message: String(e && e.message).slice(0, 200) }));
  process.on('exit', (code) => w({ ev: 'exit', code, exitCode: process.exitCode ?? null }));
  if (process.env.NODE_TEST_CONTEXT) {
    setInterval(() => {
      const counts = {};
      for (const r of process.getActiveResourcesInfo()) counts[r] = (counts[r] || 0) + 1;
      w({ ev: 'res', counts, rssMiB: Math.round(process.memoryUsage().rss / 1048576) });
    }, 5000).unref();
  }
}
