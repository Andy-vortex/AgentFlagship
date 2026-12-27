import { execFileSync, spawn, type ChildProcess } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, statSync } from 'node:fs';
import path from 'node:path';

/** Snapshot of a live process used to tell whether the same process is still alive (not a reused PID). */
export interface ProcessIdentity {
  pid: number;
  /** Substring expected in the process command line (for example the test's temp folder name). */
  marker?: string;
  /** Platform-specific process start token captured while the process was alive. */
  startToken?: string;
}

export interface ProcessSnapshot {
  startToken?: string;
  commandLine: string;
}

/** Timeout for a single Windows PowerShell helper invocation (helper runtime, not a kernel assertion). */
export const WINDOWS_POWERSHELL_TIMEOUT_MS = 30_000;
/** Threshold above which a single Windows PowerShell invocation logs its duration to stderr. */
export const WINDOWS_POWERSHELL_SLOW_MS = 3_000;

export interface ProcessQueryDeps {
  execFile?: (
    file: string,
    args: readonly string[],
    options: {
      encoding: 'utf8';
      stdio: ['ignore', 'pipe', 'ignore'];
      windowsHide?: boolean;
      timeout: number;
    },
  ) => string;
  /** Reads a file of `/proc`. */
  readFile?: (file: string) => string;
  kill?: (pid: number, signal: number) => void;
  now?: () => number;
  writeStderr?: (line: string) => void;
  sleep?: (ms: number) => Promise<void>;
}

function defaultExecFile(
  file: string,
  args: readonly string[],
  options: {
    encoding: 'utf8';
    stdio: ['ignore', 'pipe', 'ignore'];
    windowsHide?: boolean;
    timeout: number;
  },
): string {
  return execFileSync(file, args, options);
}

function defaultKill(pid: number, signal: number): void {
  process.kill(pid, signal);
}

function defaultWriteStderr(line: string): void {
  process.stderr.write(line + '\n');
}

export function isPidAlive(pid: number, kill: (pid: number, signal: number) => void = defaultKill): boolean {
  if (!Number.isInteger(pid) || pid <= 0) return false;
  try {
    kill(pid, 0);
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException)?.code === 'EPERM';
  }
}

/** Parses `/proc/<pid>/stat`; returns undefined for a zombie/dead or malformed line. */
export function parseLinuxStat(stat: string): { state: string; startToken: string } | undefined {
  const end = stat.lastIndexOf(')');
  if (end < 0) return undefined;
  const fields = stat.slice(end + 2).trim().split(/\s+/);
  const state = fields[0];
  const startToken = fields[19];
  if (!state || !startToken || state === 'Z' || state === 'X') return undefined;
  return { state, startToken };
}

/** Parses `ps -o stat=,lstart=,command= -p <pid>` output on macOS; returns undefined for a zombie. */
export function parseDarwinPsLine(text: string): ProcessSnapshot | undefined {
  const line = text.split(/\r?\n/).find(l => l.trim().length > 0);
  if (!line) return undefined;
  const match = /^\s*(\S+)\s+(\S+\s+\S+\s+\d+\s+\d+:\d+:\d+\s+\d{4})\s+(.*)$/.exec(line);
  if (!match) return undefined;
  const [, state, startToken, commandLine] = match;
  if (state.startsWith('Z')) return undefined;
  return { startToken, commandLine };
}

/** Parses `<ticks>|<commandLine>` emitted by the Windows CIM query. */
export function parseWindowsProcessLine(text: string): ProcessSnapshot | undefined {
  const line = text.split(/\r?\n/).find(l => l.trim().length > 0);
  if (!line) return undefined;
  const sep = line.indexOf('|');
  if (sep < 0) return undefined;
  const startToken = line.slice(0, sep).trim() || undefined;
  const commandLine = line.slice(sep + 1);
  return { startToken, commandLine };
}

/**
 * The process with this pid as it is now, or undefined once it has ended. That needs an answer that says so: a
 * zombie, or no such process and a pid that is free as well. A look that failed or timed out, or an answer that
 * cannot be read, says nothing about the process, and throws.
 */
