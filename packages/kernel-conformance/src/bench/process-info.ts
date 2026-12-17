import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import os from 'node:os';

/**
 * Resident memory of another process, read from outside the process the way the OS reports it.
 * Linux: VmRSS from /proc/<pid>/status. macOS: `ps -o rss=` (KiB). Windows: the working set from
 * `tasklist` (KiB). Only the Linux branch has been run; the other two are written from the
 * tools' documented output and are unverified.
 */
export function residentBytes(pid: number, platform: NodeJS.Platform = process.platform): number {
  if (platform === 'linux') {
    return parseLinuxStatus(readFileSync(`/proc/${pid}/status`, 'utf8'));
  }
  if (platform === 'darwin') {
    // Untested here: needs a Mac.
    return parsePsRss(execFileSync('ps', ['-o', 'rss=', '-p', String(pid)], { encoding: 'utf8' }));
  }
  if (platform === 'win32') {
    // Untested here: needs Windows.
    return parseTasklistCsv(execFileSync('tasklist', ['/FI', `PID eq ${pid}`, '/FO', 'CSV', '/NH'], { encoding: 'utf8', windowsHide: true }));
  }
  throw new Error('no resident memory reader for ' + platform);
}

export function residentMethod(platform: NodeJS.Platform = process.platform): string {
  if (platform === 'linux') return 'VmRSS from /proc/<pid>/status';
  if (platform === 'darwin') return 'ps -o rss= -p <pid> (untested)';
  if (platform === 'win32') return 'tasklist working set (untested)';
  return 'none';
}

export function parseLinuxStatus(text: string): number {
  const match = /^VmRSS:\s+(\d+)\s+kB/m.exec(text);
  if (!match) throw new Error('VmRSS not found');
  return Number(match[1]) * 1024;
}

export function parsePsRss(text: string): number {
  const value = Number(text.trim());
  if (!Number.isFinite(value) || value <= 0) throw new Error('unexpected ps output: ' + text.trim());
  return value * 1024;
}

/** `"node.exe","1234","Console","1","45,678 K"`; the last field's digits are KiB with any grouping. */
export function parseTasklistCsv(text: string): number {
  const line = text.split(/\r?\n/).find(l => l.trim().startsWith('"'));
  const fields = line?.match(/"([^"]*)"/g)?.map(f => f.slice(1, -1));
  const digits = fields?.[4]?.replace(/\D/g, '');
  if (!digits) throw new Error('unexpected tasklist output: ' + text.trim());
  return Number(digits) * 1024;
}

export interface MachineInfo {
  date: string;
  os: string;
  platform: NodeJS.Platform;
  arch: string;
  cpuModel: string;
  logicalCores: number;
  totalMemoryBytes: number;
  node: string;
  loadAverage: number[] | null;
}

export function machineInfo(now = new Date()): MachineInfo {
  const cpus = os.cpus();
  return {
    date: now.toISOString(),
    os: `${os.type()} ${os.release()}`,
    platform: process.platform,
    arch: process.arch,
    cpuModel: cpus[0]?.model.trim() ?? 'unknown',
    logicalCores: cpus.length,
    totalMemoryBytes: os.totalmem(),
    node: process.version,
    // Always zeros on Windows.
    loadAverage: process.platform === 'win32' ? null : os.loadavg().map(x => Math.round(x * 100) / 100),
  };
}

/** The checked-out commit of a folder, or null when git or the repository is not available. */
export function gitCommit(cwd: string): { commit: string | null; dirty: boolean | null } {
  try {
    const commit = execFileSync('git', ['rev-parse', 'HEAD'], { cwd, encoding: 'utf8', windowsHide: true }).trim();
    const status = execFileSync('git', ['status', '--porcelain', '--untracked-files=no'], { cwd, encoding: 'utf8', windowsHide: true });
    return { commit, dirty: status.trim().length > 0 };
  } catch {
    return { commit: null, dirty: null };
  }
}
