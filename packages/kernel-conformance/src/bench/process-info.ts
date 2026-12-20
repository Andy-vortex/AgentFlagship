import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import os from 'node:os';

export interface ResidentReaderDeps {
  readFile?: (file: string, encoding: 'utf8') => string;
  execFile?: (
    file: string,
    args: readonly string[],
    options: { encoding: 'utf8'; windowsHide: true; stdio: ['ignore', 'pipe', 'pipe'] },
  ) => string;
}

/**
 * Resident memory of another process, read from outside the process the way the OS reports it.
 * Linux: VmRSS from /proc/<pid>/status. macOS: `ps -o rss=` (KiB). Windows: WorkingSet64 from
 * PowerShell `Get-Process` (bytes; avoids WMI/COM failures in restricted tokens and locale-dependent
 * `tasklist` formatting).
 */
export function residentBytes(
  pid: number,
  platform: NodeJS.Platform = process.platform,
  deps: ResidentReaderDeps = {},
): number {
  if (!Number.isInteger(pid) || pid <= 0) throw new Error('invalid pid: ' + pid);
  const readFile = deps.readFile ?? ((file, encoding) => readFileSync(file, encoding));
  const execFile = deps.execFile ?? ((file, args, options) => execFileSync(file, args, options));
  const execOptions = { encoding: 'utf8' as const, windowsHide: true as const, stdio: ['ignore', 'pipe', 'pipe'] as ['ignore', 'pipe', 'pipe'] };
  if (platform === 'linux') {
    return parseLinuxStatus(readFile(`/proc/${pid}/status`, 'utf8'));
  }
  if (platform === 'darwin') {
    return parsePsRss(execFile('ps', ['-o', 'rss=', '-p', String(pid)], execOptions));
  }
  if (platform === 'win32') {
    return parseWindowsWorkingSet(execFile(
      'powershell.exe',
      ['-NoProfile', '-NonInteractive', '-Command', `(Get-Process -Id ${pid}).WorkingSet64`],
      execOptions,
    ));
  }
  throw new Error('no resident memory reader for ' + platform);
}

export function residentMethod(platform: NodeJS.Platform = process.platform): string {
  if (platform === 'linux') return 'VmRSS from /proc/<pid>/status';
  if (platform === 'darwin') return 'ps -o rss= -p <pid>';
  if (platform === 'win32') return 'WorkingSet64 via Get-Process';
  return 'none';
}

export function parseLinuxStatus(text: string): number {
  const match = /^VmRSS:\s+(\d+)\s+kB/m.exec(text);
  if (!match) throw new Error('VmRSS not found');
  return Number(match[1]) * 1024;
}

/** macOS/BSD `ps -o rss= -p <pid>` prints a single positive KiB integer, right-aligned. */
export function parsePsRss(text: string): number {
  const trimmed = text.trim();
  if (!/^\d+$/.test(trimmed)) throw new Error('unexpected ps output: ' + trimmed);
  const value = Number(trimmed);
  if (!Number.isSafeInteger(value) || value <= 0) throw new Error('unexpected ps output: ' + trimmed);
  return value * 1024;
}

/** PowerShell `(Get-Process -Id <pid>).WorkingSet64` prints a single positive byte integer. */
export function parseWindowsWorkingSet(text: string): number {
  const trimmed = text.trim();
  if (!/^\d+$/.test(trimmed)) throw new Error('unexpected Get-Process output: ' + trimmed);
  const value = Number(trimmed);
  if (!Number.isSafeInteger(value) || value <= 0) throw new Error('unexpected Get-Process output: ' + trimmed);
  return value;
}

/** `"node.exe","1234","Console","1","45,678 K"`; the last field's digits are KiB with any grouping. */
export function parseTasklistCsv(text: string): number {
  const line = text.split(/\r?\n/).find(l => l.trim().startsWith('"'));
  const fields = line?.match(/"([^"]*)"/g)?.map(f => f.slice(1, -1));
  const digits = fields?.[4]?.replace(/\D/g, '');
  if (!digits) throw new Error('unexpected tasklist output: ' + text.trim());
  const value = Number(digits);
  if (!Number.isSafeInteger(value) || value <= 0) throw new Error('unexpected tasklist output: ' + text.trim());
  return value * 1024;
}

export interface MachineInfo {
  date: string;
  os: string;
  platform: NodeJS.Platform;
  arch: string;
  cpuModel: string | null;
  logicalCores: number;
  totalMemoryBytes: number;
  node: string;
  loadAverage: number[] | null;
}

/** Omits the CPU model and rounds total RAM to a coarse GiB magnitude for local baseline reports. */
export function anonymizeMachineInfo(info: MachineInfo): MachineInfo {
  const gib = info.totalMemoryBytes / 1024 ** 3;
  const roundedGib = gib >= 8 ? Math.round(gib / 8) * 8 : Math.max(1, Math.round(gib));
  return {
    ...info,
    cpuModel: null,
    totalMemoryBytes: roundedGib * 1024 ** 3,
  };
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