export function readProcessSnapshot(
  pid: number,
  platform: NodeJS.Platform = process.platform,
  deps: ProcessQueryDeps = {},
): ProcessSnapshot | undefined {
  if (!isPidAlive(pid, deps.kill)) return undefined;
  const cannotTell = (why: string, cause?: unknown) =>
    new Error(`cannot tell whether pid ${pid} is still running: ${why}`, { cause });
  if (platform === 'linux') {
    const readFile = deps.readFile ?? ((file: string) => readFileSync(file, 'utf8'));
    /** For a file of /proc/<pid> that could not be read: returns when the process ended meanwhile. */
    const endedMeanwhile = (error: unknown): undefined => {
      const code = (error as NodeJS.ErrnoException)?.code;
      if ((code === 'ENOENT' || code === 'ESRCH') && !isPidAlive(pid, deps.kill)) return undefined;
      throw cannotTell(error instanceof Error ? error.message : String(error), error);
    };
    let raw: string;
    try {
      raw = readFile(`/proc/${pid}/stat`);
    } catch (error) {
      return endedMeanwhile(error);
    }
    if (/^[ZX]\s/.test(raw.slice(raw.lastIndexOf(')') + 2))) return undefined;
    const stat = parseLinuxStat(raw);
    if (!stat) throw cannotTell(`its stat is ${JSON.stringify(raw.slice(0, 200))}`);
    let commandLine = '';
    try {
      commandLine = readFile(`/proc/${pid}/cmdline`).replace(/\0/g, ' ');
    } catch (error) {
      const code = (error as NodeJS.ErrnoException)?.code;
      if (code !== 'EACCES' && code !== 'EPERM') return endedMeanwhile(error);
    }
    return { startToken: stat.startToken, commandLine };
  }
  if (platform === 'darwin') {
    const execFile = deps.execFile ?? defaultExecFile;
    let out: string;
    try {
      out = execFile('ps', ['-o', 'stat=,lstart=,command=', '-p', String(pid)], {
        encoding: 'utf8',
        stdio: ['ignore', 'pipe', 'ignore'],
        timeout: 10_000,
      });
    } catch (error) {
      // `ps` exits with 1 and prints nothing when there is no such process, but on its own errors too.
      const { status, stdout } = error as { status?: number | null; stdout?: unknown };
      if (status === 1 && !String(stdout ?? '').trim() && !isPidAlive(pid, deps.kill)) return undefined;
      throw cannotTell(error instanceof Error ? error.message : String(error), error);
    }
    if (/^\s*Z/.test(out)) return undefined;
    const snapshot = parseDarwinPsLine(out);
    if (!snapshot) throw cannotTell(`ps says ${JSON.stringify(out.slice(0, 200))}`);
    return snapshot;
  }
  if (platform === 'win32') {
    const execFile = deps.execFile ?? defaultExecFile;
    const now = deps.now ?? Date.now;
    const writeStderr = deps.writeStderr ?? defaultWriteStderr;
    const script = `$p = Get-CimInstance Win32_Process -Filter 'ProcessId = ${pid}'; if ($p) { $t = if ($p.CreationDate) { $p.CreationDate.ToUniversalTime().Ticks } else { '' }; "$t|$($p.CommandLine)" }`;
    let out: string | undefined;
    for (let attempt = 0; attempt < 2; attempt++) {
      const startedAt = now();
      try {
        out = execFile('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', script], {
          encoding: 'utf8',
          stdio: ['ignore', 'pipe', 'ignore'],
          windowsHide: true,
          timeout: WINDOWS_POWERSHELL_TIMEOUT_MS,
        });
        const elapsedMs = Math.max(0, now() - startedAt);
        if (elapsedMs > WINDOWS_POWERSHELL_SLOW_MS) {
          writeStderr(`[process] powershell.exe pid=${pid} took ${elapsedMs}ms`);
        }
        break;
      } catch (error) {
        const elapsedMs = Math.max(0, now() - startedAt);
        const code = (error as NodeJS.ErrnoException)?.code;
        if (elapsedMs > WINDOWS_POWERSHELL_SLOW_MS) {
          writeStderr(`[process] powershell.exe pid=${pid} took ${elapsedMs}ms (${code ?? 'error'})`);
        }
        if (code === 'ETIMEDOUT' && attempt === 0) {
          writeStderr(`[process] powershell.exe timed out for pid=${pid} after ${elapsedMs}ms; retrying once`);
          continue;
        }
        throw error;
      }
    }
    if (!out || out.trim().length === 0) return undefined;
    const parsed = parseWindowsProcessLine(out);
    if (!parsed) {
      throw new Error(`failed to parse Windows process snapshot for pid ${pid}: ${JSON.stringify(out.slice(0, 200))}`);
    }
    return parsed;
  }
  return undefined;
}

/** Captures a process's identity while it is running so later liveness checks can reject PID reuse. */
export function captureProcessIdentity(
  pid: number,
  marker?: string,
  platform: NodeJS.Platform = process.platform,
  deps: ProcessQueryDeps = {},
): ProcessIdentity {
  if (!isPidAlive(pid, deps.kill)) return { pid, marker, startToken: undefined };
  const snapshot = readProcessSnapshot(pid, platform, deps);
  return { pid, marker, startToken: snapshot?.startToken };
}

/**
 * Checks whether the specific process described by `identity` is still alive.
 * Returns `false` if the PID is gone, is a zombie, or now belongs to a different process
 * (different start time or command line missing `marker`). Throws when it cannot be told (readProcessSnapshot).
 */
export function isSameProcessAlive(
  identity: ProcessIdentity,
  platform: NodeJS.Platform = process.platform,
  deps: ProcessQueryDeps = {},
): boolean {
  if (!isPidAlive(identity.pid, deps.kill)) return false;
  // On Windows there are no POSIX zombies: when neither startToken nor marker needs to be verified,
  // the zero-subprocess kill(pid, 0) probe is already decisive and avoids spawning PowerShell.
  if (platform === 'win32' && !identity.startToken && !identity.marker) return true;
  const snapshot = readProcessSnapshot(identity.pid, platform, deps);
  if (!snapshot) return false;
  if (identity.startToken && snapshot.startToken && snapshot.startToken !== identity.startToken) return false;
  if (identity.marker) {
    const cmd = platform === 'win32' ? snapshot.commandLine.toLowerCase() : snapshot.commandLine;
    const needle = platform === 'win32' ? identity.marker.toLowerCase() : identity.marker;
    if (!cmd.includes(needle)) return false;
  }
  return true;
}

