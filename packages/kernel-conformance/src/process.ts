import { execFileSync, spawn, type ChildProcess } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, statSync } from 'node:fs';
import path from 'node:path';

/**
 * Process identity: PID paired with OS-reported start time so checks and cleanup never act on a
 * reused PID.
 */
export interface ProcessIdentity {
  pid: number;
  startTime: string | null;
}

export interface ProcessState {
  alive: boolean;
  zombie: boolean;
  startTime: string | null;
}

/**
 * Reads process state and start time from the OS:
 * - Linux: `/proc/<pid>/stat` (fields after the last `)`: state at [0], starttime at [19])
 * - macOS: `ps -o stat=,lstart= -p <pid>`
 * - Windows: `process.kill(pid, 0)` fast check + PowerShell `StartTime.ToFileTimeUtc()`
 */
export function inspectProcess(pid: number): ProcessState {
  if (!Number.isInteger(pid) || pid <= 0) return { alive: false, zombie: false, startTime: null };

  if (process.platform === 'linux') {
    try {
      const raw = readFileSync(`/proc/${pid}/stat`, 'utf8');
      const close = raw.lastIndexOf(')');
      if (close < 0) return { alive: false, zombie: false, startTime: null };
      const fields = raw.slice(close + 2).trim().split(/\s+/);
      const state = fields[0] ?? '';
      const startTime = fields[19] ?? null;
      const zombie = state === 'Z' || state === 'X';
      return { alive: !zombie, zombie, startTime };
    } catch {
      return { alive: false, zombie: false, startTime: null };
    }
  }

  if (process.platform === 'darwin') {
    try {
      const raw = execFileSync('ps', ['-o', 'stat=,lstart=', '-p', String(pid)], {
        encoding: 'utf8',
        stdio: ['ignore', 'pipe', 'ignore'],
      }).trim();
      if (!raw) return { alive: false, zombie: false, startTime: null };
      const match = /^(\S+)\s+(.+)$/.exec(raw);
      if (!match) return { alive: false, zombie: false, startTime: null };
      const zombie = match[1].startsWith('Z');
      return { alive: !zombie, zombie, startTime: match[2].trim() };
    } catch {
      return { alive: false, zombie: false, startTime: null };
    }
  }

  // Windows: fast-path ESRCH check via process.kill(pid, 0), then query creation time.
  try {
    process.kill(pid, 0);
  } catch (err) {
    const code = (err as NodeJS.ErrnoException)?.code;
    if (code !== 'EPERM') return { alive: false, zombie: false, startTime: null };
  }
  const startTime = readWindowsStartTime(pid);
  // If the process vanished between kill(0) and the query, treat it as gone.
  if (startTime === null) {
    try {
      process.kill(pid, 0);
      return { alive: true, zombie: false, startTime: null };
    } catch (err) {
      if ((err as NodeJS.ErrnoException)?.code === 'EPERM') return { alive: true, zombie: false, startTime: null };
      return { alive: false, zombie: false, startTime: null };
    }
  }
  return { alive: true, zombie: false, startTime };
}

function readWindowsStartTime(pid: number): string | null {
  try {
    const out = execFileSync(
      'powershell.exe',
      [
        '-NoProfile',
        '-NonInteractive',
        '-Command',
        `$p = Get-Process -Id ${pid} -ErrorAction SilentlyContinue; if ($p) { $p.StartTime.ToFileTimeUtc() }`,
      ],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'], windowsHide: true, timeout: 10_000 },
    ).trim();
    return /^\d+$/.test(out) ? out : null;
  } catch {
    return null;
  }
}

/** Captures the current identity (PID + OS start time) of a running process. */
export function captureIdentity(pid: number): ProcessIdentity {
  return { pid, startTime: inspectProcess(pid).startTime };
}

/**
 * Checks whether the exact process identified by `identity` is still alive (not exited, not a
 * zombie, and not a different process that reused the same PID).
 */
export function isProcessAlive(identity: ProcessIdentity): boolean {
  if (!Number.isInteger(identity.pid) || identity.pid <= 0) return false;
  // Fast path on Windows/POSIX before spawning ps/powershell when PID is already gone.
  if (process.platform !== 'linux') {
    try {
      process.kill(identity.pid, 0);
    } catch (err) {
      if ((err as NodeJS.ErrnoException)?.code !== 'EPERM') return false;
    }
  }
  const state = inspectProcess(identity.pid);
  if (!state.alive) return false;
  if (identity.startTime && state.startTime && state.startTime !== identity.startTime) {
    return false;
  }
  return true;
}

/** Polls until `identity` is no longer alive (by PID + startTime), or throws on timeout. */
export async function waitForProcessGone(identity: ProcessIdentity, label: string, timeoutMs = 30_000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  const stepMs = process.platform === 'win32' ? 150 : 50;
  for (;;) {
    if (!isProcessAlive(identity)) return;
    if (Date.now() > deadline) {
      throw new Error(`timed out waiting for process ${identity.pid} (${label}) to exit`);
    }
    await new Promise(resolve => setTimeout(resolve, stepMs));
  }
}

