import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';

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

/** Parses `/proc/<pid>/stat`; returns undefined for a zombie or malformed line. */
export function parseLinuxStat(stat: string): { state: string; startToken: string } | undefined {
  const end = stat.lastIndexOf(')');
  if (end < 0) return undefined;
  const fields = stat.slice(end + 2).trim().split(/\s+/);
  const state = fields[0];
  const startToken = fields[19];
  if (!state || !startToken || state === 'Z') return undefined;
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

function readProcessSnapshot(pid: number, platform: NodeJS.Platform = process.platform): ProcessSnapshot | undefined {
  if (!Number.isInteger(pid) || pid <= 0) return undefined;
  if (platform === 'linux') {
    try {
      const stat = parseLinuxStat(readFileSync(`/proc/${pid}/stat`, 'utf8'));
      if (!stat) return undefined;
      const commandLine = readFileSync(`/proc/${pid}/cmdline`, 'utf8').replace(/\0/g, ' ');
      return { startToken: stat.startToken, commandLine };
    } catch {
      return undefined;
    }
  }
  if (platform === 'darwin') {
    try {
      const out = execFileSync('ps', ['-o', 'stat=,lstart=,command=', '-p', String(pid)], {
        encoding: 'utf8',
        stdio: ['ignore', 'pipe', 'ignore'],
        timeout: 10_000,
      });
      return parseDarwinPsLine(out);
    } catch {
      return undefined;
    }
  }
  if (platform === 'win32') {
    const script = `$p = Get-CimInstance Win32_Process -Filter 'ProcessId = ${pid}'; if ($p) { $t = if ($p.CreationDate) { $p.CreationDate.ToUniversalTime().Ticks } else { '' }; "$t|$($p.CommandLine)" }`;
    const out = execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', script], {
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'ignore'],
      windowsHide: true,
      timeout: 10_000,
    });
    return parseWindowsProcessLine(out);
  }
  return undefined;
}

/** Captures a process's identity while it is running so later liveness checks can reject PID reuse. */
export function captureProcessIdentity(pid: number, marker?: string, platform: NodeJS.Platform = process.platform): ProcessIdentity {
  const snapshot = readProcessSnapshot(pid, platform);
  return { pid, marker, startToken: snapshot?.startToken };
}

/**
 * Checks whether the specific process described by `identity` is still alive.
 * Returns `false` if the PID is gone, is a zombie, or now belongs to a different process
 * (different start time or command line missing `marker`).
 */
export function isSameProcessAlive(identity: ProcessIdentity, platform: NodeJS.Platform = process.platform): boolean {
  if (!Number.isInteger(identity.pid) || identity.pid <= 0) return false;
  try {
    process.kill(identity.pid, 0);
  } catch (error) {
    if ((error as NodeJS.ErrnoException)?.code !== 'EPERM') return false;
  }
  const snapshot = readProcessSnapshot(identity.pid, platform);
  if (!snapshot) return false;
  if (identity.startToken && snapshot.startToken && snapshot.startToken !== identity.startToken) return false;
  if (identity.marker) {
    const cmd = platform === 'win32' ? snapshot.commandLine.toLowerCase() : snapshot.commandLine;
    const needle = platform === 'win32' ? identity.marker.toLowerCase() : identity.marker;
    if (!cmd.includes(needle)) return false;
  }
  return true;
}