/**
 * Polls until `identity` is no longer alive (by PID + startToken), or throws on timeout.
 *
 * Wall-clock timing rule:
 * - `deadline = startedAt + timeoutMs`.
 * - Each round records `probeStart = now()` before calling `isSameProcessAlive`.
 * - If the probe observes `!alive`, return immediately.
 * - If the probe observes `alive`:
 *   - Only fail when `probeStart >= deadline`, which proves the process was still alive at or
 *     after the wall-clock deadline.
 *   - If `probeStart < deadline` but the probe finished at or after `deadline`, do not fail yet
 *     (the probe may have sampled before `deadline`) and do not sleep—immediately run one final
 *     probe whose `probeStart >= deadline` to decide.
 *   - Otherwise sleep at most until `deadline` (`Math.min(stepMs, deadline - probeEnd)`) so a
 *     sleep never overshoots the deadline.
 *
 * Final-probe boundary note:
 * The first probe with `probeStart >= deadline` is the final verdict. If it reports `alive`, we
 * fail; if it reports `!alive`, the process exited between the previous alive sample and this
 * final sample, so we cannot tell whether exit occurred just before or just after `deadline`. We
 * treat that ambiguous case as success, and keep the ambiguity window tight by clamping the last
 * sleep to end right at `deadline` so the final probe starts immediately—bounding the ambiguity
 * window to the final probe's own duration, and bounding total wall time to `timeoutMs` plus at
 * most two probe durations (rather than scaling with probe count).
 */
export async function waitForProcessGone(
  identity: ProcessIdentity,
  label: string,
  timeoutMs = 30_000,
  options: { platform?: NodeJS.Platform; deps?: ProcessQueryDeps } = {},
): Promise<void> {
  const platform = options.platform ?? process.platform;
  const deps = options.deps ?? {};
  const now = deps.now ?? Date.now;
  const sleep = deps.sleep ?? ((ms: number) => new Promise<void>(resolve => setTimeout(resolve, ms)));
  const stepMs = platform === 'win32' ? 150 : 50;
  const startedAt = now();
  const deadline = startedAt + timeoutMs;
  let probes = 0;
  let slowestProbeMs = 0;

  for (;;) {
    const probeStart = now();
    const alive = isSameProcessAlive(identity, platform, deps);
    const probeEnd = now();
    probes++;
    const probeMs = Math.max(0, probeEnd - probeStart);
    if (probeMs > slowestProbeMs) slowestProbeMs = probeMs;

    if (!alive) return;

    if (probeStart >= deadline) {
      const elapsedMs = Math.max(0, probeEnd - startedAt);
      throw new Error(
        `timed out waiting for process ${identity.pid} (${label}) to exit after ${elapsedMs}ms wall time ` +
        `(timeout ${timeoutMs}ms, probes=${probes}, slowestProbe=${slowestProbeMs}ms)`,
      );
    }

    const remainingMs = deadline - probeEnd;
    if (remainingMs > 0) {
      await sleep(Math.min(stepMs, remainingMs));
    }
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
 * 1. The process (by PID + startToken) is gone (or zombie on POSIX).
 * 2. Its probe file does not grow across 3 consecutive intervals of `writeEveryMs * 3`.
 */
export async function assertDescendantDead(
  identity: ProcessIdentity,
  probeFile: string,
  writeEveryMs = 100,
  context = '',
): Promise<void> {
  const alive = isSameProcessAlive(identity);
  if (alive) {
    throw new Error(`descendant pid=${identity.pid} is still alive${context ? ' (' + context + ')' : ''}`);
  }
  const quiet = await isProbeFileQuiet(probeFile, writeEveryMs);
  if (!quiet) {
    throw new Error(`probe file ${probeFile} kept growing after descendant pid=${identity.pid} was reported dead${context ? ' (' + context + ')' : ''}`);
  }
}

/**
 * Kills a process ONLY if its identity (PID + startToken, plus optional cmdline marker)
 * still matches. Safe for test teardown: never kills an unrelated process on PID reuse.
 */
export function killByIdentity(
  identity: ProcessIdentity,
  options: { sudo?: boolean } = {},
): boolean {
  if (!isSameProcessAlive(identity)) return false;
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
  const identity = captureProcessIdentity(child.pid);
  let stopped = false;
  const stop = async () => {
    if (stopped) return;
    stopped = true;
    // Its own child, whose pid nobody else can have before it is collected: no need to look first.
    try { child.kill('SIGKILL'); } catch { /* ignore */ }
    await Promise.race([exited, new Promise(resolve => setTimeout(resolve, 5_000))]);
    await waitForProcessGone(identity, 'outsider', 10_000).catch(() => {});
  };
  return { pid: child.pid, identity, probeFile, child, stop };
}