/** Reads the byte size of a probe file, or 0 if it does not exist yet. */
export function probeFileSize(filePath: string): number {
  try {
    return existsSync(filePath) ? statSync(filePath).size : 0;
  } catch {
    return 0;
  }
}

/**
 * Verifies that a probe file is no longer growing: 3 consecutive samples spaced by
 * `writeEveryMs * 3` must all see the exact same byte size (design 7.1).
 */
export async function isProbeFileQuiet(filePath: string, writeEveryMs = 100): Promise<boolean> {
  const interval = Math.max(50, writeEveryMs * 3);
  let last = probeFileSize(filePath);
  for (let i = 0; i < 3; i++) {
    await new Promise(resolve => setTimeout(resolve, interval));
    const now = probeFileSize(filePath);
    if (now !== last) return false;
    last = now;
  }
  return true;
}

/**
 * Checks that a descendant is truly dead per design 7.1:
 * 1. The process (by PID + startTime) is gone (or zombie on POSIX).
 * 2. Its probe file does not grow across 3 consecutive intervals of `writeEveryMs * 3`.
 */
export async function assertDescendantDead(
  identity: ProcessIdentity,
  probeFile: string,
  writeEveryMs = 100,
  context = '',
): Promise<void> {
  const alive = isProcessAlive(identity);
  if (alive) {
    throw new Error(`descendant pid=${identity.pid} is still alive${context ? ' (' + context + ')' : ''}`);
  }
  const quiet = await isProbeFileQuiet(probeFile, writeEveryMs);
  if (!quiet) {
    throw new Error(`probe file ${probeFile} kept growing after descendant pid=${identity.pid} was reported dead${context ? ' (' + context + ')' : ''}`);
  }
}

/**
 * Kills a process ONLY if its identity (PID + startTime, plus optional Linux cmdline marker)
 * still matches. Safe for test teardown: never kills an unrelated process on PID reuse.
 */
export function killByIdentity(
  identity: ProcessIdentity,
  options: { sudo?: boolean; cmdlineIncludes?: string } = {},
): boolean {
  if (!Number.isInteger(identity.pid) || identity.pid <= 0) return false;
  const state = inspectProcess(identity.pid);
  if (!state.alive) return false;
  if (identity.startTime && state.startTime && state.startTime !== identity.startTime) {
    return false;
  }
  if (process.platform === 'linux' && options.cmdlineIncludes) {
    try {
      const cmdline = readFileSync(`/proc/${identity.pid}/cmdline`, 'utf8');
      if (!cmdline.includes(options.cmdlineIncludes)) return false;
    } catch {
      // A root-owned sudo process may not expose cmdline or may have exited; if sudo is set, proceed.
      if (!options.sudo) return false;
    }
  }
  if (options.sudo && process.platform !== 'win32') {
    try {
      execFileSync('sudo', ['-n', 'kill', '-9', String(identity.pid)], { stdio: 'ignore', timeout: 5_000 });
      return true;
    } catch {
      return false;
    }
  }
  try {
    process.kill(identity.pid, 'SIGKILL');
    return true;
  } catch {
    return false;
  }
}

export interface OutsiderHandle {
  pid: number;
  identity: ProcessIdentity;
  probeFile: string;
  child: ChildProcess;
  stop(): Promise<void>;
}

/**
 * Starts an outsider process (child of the test runner, NOT of the kernel) whose working directory
 * is `cwd`, writing timestamps to `probeFile` every `writeEveryMs` ms.
 */
export async function spawnOutsider(cwd: string, probeFile: string, writeEveryMs = 100): Promise<OutsiderHandle> {
  mkdirSync(path.dirname(probeFile), { recursive: true });
  const script = [
    "const fs = require('node:fs');",
    `const file = ${JSON.stringify(probeFile)};`,
    `const ms = ${Math.max(20, writeEveryMs)};`,
    "const write = () => { try { fs.appendFileSync(file, Date.now() + ' ' + process.pid + '\\n'); } catch {} };",
    'write();',
    'setInterval(write, ms);',
  ].join(' ');
  const child = spawn(process.execPath, ['-e', script], {
    cwd,
    stdio: 'ignore',
    windowsHide: true,
  });
  const exited = new Promise<void>(resolve => {
    child.once('exit', () => resolve());
    child.once('error', () => resolve());
  });
  if (!child.pid) {
    throw new Error('failed to spawn outsider process in ' + cwd);
  }
  // Wait until the outsider has written its first line so its cwd is definitely active.
  const deadline = Date.now() + 15_000;
  while (probeFileSize(probeFile) === 0) {
    if (Date.now() > deadline) {
      try { child.kill('SIGKILL'); } catch { /* ignore */ }
      throw new Error('outsider process did not start writing within 15 s');
    }
    await new Promise(resolve => setTimeout(resolve, 30));
  }
  const identity = captureIdentity(child.pid);
  let stopped = false;
  const stop = async () => {
    if (stopped) return;
    stopped = true;
    killByIdentity(identity);
    try { child.kill('SIGKILL'); } catch { /* ignore */ }
    await Promise.race([exited, new Promise(resolve => setTimeout(resolve, 5_000))]);
    await waitForProcessGone(identity, 'outsider', 10_000).catch(() => {});
  };
  return { pid: child.pid, identity, probeFile, child, stop };
}
