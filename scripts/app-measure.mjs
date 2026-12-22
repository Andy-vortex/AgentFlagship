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

function readResident(pids, platform) {
  const options = { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'], windowsHide: true, timeout: 10_000 };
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
  if (platform === 'darwin') return parsePidRss(execFileSync('ps', ['-axo', 'pid=,rss='], options), 1024);
  if (platform === 'win32') {
    const script = `Get-Process -Id ${pids.join(',')} -ErrorAction SilentlyContinue | ForEach-Object { "$($_.Id) $($_.WorkingSet64)" }`;
    return parsePidRss(execFileSync('powershell', ['-NoProfile', '-NonInteractive', '-Command', script], options), 1);
  }
  return new Map();
}

/**
 * Resident memory of the desktop app: `kernelPids` apart from every other process of the tree.
 * The sum counts pages shared between processes once per process. Null when a process is missing.
 */
export function treeMemory(pids, kernelPids, platform = process.platform, read = readResident) {
  try {
    const wanted = [...new Set(pids)].filter((pid) => Number.isInteger(pid) && pid > 0);
    const bytes = read(wanted, platform);
    if (wanted.length === 0 || wanted.some((pid) => !bytes.has(pid))) return null;
    const sum = (list) => list.reduce((total, pid) => total + bytes.get(pid), 0);
    const kernel = wanted.filter((pid) => kernelPids.includes(pid));
    return { processes: wanted.length, totalBytes: sum(wanted), kernelBytes: sum(kernel) };
  } catch {
    return null;
  }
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
    `  - idle memory:    ${m.idleMs > 0 ? `${show(mib(m.memory?.totalBytes), 'MiB')} in ${show(m.memory?.processes, 'processes')}, kernel ${show(mib(m.memory?.kernelBytes), 'MiB')}, after ${m.idleMs} ms idle` : 'not measured (no --idle-ms)'}`,
  ];
}
