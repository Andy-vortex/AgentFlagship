// Read-only measurements for the packaged-app smoke test: time the desktop app reports between
// starting its kernel and the kernel being ready, resident memory of a process tree, size of the
// unpacked app folder. Nothing here decides whether a check passes: a value that cannot be read
// is null.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const SPAWN_OR_READY = /^\[([^\]]+)\] \[pid:(\d+)\] \[[A-Z]+\] \[(SPAWN|READY)\] /;

/** Milliseconds from the first [SPAWN] to the first [READY] line `appPid` wrote to desktop-kernel.log. */
export function kernelStartMs(content, appPid) {
  const first = {};
  for (const line of String(content ?? '').split(/\r?\n/)) {
    const match = SPAWN_OR_READY.exec(line);
    if (!match || Number(match[2]) !== appPid) continue;
    first[match[3]] ??= Date.parse(match[1]);
  }
  const ms = first.READY - first.SPAWN;
  return Number.isFinite(ms) && ms >= 0 ? ms : null;
}

/** `pid rss` pairs, one per line, `unit` bytes each. */
export function parsePidRss(text, unit) {
  const out = new Map();
  for (const line of String(text ?? '').split(/\r?\n/)) {
    const match = /^\s*(\d+)\s+(\d+)\s*$/.exec(line);
    if (match) out.set(Number(match[1]), Number(match[2]) * unit);
  }
  return out;
}

/** How long `ps` or PowerShell may take to answer. A measurement does without the value after that. */
const READ_TIMEOUT_MS = 10_000;

/** The pairs `command` prints; throws, saying which it was, when it is too slow or prints something else. */
function runForPidRss(command, args, unit, { timeoutMs = READ_TIMEOUT_MS, exec = execFileSync } = {}) {
  let text;
  try {
    text = exec(command, args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'], windowsHide: true, timeout: timeoutMs });
  } catch (error) {
    if (error?.code === 'ETIMEDOUT') throw new Error(`${command} did not answer within ${timeoutMs} ms`, { cause: error });
    throw error;
  }
  const pairs = parsePidRss(text, unit);
  if (pairs.size === 0 && text.trim() !== '') throw new Error(`${command} printed no pid and size: ${JSON.stringify(text.slice(0, 200))}`);
  return pairs;
}

function readResident(pids, platform, limits) {
  if (platform === 'linux') {
    const out = new Map();
    for (const pid of pids) {
      try {
        const match = /^VmRSS:\s+(\d+)\s+kB/m.exec(fs.readFileSync(`/proc/${pid}/status`, 'utf8'));
        if (match) out.set(pid, Number(match[1]) * 1024);
      } catch {
        // The process ended.
      }
    }
    return out;
  }
  if (platform === 'darwin') return runForPidRss('ps', ['-axo', 'pid=,rss='], 1024, limits);
  if (platform === 'win32') {
    const script = `Get-Process -Id ${pids.join(',')} -ErrorAction SilentlyContinue | ForEach-Object { "$($_.Id) $($_.WorkingSet64)" }`;
    return runForPidRss('powershell', ['-NoProfile', '-NonInteractive', '-Command', script], 1, limits);
  }
  return new Map();
}

/**
 * Resident memory of the desktop app: `kernelPids` apart from every other process of the tree.
 * The sum counts pages shared between processes once per process. `memory` is null when a process
 * is missing or the reader fails, and `reason` then says why. `limits` is for tests: `timeoutMs`
 * and `exec` of the command that is asked.
 */
export function readTreeMemory(pids, kernelPids, { platform = process.platform, read = readResident, limits } = {}) {
  const none = (reason) => ({ memory: null, reason });
  try {
    const wanted = [...new Set(pids)].filter((pid) => Number.isInteger(pid) && pid > 0);
    if (wanted.length === 0) return none('no process to read');
    const bytes = read(wanted, platform, limits);
    const missing = wanted.filter((pid) => !bytes.has(pid));
    if (missing.length > 0) {
      return none(`no size for pid ${missing.join(', ')} (ended, or not visible); sizes read for: ${[...bytes.keys()].slice(0, 20).join(', ') || 'none'}`);
    }
    const sum = (list) => list.reduce((total, pid) => total + bytes.get(pid), 0);
    const kernel = wanted.filter((pid) => kernelPids.includes(pid));
    return { memory: { processes: wanted.length, totalBytes: sum(wanted), kernelBytes: sum(kernel) }, reason: null };
  } catch (error) {
    return none(error instanceof Error ? error.message : String(error));
  }
}

/** `readTreeMemory` for a caller that goes on without the value: null when it cannot be read. */
export function treeMemory(pids, kernelPids, platform = process.platform, read = readResident) {
  return readTreeMemory(pids, kernelPids, { platform, read }).memory;
}

/** Bytes and number of the regular files under `dir`; links are not followed and not counted. */
export function directorySize(dir) {
  try {
    const total = { files: 0, bytes: 0 };
    const queue = [dir];
    while (queue.length > 0) {
      const current = queue.pop();
      for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
        const full = path.join(current, entry.name);
        if (entry.isDirectory()) queue.push(full);
        else if (entry.isFile()) {
          total.files += 1;
          total.bytes += fs.statSync(full).size;
        }
      }
    }
    return total;
  } catch {
    return null;
  }
}

const show = (value, unit) => (value === null || value === undefined ? 'n/a' : `${value} ${unit}`);
const mib = (bytes) => (bytes === null || bytes === undefined ? null : (bytes / 1048576).toFixed(1));

/** When the app's document was in place in the window, printed on a line of its own to follow from run to run in the CI log. */
export function pageDocumentLine(m) {
  return `  - page document:  ${show(m.startup?.documentMs, 'ms')} after spawn`;
}

/** The lines the smoke test prints after its result. */
export function measurementLines(m) {
  const s = m.startup ?? {};
  return [
    `  - startup:        devtools ${show(s.devToolsMs, 'ms')}, page ${show(s.pageMs, 'ms')}, shell ${show(s.shellMs, 'ms')}, connected ${show(s.connectedMs, 'ms')} after spawn; kernel spawn to ready ${show(s.kernelMs, 'ms')}`,
    `  - unpacked size:  ${show(mib(m.size?.bytes), 'MiB')} in ${show(m.size?.files, 'files')}`,
    `  - idle memory:    ${m.idleMs > 0 ? `${show(mib(m.memory?.totalBytes), 'MiB')} in ${show(m.memory?.processes, 'processes')}, kernel ${show(mib(m.memory?.kernelBytes), 'MiB')}, after ${m.idleMs} ms idle${m.memoryReason ? ` (${m.memoryReason})` : ''}` : 'not measured (no --idle-ms)'}`,
  ];
}
