// Helper child process spawned by stubs/scripted-cli.mjs for process-containment tests (design 7.1).
// Invoked with one argument: the path to a JSON config file in `<root>/probes/<name>.cfg.json`.
// Having the test root in argv also lets Linux cleanup verify `/proc/<pid>/cmdline` safely.
import { execFileSync, spawn } from 'node:child_process';
import { appendFileSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const cfgPath = process.argv[2];
if (!cfgPath) process.exit(2);

const cfg = JSON.parse(readFileSync(cfgPath, 'utf8'));

if (cfg.doubleForkStep === 'intermediate') {
  const grandCfgPath = cfgPath.replace(/\.cfg\.json$/, '.grand.cfg.json');
  const grandCfg = { ...cfg, doubleForkStep: undefined, intermediatePid: process.pid };
  writeFileSync(grandCfgPath, JSON.stringify(grandCfg));
  const self = fileURLToPath(import.meta.url);
  const child = spawn(process.execPath, [self, grandCfgPath], {
    cwd: process.cwd(),
    detached: true,
    stdio: 'ignore',
    windowsHide: true,
  });
  child.unref();
  process.exit(0);
}

for (const sig of Array.isArray(cfg.ignore) ? cfg.ignore : []) {
  try {
    process.on(sig, () => { /* intentionally ignored */ });
  } catch { /* unsupported signal on this platform */ }
}

function readDarwinSid() {
  // macOS BSD `ps` has no `sid` column (`ps -o sid=` fails with "keyword not found", and
  // `ps -o sess=` prints a kernel pointer that modern macOS zeroes out for unprivileged callers).
  // Call POSIX getsid(0) from a child in our same session: /usr/bin/ruby is part of base macOS
  // (no Xcode CLT prompt), with python3 as fallback.
  const probes = [
    ['/usr/bin/ruby', ['-e', 'print Process.getsid']],
    ['python3', ['-c', 'import os; print(os.getsid(0))']],
  ];
  for (const [bin, probeArgs] of probes) {
    try {
      const out = execFileSync(bin, probeArgs, {
        encoding: 'utf8',
        stdio: ['ignore', 'pipe', 'ignore'],
        timeout: 5_000,
      }).trim();
      if (/^\d+$/.test(out)) {
        const sid = Number(out);
        if (sid > 0) return sid;
      }
    } catch { /* try next probe */ }
  }
  return undefined;
}

function readSelfMeta() {
  if (process.platform === 'linux') {
    try {
      const raw = readFileSync('/proc/self/stat', 'utf8');
      const close = raw.lastIndexOf(')');
      if (close >= 0) {
        const fields = raw.slice(close + 2).trim().split(/\s+/);
        // After ')': [0]=state, [1]=ppid, [2]=pgrp, [3]=session, ..., [19]=starttime
        return {
          pgid: Number(fields[2]) || undefined,
          sid: Number(fields[3]) || undefined,
          startTime: fields[19] ?? null,
        };
      }
    } catch { /* ignore */ }
    return { pgid: undefined, sid: undefined, startTime: null };
  }
  if (process.platform === 'darwin') {
    let pgid;
    let startTime = null;
    try {
      const out = execFileSync('ps', ['-o', 'pgid=,lstart=', '-p', String(process.pid)], {
        encoding: 'utf8',
        stdio: ['ignore', 'pipe', 'ignore'],
        timeout: 5_000,
      }).trim();
      const match = /^(\d+)\s+(.+)$/.exec(out);
      if (match) {
        pgid = Number(match[1]);
        startTime = match[2].trim();
      }
    } catch { /* ignore */ }
    const sid = readDarwinSid();
    return { pgid, sid, startTime };
  }
  // Windows: query own Win32_Process.CreationDate ticks (same token format as src/process.ts).
  try {
    const out = execFileSync(
      'powershell.exe',
      [
        '-NoProfile',
        '-NonInteractive',
        '-Command',
        `$p = Get-CimInstance Win32_Process -Filter 'ProcessId = ${process.pid}'; if ($p -and $p.CreationDate) { $p.CreationDate.ToUniversalTime().Ticks }`,
      ],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'], windowsHide: true, timeout: 10_000 },
    ).trim();
    return { pgid: undefined, sid: undefined, startTime: /^\d+$/.test(out) ? out : null };
  } catch {
    return { pgid: undefined, sid: undefined, startTime: null };
  }
}

async function run() {
  // For double-fork on POSIX, wait until the intermediate parent has exited and we are reparented
  // (to the containment shim on Linux, or init/launchd on macOS).
  if (cfg.intermediatePid && process.platform !== 'win32') {
    const deadline = Date.now() + 5_000;
    while (process.ppid === cfg.intermediatePid && Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, 20));
    }
  }

  mkdirSync(path.dirname(cfg.probeFile), { recursive: true });
  const writeLine = () => {
    try {
      appendFileSync(cfg.probeFile, `${Date.now()} ${process.pid} ${process.ppid}\n`);
    } catch { /* best effort */ }
  };
  writeLine();
  const log = (entry) => {
    if (!cfg.stubLog) return;
    try {
      appendFileSync(cfg.stubLog, JSON.stringify(entry) + '\n');
    } catch { /* best effort */ }
  };
  // Before the metadata, which takes a while: whatever ends the test meanwhile, its cleanup knows this pid.
  log({ name: cfg.name, event: 'spawning', kind: cfg.kind, pid: process.pid, ppid: process.ppid });

  const meta = readSelfMeta();
  const entry = {
    name: cfg.name,
    role: cfg.role ?? 'worker',
    event: 'spawned',
    kind: cfg.kind,
    pid: process.pid,
    ppid: process.ppid,
    pgid: meta.pgid,
    sid: meta.sid,
    startTime: meta.startTime,
    startedAt: Date.now(),
    probeFile: cfg.probeFile,
    cwd: process.cwd(),
    workerPid: cfg.workerPid,
    workerPpid: cfg.workerPpid,
    ...(cfg.intermediatePid ? { intermediatePid: cfg.intermediatePid } : {}),
  };
  log(entry);

  const intervalMs = Math.max(20, Number(cfg.writeEveryMs) || 100);
  setInterval(writeLine, intervalMs);
}

await run();
