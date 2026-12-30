// End-to-end smoke test for the unpacked Electron desktop app (Windows / macOS / Linux).
// Launches the packaged app in a completely isolated environment (temporary HOME / USERPROFILE /
// APPDATA / LOCALAPPDATA / XDG_* / --user-data-dir, narrowed PATH), observes it over Chrome
// DevTools Protocol (--remote-debugging-port=0, no product-code backdoors, no --no-sandbox),
// verifies the four startup/shutdown invariants and that the kernel it started is the package's own,
// and writes sanitized diagnostics on failure.
//
// CLI usage:
//   node scripts/verify-packaged-app.mjs <unpacked-dir> [--log-dir <dir>] [--timeout-ms <ms>] [--idle-ms <ms>]
// --idle-ms leaves the started app alone that long before its memory is read and it is closed; the
// time limit grows by exactly that much. Measurements are printed only, they never fail the check.
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { directorySize, kernelStartMs, measurementLines, pageDocumentLine, treeMemory } from './app-measure.mjs';
import { kernelFileLine, locateKernel, outsideMessage, plainExecutablePath, unknownMessage } from './kernel-in-package.mjs';

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const DEFAULT_TOTAL_TIMEOUT_MS = 120_000;
const DEFAULT_DEVTOOLS_TIMEOUT_MS = 45_000;
const DEFAULT_PAGE_TIMEOUT_MS = 45_000;
const DEFAULT_UI_TIMEOUT_MS = 45_000;
const DEFAULT_STOP_TIMEOUT_MS = 20_000;
const DEFAULT_CDP_CALL_TIMEOUT_MS = 10_000;

const ISOLATED_LOG_FILES = ['desktop-main.log', 'desktop-kernel.log', 'kernel.log'];
const MAX_DIAG_LOG_LINES = 40;
const MAX_DIAG_LOG_LINE_CHARS = 400;
const LINE_TRUNCATION_SUFFIX = '...(已截断)';

const APP_URL_PATTERN = /^http:\/\/127\.0\.0\.1:(\d+)\/?$/;
const DEVTOOLS_STDERR_PATTERN = /DevTools listening on (ws:\/\/(?:127\.0\.0\.1|localhost|\[::1\]):(\d+)(\/devtools\/browser\/\S+))/i;

const LINUX_EXCLUDED_FILES = new Set([
  'chrome-sandbox',
  'chrome_crashpad_handler',
  'libegl.so',
  'libglesv2.so',
  'libffmpeg.so',
  'libvk_swiftshader.so',
  'libvulkan.so.1',
]);

const WINDOWS_EXCLUDED_EXES = new Set([
  'uninstall.exe',
  'squirrel.exe',
  'elevate.exe',
  'update.exe',
]);

export function kernelBinaryName(platform = process.platform) {
  return platform === 'win32' ? 'agentflagship-kernel.exe' : 'agentflagship-kernel';
}

function isElfFile(filePath) {
  let fd;
  try {
    fd = fs.openSync(filePath, 'r');
    const header = Buffer.alloc(4);
    if (fs.readSync(fd, header, 0, 4, 0) < 4) return false;
    return header[0] === 0x7f && header[1] === 0x45 && header[2] === 0x4c && header[3] === 0x46;
  } catch {
    return false;
  } finally {
    if (fd !== undefined) {
      try {
        fs.closeSync(fd);
      } catch {
        // ignore
      }
    }
  }
}

/**
 * Resolve the packaged Electron executable path inside an electron-builder unpacked directory
 * (e.g. `linux-unpacked`, `win-unpacked`, `mac`, `mac-arm64`, or `AgentFlagship.app`).
 */
export function resolvePackagedAppExecutable(targetDir, options = {}) {
  if (!targetDir || typeof targetDir !== 'string') {
    throw new Error('缺少 unpacked 目录参数');
  }
  const platform = options.platform ?? process.platform;
  const abs = path.resolve(targetDir);
  if (!fs.existsSync(abs) || !fs.statSync(abs).isDirectory()) {
    throw new Error(`目标目录不存在或不是目录: ${abs}`);
  }

  if (platform === 'win32') {
    const preferred = path.join(abs, 'AgentFlagship.exe');
    if (fs.existsSync(preferred) && fs.statSync(preferred).isFile()) {
      return { executable: preferred, appRoot: abs, platform, resolution: 'preferred' };
    }
    const entries = fs.readdirSync(abs, { withFileTypes: true })
      .filter((e) => e.isFile() && e.name.toLowerCase().endsWith('.exe'))
      .filter((e) => !WINDOWS_EXCLUDED_EXES.has(e.name.toLowerCase()) && !e.name.toLowerCase().startsWith('uninstall'))
      .map((e) => path.join(abs, e.name))
      .sort();
    if (entries.length === 1) {
      return { executable: entries[0], appRoot: abs, platform, resolution: 'fallback' };
    }
    throw new Error(`未在 Windows 解包目录中找到主程序 AgentFlagship.exe: ${abs}`);
  }

  if (platform === 'darwin') {
    const appBundles = [];
    if (abs.endsWith('.app')) {
      appBundles.push(abs);
    } else {
      const preferredBundle = path.join(abs, 'AgentFlagship.app');
      if (fs.existsSync(preferredBundle) && fs.statSync(preferredBundle).isDirectory()) {
        appBundles.push(preferredBundle);
      } else {
        for (const entry of fs.readdirSync(abs, { withFileTypes: true })) {
          if (entry.isDirectory() && entry.name.endsWith('.app')) {
            appBundles.push(path.join(abs, entry.name));
          }
        }
      }
    }
    for (const bundle of appBundles) {
      const macosDir = path.join(bundle, 'Contents', 'MacOS');
      if (!fs.existsSync(macosDir) || !fs.statSync(macosDir).isDirectory()) continue;
      const preferred = path.join(macosDir, 'AgentFlagship');
      if (fs.existsSync(preferred) && fs.statSync(preferred).isFile()) {
        return { executable: preferred, appRoot: bundle, platform, resolution: 'preferred' };
      }
      const files = fs.readdirSync(macosDir, { withFileTypes: true })
        .filter((e) => e.isFile())
        .map((e) => path.join(macosDir, e.name))
        .sort();
      if (files.length === 1) {
        return { executable: files[0], appRoot: bundle, platform, resolution: 'fallback' };
      }
    }
    throw new Error(`未在 macOS 解包目录中找到 .app/Contents/MacOS 主程序: ${abs}`);
  }

  // Linux unpacked directory: prefer `agentflagship` (configured via build.linux.executableName),
  // with ELF fallback if packaging metadata changes.
  const linuxCandidates = ['agentflagship'];
  for (const name of linuxCandidates) {
    const candidate = path.join(abs, name);
    if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) {
      return { executable: candidate, appRoot: abs, platform, resolution: 'preferred' };
    }
  }
  const fallback = fs.readdirSync(abs, { withFileTypes: true })
    .filter((e) => e.isFile())
    .filter((e) => !LINUX_EXCLUDED_FILES.has(e.name.toLowerCase()))
    .filter((e) => !/\.(so(\.\d+)*|node|bin|pak|dat|json|txt|html|asar|yml|yaml|png|svg)$/i.test(e.name))
    .map((e) => path.join(abs, e.name))
    .filter((full) => {
      if (isElfFile(full)) return true;
      try {
        return (fs.statSync(full).mode & 0o111) !== 0;
      } catch {
        return false;
      }
    })
    .sort();
  if (fallback.length === 1) {
    return { executable: fallback[0], appRoot: abs, platform, resolution: 'fallback' };
  }
  throw new Error(`未在 Linux 解包目录中找到主程序可执行文件: ${abs}（首选: ${linuxCandidates.join(', ')}）`);
}

/**
 * Create isolated environment variables for launching the packaged Electron app.
 * Never inherits arbitrary user/CI secrets or overrides (AF_DESKTOP_KERNEL, AF_KERNEL_BIN,
 * ELECTRON_RUN_AS_NODE, proxy vars). Narrows PATH to system essentials.
 */
export function buildIsolatedAppEnv(dirs, options = {}) {
  const platform = options.platform ?? process.platform;
  const hostEnv = options.hostEnv ?? process.env;

  const homeDir = dirs.homeDir;
  const tmpDir = dirs.tmpDir;

  if (platform === 'win32') {
    const systemRoot = hostEnv.SystemRoot || hostEnv.WINDIR || 'C:\\Windows';
    const narrowPath = [
      path.win32.join(systemRoot, 'System32'),
      systemRoot,
      path.win32.join(systemRoot, 'System32', 'Wbem'),
      path.win32.join(systemRoot, 'System32', 'WindowsPowerShell', 'v1.0'),
    ].join(';');

    const env = {
      SystemRoot: systemRoot,
      WINDIR: systemRoot,
      COMSPEC: hostEnv.COMSPEC || path.win32.join(systemRoot, 'System32', 'cmd.exe'),
      SYSTEMDRIVE: hostEnv.SYSTEMDRIVE || systemRoot.slice(0, 2),
      OS: hostEnv.OS || 'Windows_NT',
      PATHEXT: hostEnv.PATHEXT || '.COM;.EXE;.BAT;.CMD',
      PROCESSOR_ARCHITECTURE: hostEnv.PROCESSOR_ARCHITECTURE || 'AMD64',
      NUMBER_OF_PROCESSORS: hostEnv.NUMBER_OF_PROCESSORS || '4',
      PATH: narrowPath,
      HOME: homeDir,
      USERPROFILE: homeDir,
      APPDATA: dirs.appDataDir,
      LOCALAPPDATA: dirs.localAppDataDir,
      TEMP: tmpDir,
      TMP: tmpDir,
      LANG: 'en_US.UTF-8',
      NO_PROXY: '127.0.0.1,localhost',
      GIT_CONFIG_NOSYSTEM: '1',
    };
    return env;
  }

  const env = {
    PATH: '/usr/bin:/bin:/usr/sbin:/sbin',
    HOME: homeDir,
    TMPDIR: tmpDir,
    TEMP: tmpDir,
    TMP: tmpDir,
    LANG: 'en_US.UTF-8',
    USER: hostEnv.USER || 'smoke',
    LOGNAME: hostEnv.LOGNAME || hostEnv.USER || 'smoke',
    SHELL: '/bin/sh',
    XDG_CONFIG_HOME: dirs.xdgConfigDir,
    XDG_DATA_HOME: dirs.xdgDataDir,
    XDG_CACHE_HOME: dirs.xdgCacheDir,
    XDG_STATE_HOME: dirs.xdgStateDir,
    XDG_RUNTIME_DIR: dirs.xdgRuntimeDir,
    NO_PROXY: '127.0.0.1,localhost',
    GIT_CONFIG_NOSYSTEM: '1',
  };

  if (platform === 'linux') {
    for (const key of ['DISPLAY', 'XAUTHORITY', 'DBUS_SESSION_BUS_ADDRESS']) {
      if (hostEnv[key]) env[key] = hostEnv[key];
    }
  }

  return env;
}

/**
 * Parse Chromium/Electron `DevToolsActivePort` file contents (line 1: port, line 2: ws path).
 */
export function parseDevToolsActivePort(content) {
  if (typeof content !== 'string') return null;
  const lines = content.split(/\r?\n/).map((line) => line.trim()).filter(Boolean);
  if (lines.length < 2) return null;
  const port = Number(lines[0]);
  const wsPath = lines[1];
  if (!Number.isInteger(port) || port <= 0 || port > 65535) return null;
  if (!wsPath.startsWith('/devtools/')) return null;
  return {
    port,
    wsPath,
    wsUrl: `ws://127.0.0.1:${port}${wsPath}`,
  };
}

/**
 * Parse Chromium/Electron stderr line:
 * `DevTools listening on ws://127.0.0.1:<port>/devtools/browser/<guid>`
 */
export function parseDevToolsStderrLine(text) {
  if (typeof text !== 'string') return null;
  const match = DEVTOOLS_STDERR_PATTERN.exec(text);
  if (!match) return null;
  const port = Number(match[2]);
  const wsPath = match[3];
  if (!Number.isInteger(port) || port <= 0 || port > 65535) return null;
  return {
    port,
    wsPath,
    wsUrl: `ws://127.0.0.1:${port}${wsPath}`,
  };
}

/**
 * Redact tokens, Bearer credentials, Authorization headers, and query-string tokens from logs
 * before printing or uploading as CI artifacts.
 */
export function sanitizeLogText(text, extraSecrets = []) {
  if (typeof text !== 'string' || text.length === 0) return '';
  let out = text;

  for (const secret of extraSecrets) {
    if (typeof secret === 'string' && secret.length >= 8) {
      out = out.split(secret).join('[REDACTED]');
    }
  }

  // Authorization header lines / key-value pairs
  out = out.replace(/(\bauthorization\s*[:=]\s*)(?:bearer\s+)?([^\r\n"',}\]]+)/gi, '$1[REDACTED]');
  // Standalone Bearer tokens
  out = out.replace(/(\bBearer\s+)[A-Za-z0-9._~+/=-]{8,}/g, '$1[REDACTED]');
  // JSON string fields carrying tokens or authorization values
  out = out.replace(
    /("(?:token|access_token|accessToken|session_token|sessionToken|authorization|api_key|apiKey)"\s*:\s*")([^"]*)(")/gi,
    '$1[REDACTED]$3',
  );
  // URL query parameters or key=value pairs carrying tokens
  out = out.replace(
    /([?&](?:token|access_token|session_token|auth)=)[^&\s"'<>]+/gi,
    '$1[REDACTED]',
  );
  // Plain key=value or key: value token patterns
  out = out.replace(
    /(\b(?:session_token|access_token|kernel_token|auth_token)\s*[:=]\s*)[A-Za-z0-9._~+/=-]{8,}/gi,
    '$1[REDACTED]',
  );

  return out;
}

const DESKTOP_KERNEL_STOP_PATTERN =
  /^\[([^\]]+)\]\s+\[pid:(\d+)\]\s+\[(INFO|WARN|ERROR)\]\s+\[STOP\]\s+内核已停止（(exited|sigterm|killed)，(\d+)\s*ms，code=([^,]+),\s*signal=([^）]+)）$/;

/**
 * Parse `[STOP]` records written to `desktop-kernel.log` by `KernelLauncher.stop()`
 * (`packages/desktop/src/kernel-launch.ts` + `logger.ts`).
 */
export function parseDesktopKernelStopRecords(content) {
  if (typeof content !== 'string' || content.length === 0) return [];
  const lines = content.split(/\r?\n/);
  const records = [];
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    const match = DESKTOP_KERNEL_STOP_PATTERN.exec(line);
    if (!match) continue;
    const rawCode = match[6].trim();
    const rawSignal = match[7].trim();
    const code = rawCode === 'null' ? null : Number(rawCode);
    const signal = rawSignal === 'null' ? null : rawSignal;
    let kernelPid = null;
    const nextLine = (lines[i + 1] ?? '').trim();
    if (nextLine.startsWith('{') && nextLine.endsWith('}')) {
      try {
        const detail = JSON.parse(nextLine);
        if (Number.isInteger(detail?.pid)) kernelPid = detail.pid;
      } catch {
        // Ignore non-JSON detail lines.
      }
    }
    records.push({
      timestamp: match[1],
      appPid: Number(match[2]),
      level: match[3],
      how: match[4],
      elapsedMs: Number(match[5]),
      code: Number.isNaN(code) ? null : code,
      signal,
      kernelPid,
      raw: line,
    });
  }
  return records;
}

/**
 * Assert that `desktop-kernel.log` contains a `[STOP]` record proving the desktop main process
 * ran `before-quit -> kernelManager.stop()` and the Rust kernel exited cleanly on its own.
 */
export function assertDesktopKernelStopLog(content, options = {}) {
  const records = parseDesktopKernelStopRecords(content);
  if (records.length === 0) {
    throw new Error(
      'desktop-kernel.log 中未找到 [STOP] 记录（应用未走 before-quit -> kernelManager.stop() 正常退出链路，可能被直接结束）',
    );
  }
  const appPid = options.appPid;
  const matching = Number.isInteger(appPid)
    ? records.filter((r) => r.appPid === appPid)
    : records;
  if (matching.length === 0) {
    const foundPids = [...new Set(records.map((r) => r.appPid))].join(', ');
    throw new Error(
      `desktop-kernel.log 中的 [STOP] 记录不属于本次主进程（期望 pid=${appPid}，实际记录 pid=${foundPids}）`,
    );
  }
  const record = matching[matching.length - 1];
  if (record.how === 'killed') {
    throw new Error(
      `desktop-kernel.log 的 [STOP] 记录表明内核超时被强杀（how=killed, elapsedMs=${record.elapsedMs}, code=${record.code}, signal=${record.signal}），未自行正常退出`,
    );
  }
  if (record.how !== 'exited') {
    throw new Error(
      `desktop-kernel.log 的 [STOP] 记录表明内核未在关闭 stdin 后自行退出（how=${record.how}, elapsedMs=${record.elapsedMs}, code=${record.code}, signal=${record.signal}）`,
    );
  }
  if (record.code !== 0 || record.signal !== null) {
    throw new Error(
      `desktop-kernel.log 的 [STOP] 记录退出码异常（how=${record.how}, code=${record.code}, signal=${record.signal}, elapsedMs=${record.elapsedMs}），期望 code=0 且 signal=null`,
    );
  }
  const kernelPids = options.kernelPids;
  if (Array.isArray(kernelPids) && kernelPids.length > 0 && record.kernelPid !== null && !kernelPids.includes(record.kernelPid)) {
    throw new Error(
      `desktop-kernel.log 的 [STOP] 记录内核 PID 不匹配（记录 pid=${record.kernelPid}，本次追踪到的内核 PID=${kernelPids.join(', ')}）`,
    );
  }
  return {
    ...record,
    summary: `self-exit (exited) code=${record.code} signal=${record.signal ?? 'null'} in ${record.elapsedMs} ms`,
  };
}

/**
 * Assert that `kernel.log` contains the Rust kernel's graceful shutdown entry
 * (`crates/kernel/src/main.rs`: `logging::info("KERNEL", "内核正在退出", json!({ "reason": ... }))`)
 * triggered by stdin EOF (`StdinClosed`) with no fatal panic entry.
 */
export function assertKernelShutdownLog(content, options = {}) {
  if (typeof content !== 'string' || content.trim().length === 0) {
    throw new Error('kernel.log 为空，未找到内核正常收尾记录（component="KERNEL", message="内核正在退出"）');
  }
  const entries = [];
  for (const rawLine of content.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line.startsWith('{')) continue;
    try {
      entries.push(JSON.parse(line));
    } catch {
      // Ignore malformed/partial lines.
    }
  }
  const fatalEntry = entries.find(
    (e) => e?.level === 'ERROR' && e?.component === 'KERNEL' && e?.message === '内核内部错误，正在退出',
  );
  if (fatalEntry) {
    throw new Error(`kernel.log 中出现内核致命错误退出记录: ${sanitizeLogText(JSON.stringify(fatalEntry))}`);
  }
  const shutdownEntries = entries.filter(
    (e) => e?.level === 'INFO' && e?.component === 'KERNEL' && e?.message === '内核正在退出',
  );
  if (shutdownEntries.length === 0) {
    throw new Error('kernel.log 中未找到内核正常收尾记录（component="KERNEL", message="内核正在退出"）');
  }
  const kernelPids = options.kernelPids;
  const matching = Array.isArray(kernelPids) && kernelPids.length > 0
    ? shutdownEntries.filter((e) => kernelPids.includes(e.pid))
    : shutdownEntries;
  if (matching.length === 0) {
    const foundPids = [...new Set(shutdownEntries.map((e) => e.pid))].join(', ');
    throw new Error(
      `kernel.log 中的退出记录不属于本次内核进程（期望 pid=${kernelPids.join(', ')}，实际记录 pid=${foundPids}）`,
    );
  }
  const entry = matching[matching.length - 1];
  const reason = entry?.fields?.reason ?? null;
  if (reason !== 'StdinClosed') {
    throw new Error(
      `kernel.log 的正常收尾记录原因异常（reason=${String(reason)}，期望 StdinClosed）`,
    );
  }
  return {
    pid: entry.pid ?? null,
    time: entry.time ?? null,
    reason,
    summary: `reason=${reason} pid=${entry.pid ?? 'unknown'}`,
  };
}

export function isProcessAlive(pid) {
  if (typeof pid !== 'number' || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return error?.code === 'EPERM';
  }
}

/**
 * Walk a process snapshot (`{ pid, ppid, name, command }[]`) and return all descendants of `rootPid`.
 */
export function findDescendantProcesses(rootPid, processList) {
  if (!Number.isInteger(rootPid) || rootPid <= 0 || !Array.isArray(processList)) return [];
  const byParent = new Map();
  for (const proc of processList) {
    if (!proc || !Number.isInteger(proc.pid) || !Number.isInteger(proc.ppid)) continue;
    let list = byParent.get(proc.ppid);
    if (!list) {
      list = [];
      byParent.set(proc.ppid, list);
    }
    list.push(proc);
  }
  const descendants = [];
  const visited = new Set([rootPid]);
  const queue = [rootPid];
  while (queue.length > 0) {
    const current = queue.shift();
    const children = byParent.get(current) ?? [];
    for (const child of children) {
      if (visited.has(child.pid)) continue;
      visited.add(child.pid);
      descendants.push(child);
      queue.push(child.pid);
    }
  }
  return descendants;
}

/**
 * Determine whether a process snapshot entry corresponds to the packaged Rust kernel binary. The file
 * it runs decides when the system told it; only without that do the command line and the name count. A
 * process can rename itself, and Linux cuts the name to 15 characters, too short for the kernel's.
 * Whether that file is the package's own is asked afterwards, by `locateKernel`.
 */
export function isKernelProcessEntry(entry, platform = process.platform) {
  if (!entry) return false;
  const expected = kernelBinaryName(platform).toLowerCase();
  const file = plainExecutablePath(entry.executablePath, platform);
  if (file) return path.win32.basename(file).toLowerCase() === expected;
  const candidates = [entry.command, entry.name].filter(
    (v) => typeof v === 'string' && v.trim().length > 0,
  );
  for (const raw of candidates) {
    const firstToken = raw.trim().split(/\s+/)[0].replace(/^["']|["']$/g, '');
    const base = path.win32.basename(firstToken.replace(/\//g, '\\')).toLowerCase();
    if (base === expected) return true;
  }
  return false;
}

function listLinuxProcesses({ proc = fs }) {
  const result = [];
  const entries = proc.readdirSync('/proc');
  for (const name of entries) {
    if (!/^\d+$/.test(name)) continue;
    const pid = Number(name);
    try {
      const status = proc.readFileSync(`/proc/${pid}/status`, 'utf8');
      const ppidMatch = /^PPid:\s*(\d+)/m.exec(status);
      const nameMatch = /^Name:\s*(.+)$/m.exec(status);
      if (!ppidMatch) continue;
      const ppid = Number(ppidMatch[1]);
      let executablePath = '';
      let pathError;
      try {
        executablePath = proc.readlinkSync(`/proc/${pid}/exe`);
      } catch (error) {
        // Permission or race; fall back to cmdline/comm. That it ended (ENOENT, ESRCH) needs no mark.
        if (error?.code !== 'ENOENT' && error?.code !== 'ESRCH') pathError = error?.code ?? String(error);
      }
      let command = '';
      try {
        command = proc.readFileSync(`/proc/${pid}/cmdline`, 'utf8').replace(/\0+/g, ' ').trim();
      } catch {
        // ignore
      }
      result.push({
        pid,
        ppid,
        name: nameMatch ? nameMatch[1].trim() : '',
        executablePath,
        command,
        ...(pathError ? { pathError } : {}),
      });
    } catch {
      // Process may have exited mid-scan.
    }
  }
  if (result.length === 0) throw new Error('/proc 里认不出任何进程');
  return result;
}

/**
 * How long the command that lists the processes may take. It only ends a hang, it is no measure of the
 * app: on windows-2025 PowerShell usually answers in about 2 s, but has taken 8 s and once more than 10.
 */
const PROCESS_LIST_TIMEOUT_MS = { win32: 60_000, darwin: 5_000 };

/** What `command` prints; throws, saying which it was, when it cannot be run, is too slow, fails or prints nothing. */
function runProcessList(command, args, { timeoutMs, exec = execFileSync }, env = process.env) {
  let text;
  try {
    text = exec(command, args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true, timeout: timeoutMs, env });
  } catch (error) {
    if (error?.code === 'ETIMEDOUT') throw new Error(`${command} 在 ${timeoutMs} ms 内没有回答`, { cause: error });
    if (error?.code) throw new Error(`${command} 没有运行成（${error.code}）`, { cause: error });
    const said = String(error?.stderr ?? '').trim().slice(0, 500);
    throw new Error(`${command} 运行失败（code=${error?.status}, signal=${error?.signal}）: ${said || '没有错误输出'}`, { cause: error });
  }
  if (text.trim() === '') throw new Error(`${command} 的输出为空`);
  return text;
}

function listDarwinProcesses(limits) {
  // In a locale without UTF-8, ps writes other letters than ASCII as escapes (M-e...).
  const raw = runProcessList('ps', ['-axo', 'pid=,ppid=,comm='], limits, { ...process.env, LC_ALL: 'en_US.UTF-8' });
  const result = [];
  for (const line of raw.split(/\r?\n/)) {
    const match = /^\s*(\d+)\s+(\d+)\s+(.+?)\s*$/.exec(line);
    if (!match) continue;
    const pid = Number(match[1]);
    const ppid = Number(match[2]);
    const command = match[3];
    result.push({
      pid,
      ppid,
      name: path.posix.basename(command),
      executablePath: command,
      command,
    });
  }
  if (result.length === 0) throw new Error(`ps 的输出里认不出任何进程: ${JSON.stringify(raw.slice(0, 200))}`);
  return result;
}

function listWindowsProcesses(limits) {
  // PowerShell 5.1 writes in the console's code page, which is hardly ever UTF-8, unless told otherwise.
  const script =
    '[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false; ' +
    'Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,Name,ExecutablePath | ConvertTo-Json -Compress';
  const raw = runProcessList('powershell', ['-NoProfile', '-NonInteractive', '-Command', script], limits);
  let parsed;
  try {
    parsed = JSON.parse(raw);
  } catch (error) {
    throw new Error(`powershell 的输出不是 JSON: ${JSON.stringify(raw.slice(0, 200))}`, { cause: error });
  }
  const items = Array.isArray(parsed) ? parsed : [parsed];
  const result = items
    .filter((item) => item && Number.isInteger(item.ProcessId) && Number.isInteger(item.ParentProcessId))
    .map((item) => ({
      pid: item.ProcessId,
      ppid: item.ParentProcessId,
      name: String(item.Name ?? ''),
      executablePath: String(item.ExecutablePath ?? ''),
      command: String(item.ExecutablePath ?? item.Name ?? ''),
    }));
  if (result.length === 0) throw new Error(`powershell 的输出里认不出任何进程: ${JSON.stringify(raw.slice(0, 200))}`);
  return result;
}

/**
 * Every process of this machine. Throws with the reason when they cannot be read: an empty list would
 * say that a process is not there, which nobody has looked at. `limits.timeoutMs` is how long the
 * command may take (Linux reads /proc and runs none); `limits.exec` stands in for it in tests,
 * and `limits.proc` for the `fs` that reads /proc.
 */
export function listSystemProcesses(platform = process.platform, limits = {}) {
  const asked = { ...limits, timeoutMs: limits.timeoutMs ?? PROCESS_LIST_TIMEOUT_MS[platform] };
  if (platform === 'linux') return listLinuxProcesses(asked);
  if (platform === 'darwin') return listDarwinProcesses(asked);
  if (platform === 'win32') return listWindowsProcesses(asked);
  throw new Error(`不会读 ${platform} 的进程列表`);
}

/**
 * Terminate ONLY the process tree rooted at `rootPid` (never searches by process name).
 */
export function killProcessTree(rootPid, options = {}) {
  if (!Number.isInteger(rootPid) || rootPid <= 0) return;
  const platform = options.platform ?? process.platform;
  const listProcesses = options.listProcesses ?? listSystemProcesses;

  if (platform === 'win32') {
    try {
      execFileSync('taskkill', ['/PID', String(rootPid), '/T', '/F'], {
        stdio: 'ignore',
        windowsHide: true,
        timeout: 10_000,
      });
    } catch {
      // Fallback to direct kill if taskkill failed or process already exited.
    }
    try {
      process.kill(rootPid, 'SIGKILL');
    } catch {
      // Already exited.
    }
    return;
  }

  let snapshot = [];
  try {
    snapshot = listProcesses(platform);
  } catch (error) {
    // This is cleaning up: end at least the root, and keep the error that led here.
    console.error(`[verify-packaged-app] 收尾时读不到进程列表，只结束 PID=${rootPid}，它的后代进程可能还在: ${error.message}`);
  }
  const descendants = findDescendantProcesses(rootPid, snapshot);
  // Kill descendants in reverse BFS order (leaves first), then root.
  for (const proc of descendants.reverse()) {
    try {
      process.kill(proc.pid, 'SIGKILL');
    } catch {
      // Already exited.
    }
  }
  try {
    process.kill(rootPid, 'SIGKILL');
  } catch {
    // Already exited.
  }
}

/** Minimal Chrome DevTools Protocol client over Node's built-in WebSocket. */
class CdpClient {
  constructor(url) {
    this.ws = new WebSocket(url);
    this.nextId = 1;
    this.pending = new Map();
    this.closed = false;
    this.ws.addEventListener('message', (event) => {
      let msg;
      try {
        msg = JSON.parse(String(event.data));
      } catch {
        return;
      }
      if (msg.id && this.pending.has(msg.id)) {
        const entry = this.pending.get(msg.id);
        this.pending.delete(msg.id);
        clearTimeout(entry.timer);
        if (msg.error) entry.reject(new Error(msg.error.message || JSON.stringify(msg.error)));
        else entry.resolve(msg.result);
      }
    });
    this.ws.addEventListener('close', () => {
      this.closed = true;
      for (const [, entry] of this.pending) {
        clearTimeout(entry.timer);
        entry.reject(new Error('DevTools WebSocket 已关闭'));
      }
      this.pending.clear();
    });
  }

  open(timeoutMs = 10_000) {
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`连接 DevTools WebSocket 超时（${timeoutMs} ms）`)), timeoutMs);
      this.ws.addEventListener('open', () => {
        clearTimeout(timer);
        resolve();
      }, { once: true });
      this.ws.addEventListener('error', () => {
        clearTimeout(timer);
        reject(new Error('DevTools WebSocket 连接失败'));
      }, { once: true });
    });
  }

  send(method, params = {}, sessionId = undefined, timeoutMs = DEFAULT_CDP_CALL_TIMEOUT_MS) {
    if (this.closed) return Promise.reject(new Error(`DevTools WebSocket 已关闭，无法发送 ${method}`));
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`CDP 调用 ${method} 超时（${timeoutMs} ms）`));
      }, timeoutMs);
      this.pending.set(id, { resolve, reject, timer });
      try {
        this.ws.send(JSON.stringify({ id, method, params, ...(sessionId ? { sessionId } : {}) }));
      } catch (err) {
        clearTimeout(timer);
        this.pending.delete(id);
        reject(err);
      }
    });
  }

  close() {
    try {
      this.ws.close();
    } catch {
      // ignore
    }
  }
}

async function removeTree(dir) {
  for (let i = 1; i <= 8; i++) {
    try {
      fs.rmSync(dir, { recursive: true, force: true });
      return;
    } catch {
      if (i === 8) return;
      await sleep(200 * i);
    }
  }
}

function writeSanitizedLogFile(destPath, content) {
  try {
    fs.writeFileSync(destPath, sanitizeLogText(content), 'utf8');
  } catch {
    // Best-effort diagnostics collection.
  }
}

function copySanitizedLogIfExists(srcPath, destPath) {
  if (!fs.existsSync(srcPath)) return false;
  try {
    const raw = fs.readFileSync(srcPath, 'utf8');
    writeSanitizedLogFile(destPath, raw);
    return true;
  } catch {
    return false;
  }
}

function truncateDiagnosticLine(line) {
  if (line.length <= MAX_DIAG_LOG_LINE_CHARS) return line;
  return `${line.slice(0, MAX_DIAG_LOG_LINE_CHARS - LINE_TRUNCATION_SUFFIX.length)}${LINE_TRUNCATION_SUFFIX}`;
}

function readIsolatedLogTail(filePath) {
  try {
    const raw = fs.readFileSync(filePath, 'utf8');
    if (raw.length === 0) {
      return { status: 'ok', lines: [], truncatedLines: false };
    }
    const normalized = raw.endsWith('\r\n') ? raw.slice(0, -2) : raw.endsWith('\n') ? raw.slice(0, -1) : raw;
    const allLines = normalized.split(/\r?\n/);
    const truncatedLines = allLines.length > MAX_DIAG_LOG_LINES;
    const tail = allLines.slice(-MAX_DIAG_LOG_LINES).map((line) => truncateDiagnosticLine(sanitizeLogText(line)));
    return { status: 'ok', lines: tail, truncatedLines };
  } catch (err) {
    if (err?.code === 'ENOENT') {
      return { status: 'missing', reason: '没有这个文件', lines: [] };
    }
    const detail = sanitizeLogText(err instanceof Error ? err.message : String(err));
    return { status: 'error', reason: `读取失败: ${detail}`, lines: [] };
  }
}

/**
 * Run the full packaged Electron app smoke verification.
 */
export async function verifyPackagedApp(targetDir, options = {}) {
  const platform = options.platform ?? process.platform;
  const totalTimeoutMs = options.totalTimeoutMs ?? DEFAULT_TOTAL_TIMEOUT_MS;
  const devToolsTimeoutMs = options.devToolsTimeoutMs ?? DEFAULT_DEVTOOLS_TIMEOUT_MS;
  const pageTimeoutMs = options.pageTimeoutMs ?? DEFAULT_PAGE_TIMEOUT_MS;
  const uiTimeoutMs = options.uiTimeoutMs ?? DEFAULT_UI_TIMEOUT_MS;
  const stopTimeoutMs = options.stopTimeoutMs ?? DEFAULT_STOP_TIMEOUT_MS;
  const idleMs = options.idleMs ?? 0;
  const readMemory = options.readMemory ?? treeMemory;
  const logDir = options.logDir ? path.resolve(options.logDir) : null;
  const listProcesses = options.listProcesses ?? listSystemProcesses;
  const processListTimeoutMs = options.processListTimeoutMs ?? PROCESS_LIST_TIMEOUT_MS[platform] ?? Infinity;
  const createCdp = options.createCdp ?? ((url) => new CdpClient(url));
  const realpath = options.realpath;
  const sendSignal = options.sendSignal ?? ((pid, signal) => process.kill(pid, signal));

  // The clock every limit below is measured by; tests hold it still until what they wait for has happened.
  const now = options.now ?? Date.now;
  const startedAt = now();
  const overallDeadline = startedAt + totalTimeoutMs + idleMs;
  const remainingMs = () => Math.max(0, overallDeadline - now());
  // Never 0, which would mean no limit.
  const readProcesses = () => listProcesses(platform, { timeoutMs: Math.max(1, Math.floor(Math.min(processListTimeoutMs, remainingMs()))) });

  let currentStep = 'resolve-executable';
  const resolved = options.spawnPlan
    ? { executable: targetDir ?? '<custom>', appRoot: targetDir ?? '<custom>', platform, resolution: 'custom' }
    : resolvePackagedAppExecutable(targetDir, { platform });

  currentStep = 'prepare-isolated-env';
  const tempRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'af-app-smoke-'));
  const dirs = {
    homeDir: path.join(tempRoot, 'home'),
    appDataDir: path.join(tempRoot, 'appdata'),
    localAppDataDir: path.join(tempRoot, 'localappdata'),
    xdgConfigDir: path.join(tempRoot, 'xdg-config'),
    xdgDataDir: path.join(tempRoot, 'xdg-data'),
    xdgCacheDir: path.join(tempRoot, 'xdg-cache'),
    xdgStateDir: path.join(tempRoot, 'xdg-state'),
    xdgRuntimeDir: path.join(tempRoot, 'xdg-runtime'),
    userDataDir: path.join(tempRoot, 'user-data'),
    tmpDir: path.join(tempRoot, 'tmp'),
  };
  for (const dir of Object.values(dirs)) {
    fs.mkdirSync(dir, { recursive: true });
  }
  const isolatedDataDir = path.join(dirs.homeDir, '.agenthub');
  const isolatedLogsDir = path.join(isolatedDataDir, 'logs');
  if (platform !== 'win32') {
    try {
      fs.chmodSync(dirs.xdgRuntimeDir, 0o700);
    } catch {
      // ignore
    }
  }

  const env = buildIsolatedAppEnv(dirs, { platform, hostEnv: options.hostEnv });
  const defaultArgs = [
    '--remote-debugging-port=0',
    `--user-data-dir=${dirs.userDataDir}`,
  ];
  const launch = options.spawnPlan
    ? options.spawnPlan({ resolved, dirs, args: defaultArgs, env })
    : { command: resolved.executable, args: defaultArgs, env, cwd: path.dirname(resolved.executable) };

  const outputLines = [];
  let devToolsFromStderr = null;
  const lineBuffers = { stdout: '', stderr: '' };
  const recordLine = (tag, line) => {
    const trimmed = line.trimEnd();
    if (!trimmed) return;
    if (tag === 'stderr' && !devToolsFromStderr) {
      const parsed = parseDevToolsStderrLine(trimmed);
      if (parsed) devToolsFromStderr = parsed;
    }
    outputLines.push(`[${tag}] ${sanitizeLogText(trimmed)}`);
    if (outputLines.length > 200) outputLines.shift();
  };
  const appendOutput = (tag, chunk) => {
    const combined = lineBuffers[tag] + String(chunk);
    const parts = combined.split(/\r?\n/);
    lineBuffers[tag] = parts.pop() ?? '';
    for (const part of parts) {
      recordLine(tag, part);
    }
  };
  const flushOutput = () => {
    for (const tag of ['stdout', 'stderr']) {
      if (lineBuffers[tag]) {
        recordLine(tag, lineBuffers[tag]);
        lineBuffers[tag] = '';
      }
    }
  };
  const tailText = () => {
    flushOutput();
    return outputLines.length > 0 ? `\n--- app output (sanitized) ---\n${outputLines.slice(-40).join('\n')}` : '';
  };

  let appPid = null;
  let exitInfo = null;
  let spawnError = null;
  let exitedResolve;
  const exitedPromise = new Promise((resolve) => {
    exitedResolve = resolve;
  });
  let cdp = null;
  let kernelPids = [];
  let kernels = [];
  let pageUrl = null;
  let kernelPort = null;
  let shutdownMethod = null;
  let stopRecord = null;
  let kernelShutdown = null;
  let failedError = null;
  let failureDiagnostics = null;
  const startup = {};
  const targetPoll = {
    okCount: 0,
    lastOkAt: null,
    lastTargets: null,
  };
  let memory = null;
  let memoryReason = null;

  const formatStageMs = (ms) => (typeof ms === 'number' ? `${ms} ms` : '没走到');

  const buildFailureDiagnostics = (failedAt) => {
    flushOutput();
    const elapsedMs = Math.max(0, failedAt - startedAt);
    const stages = {
      devToolsMs: startup.devToolsMs ?? null,
      connectMs: startup.connectMs ?? null,
      pageMs: startup.pageMs ?? null,
      documentMs: startup.documentMs ?? null,
      shellMs: startup.shellMs ?? null,
      connectedMs: startup.connectedMs ?? null,
    };
    const lastOkAgoMs = targetPoll.lastOkAt === null ? null : Math.max(0, failedAt - targetPoll.lastOkAt);
    const lastTargets = targetPoll.lastTargets ? targetPoll.lastTargets.map((t) => ({ ...t })) : null;
    const appLogs = {};
    for (const name of ISOLATED_LOG_FILES) {
      appLogs[name] = readIsolatedLogTail(path.join(isolatedLogsDir, name));
    }
    return {
      step: currentStep,
      elapsedMs,
      stages,
      targetGetTargets: {
        okCount: targetPoll.okCount,
        lastOkAgoMs,
        lastTargets,
      },
      appLogs,
      appOutputTail: outputLines.slice(-40),
    };
  };

  const formatFailureError = (err, diag) => {
    const raw = err instanceof Error ? err.message : String(err);
    const tailMarker = '\n--- app output (sanitized) ---\n';
    const markerIdx = raw.indexOf(tailMarker);
    const head = markerIdx === -1 ? raw : raw.slice(0, markerIdx);
    const existingTail = markerIdx === -1 ? '' : raw.slice(markerIdx);
    const stepHead = head.includes(`[${diag.step}]`) ? head : `步骤 [${diag.step}] ${head}`;
    const stageText = [
      `调试端口=${formatStageMs(diag.stages.devToolsMs)}`,
      `连上=${formatStageMs(diag.stages.connectMs)}`,
      `页面目标=${formatStageMs(diag.stages.pageMs)}`,
      `文档就位=${formatStageMs(diag.stages.documentMs)}`,
      `界面壳=${formatStageMs(diag.stages.shellMs)}`,
      `首屏就绪=${formatStageMs(diag.stages.connectedMs)}`,
    ].join(', ');
    const { okCount, lastOkAgoMs, lastTargets } = diag.targetGetTargets;
    const lastOkText = lastOkAgoMs === null ? '无' : `${lastOkAgoMs} ms`;
    const targetsText = lastTargets === null
      ? '无'
      : lastTargets.length === 0
        ? '[]'
        : lastTargets.map((t) => `${t.type}:${t.url}`).join(', ');
    const diagBlock = [
      '\n--- failure diagnostics ---',
      `耗时: ${diag.elapsedMs} ms（${stageText}）`,
      `Target.getTargets: 成功 ${okCount} 次，最后一次成功距失败 ${lastOkText}，最后一次目标 ${targetsText}`,
    ].join('\n');
    const logSections = ISOLATED_LOG_FILES.map((name) => {
      const entry = diag.appLogs?.[name];
      let body;
      if (!entry || entry.status === 'missing') {
        body = entry?.reason ?? '没有这个文件';
      } else if (entry.status === 'error') {
        body = entry.reason;
      } else if (entry.lines.length === 0) {
        body = '(空文件)';
      } else {
        body = entry.lines.join('\n');
      }
      return `\n--- ${name} (tail, sanitized) ---\n${body}`;
    }).join('');
    const outputTail = existingTail || tailText();
    return new Error(`${stepHead}${diagBlock}${logSections}${outputTail}`, { cause: err });
  };

  const ensureNotTimedOut = () => {
    if (now() >= overallDeadline) {
      throw new Error(`总时限超时（${totalTimeoutMs + idleMs} ms），卡在步骤 [${currentStep}]${tailText()}`);
    }
  };

  const ensureAppAlive = () => {
    if (spawnError) {
      throw new Error(`步骤 [${currentStep}] 启动打包应用失败（${spawnError.code ?? spawnError.message}）${tailText()}`);
    }
    if (exitInfo) {
      throw new Error(`步骤 [${currentStep}] 打包应用提前退出（code=${exitInfo.code}, signal=${exitInfo.signal}）${tailText()}`);
    }
  };

  try {
    currentStep = 'spawn-app';
    const spawnedAt = now();
    const child = spawn(launch.command, launch.args, {
      cwd: launch.cwd,
      env: launch.env,
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: options.windowsHide ?? true,
    });
    appPid = child.pid ?? null;

    child.stdout?.on('data', (chunk) => appendOutput('stdout', chunk));
    child.stderr?.on('data', (chunk) => appendOutput('stderr', chunk));
    child.once('error', (err) => {
      spawnError = err;
      exitedResolve({ code: null, signal: null });
    });
    child.once('exit', (code, signal) => {
      exitInfo = { code, signal };
      exitedResolve(exitInfo);
    });

    // 1. Wait for Chrome DevTools endpoint (DevToolsActivePort or stderr)
    currentStep = 'wait-devtools-port';
    const portFile = path.join(dirs.userDataDir, 'DevToolsActivePort');
    const devToolsDeadline = Math.min(overallDeadline, now() + devToolsTimeoutMs);
    let devTools = null;
    while (now() < devToolsDeadline) {
      ensureNotTimedOut();
      ensureAppAlive();
      if (devToolsFromStderr) {
        devTools = devToolsFromStderr;
        break;
      }
      if (fs.existsSync(portFile)) {
        try {
          const parsed = parseDevToolsActivePort(fs.readFileSync(portFile, 'utf8'));
          if (parsed) {
            devTools = parsed;
            break;
          }
        } catch {
          // File may still be written.
        }
      }
      await sleep(100);
    }
    if (!devTools) {
      ensureNotTimedOut();
      throw new Error(`步骤 [${currentStep}] 等待 DevTools 调试端口超时（${devToolsTimeoutMs} ms），未生成 DevToolsActivePort 且 stderr 未出现监听地址${tailText()}`);
    }

    startup.devToolsMs = now() - spawnedAt;

    currentStep = 'connect-devtools';
    cdp = createCdp(devTools.wsUrl);
    await cdp.open(Math.min(10_000, remainingMs()));
    startup.connectMs = now() - spawnedAt;

    // 2. Assertion (a): Find page target whose URL is the app's own local kernel UI
    currentStep = 'assert-page-target';
    const pageDeadline = Math.min(overallDeadline, now() + pageTimeoutMs);
    let pageTarget = null;
    while (now() < pageDeadline) {
      ensureNotTimedOut();
      ensureAppAlive();
      const { targetInfos = [] } = await cdp.send('Target.getTargets', {}, undefined, Math.min(5000, remainingMs()));
      targetPoll.okCount += 1;
      targetPoll.lastOkAt = now();
      targetPoll.lastTargets = targetInfos.map((t) => ({
        type: String(t?.type ?? ''),
        url: sanitizeLogText(typeof t?.url === 'string' ? t.url : ''),
      }));
      const found = targetInfos.find((t) => t.type === 'page' && typeof t.url === 'string' && APP_URL_PATTERN.test(t.url));
      if (found) {
        pageTarget = found;
        break;
      }
      await sleep(150);
    }
    if (!pageTarget) {
      ensureNotTimedOut();
      throw new Error(`步骤 [${currentStep}] 未发现地址为应用本机界面（http://127.0.0.1:<port>/）的 page 目标${tailText()}`);
    }
    startup.pageMs = now() - spawnedAt;
    pageUrl = pageTarget.url;
    kernelPort = Number(APP_URL_PATTERN.exec(pageUrl)?.[1] ?? 0);

    // 3. Attach to page target and check assertions (b) and (c)
    currentStep = 'attach-page-target';
    const { sessionId } = await cdp.send(
      'Target.attachToTarget',
      { targetId: pageTarget.targetId, flatten: true },
      undefined,
      Math.min(5000, remainingMs()),
    );

    // The target carries the app's address as soon as the navigation starts, but a question asked then is
    // answered only once the new document has taken the old one's place, however long that takes. So wait
    // for that first. The navigation history names the document that is in place, and the browser process
    // answers for it: a page whose own thread is stuck cannot hold this step up, it gets past here and
    // then has to answer within 5 s like any other. This wait and the root marker share one deadline.
    currentStep = 'wait-app-document';
    const rootDeadline = Math.min(overallDeadline, now() + uiTimeoutMs);
    let documentUrl = '';
    let documentReady = false;
    while (now() < rootDeadline) {
      ensureNotTimedOut();
      ensureAppAlive();
      const { entries = [], currentIndex = -1 } = await cdp
        .send('Page.getNavigationHistory', {}, sessionId, Math.min(5000, remainingMs()))
        .catch((err) => {
          // The browser's answer while the new document is just taking its place.
          if (err?.message === 'Not attached to an active page') return {};
          throw err;
        });
      documentUrl = entries[currentIndex]?.url ?? '';
      documentReady = APP_URL_PATTERN.test(documentUrl);
      if (documentReady) break;
      await sleep(50);
    }
    if (!documentReady) {
      ensureNotTimedOut();
      throw new Error(`步骤 [${currentStep}] 窗口一直没有切换到应用界面的文档（当前文档: ${JSON.stringify(sanitizeLogText(documentUrl))}）${tailText()}`);
    }
    startup.documentMs = now() - spawnedAt;

    // Assertion (b): Stable root marker [data-testid="app-shell"] + preload bridge present
    currentStep = 'assert-ui-root-marker';
    await cdp.send('Runtime.enable', {}, sessionId, Math.min(5000, remainingMs()));

    const evaluate = async (expression) => {
      const res = await cdp.send(
        'Runtime.evaluate',
        { expression, returnByValue: true, awaitPromise: true },
        sessionId,
        Math.min(5000, remainingMs()),
      );
      if (res?.exceptionDetails) {
        const desc = res.exceptionDetails.exception?.description ?? res.exceptionDetails.text ?? 'unknown page exception';
        throw new Error(`渲染进程脚本异常: ${sanitizeLogText(desc)}`);
      }
      return res?.result?.value;
    };

    let rootSnapshot = null;
    while (now() < rootDeadline) {
      ensureNotTimedOut();
      ensureAppAlive();
      rootSnapshot = await evaluate(`(() => {
        const shell = document.querySelector('[data-testid="app-shell"]');
        const bridgeReady = Boolean(window.agentOfficeDesktop && typeof window.agentOfficeDesktop.getKernelSession === 'function');
        const rootText = (document.getElementById('root')?.textContent || '').slice(0, 120);
        return { hasAppShell: Boolean(shell), bridgeReady, rootText };
      })()`);
      if (rootSnapshot?.hasAppShell && rootSnapshot?.bridgeReady) break;
      await sleep(200);
    }
    if (!rootSnapshot?.hasAppShell || !rootSnapshot?.bridgeReady) {
      ensureNotTimedOut();
      throw new Error(
        `步骤 [${currentStep}] 页面未出现 [data-testid="app-shell"] 或 preload 桥接缺失（hasAppShell=${rootSnapshot?.hasAppShell}, bridgeReady=${rootSnapshot?.bridgeReady}, rootText=${JSON.stringify(sanitizeLogText(rootSnapshot?.rootText ?? ''))}）${tailText()}`,
      );
    }

    startup.shellMs = now() - spawnedAt;

    // Assertion (c): Authenticated /api/bootstrap & WebSocket succeeded without logging token
    currentStep = 'assert-bootstrap-loaded';
    const bootstrapDeadline = Math.min(overallDeadline, now() + uiTimeoutMs);
    let uiState = null;
    while (now() < bootstrapDeadline) {
      ensureNotTimedOut();
      ensureAppAlive();
      uiState = await evaluate(`(() => {
        const shell = document.querySelector('[data-testid="app-shell"]');
        const kernelStatus = shell?.getAttribute('data-kernel-status') ?? null;
        const hasCenterColumn = Boolean(document.querySelector('[data-testid="center-cockpit-column"]'));
        const hasComposer = Boolean(document.querySelector('[data-testid="composer-textarea"]'));
        const alertEl = document.querySelector('[role="alert"]');
        const alertText = alertEl ? (alertEl.textContent || '').slice(0, 200) : null;
        return { kernelStatus, hasCenterColumn, hasComposer, alertText };
      })()`);
      if (uiState?.kernelStatus === 'connected' && uiState?.hasCenterColumn && uiState?.hasComposer) break;
      await sleep(200);
    }
    if (!(uiState?.kernelStatus === 'connected' && uiState?.hasCenterColumn && uiState?.hasComposer)) {
      ensureNotTimedOut();
      throw new Error(
        `步骤 [${currentStep}] 首屏启动数据或带令牌连接未就绪（kernelStatus=${uiState?.kernelStatus}, hasCenterColumn=${uiState?.hasCenterColumn}, hasComposer=${uiState?.hasComposer}, alert=${JSON.stringify(sanitizeLogText(uiState?.alertText ?? ''))}）${tailText()}`,
      );
    }

    startup.connectedMs = now() - spawnedAt;

    // Assertion (d): Isolated data directory and logs created
    currentStep = 'assert-isolated-data-and-logs';
    const dbPath = path.join(isolatedDataDir, 'history.db');
    if (!fs.existsSync(dbPath) || !fs.statSync(dbPath).isFile()) {
      throw new Error(`步骤 [${currentStep}] 隔离目录下未生成内核数据库: ${dbPath}${tailText()}`);
    }
    if (!fs.existsSync(isolatedLogsDir) || !fs.statSync(isolatedLogsDir).isDirectory()) {
      throw new Error(`步骤 [${currentStep}] 隔离目录下未生成日志目录: ${isolatedLogsDir}${tailText()}`);
    }
    const missingLogs = ISOLATED_LOG_FILES.filter((name) => !fs.existsSync(path.join(isolatedLogsDir, name)));
    if (missingLogs.length > 0) {
      throw new Error(`步骤 [${currentStep}] 隔离日志目录缺少预期日志文件: ${missingLogs.join(', ')}（目录: ${isolatedLogsDir}）${tailText()}`);
    }

    // Assertion (e): Kernel child process is running under appPid (parent-child tree)
    currentStep = 'assert-kernel-child-running';
    if (!appPid) {
      throw new Error(`步骤 [${currentStep}] 无法获取应用主进程 PID`);
    }
    let processes;
    try {
      processes = readProcesses();
    } catch (err) {
      throw new Error(`步骤 [${currentStep}] 读不到进程列表，无法判断内核子进程是否在运行: ${err.message}${tailText()}`, { cause: err });
    }
    const descendants = findDescendantProcesses(appPid, processes);
    kernels = descendants
      .filter((proc) => isKernelProcessEntry(proc, platform))
      .map((proc) => locateKernel(proc, { packageDir: resolved.appRoot, platform, realpath }));
    kernelPids = kernels.map((kernel) => kernel.pid);
    if (kernelPids.length === 0) {
      const summary = descendants.map((d) => `${d.pid}:${d.name}`).join(', ') || '(none)';
      throw new Error(`步骤 [${currentStep}] 在应用进程树（rootPid=${appPid}）中未找到 Rust 内核子进程（后代进程: ${summary}）${tailText()}`);
    }
    const misplaced = outsideMessage(kernels, resolved.appRoot) ?? unknownMessage(kernels, resolved.appRoot, platform);
    if (misplaced) throw new Error(`步骤 [${currentStep}] ${misplaced}${tailText()}`);

    // Measurement only: memory of the app's process tree after it was left alone for idleMs.
    if (idleMs > 0) {
      currentStep = 'idle-memory';
      const idleUntil = now() + idleMs;
      while (now() < idleUntil) {
        ensureNotTimedOut();
        ensureAppAlive();
        await sleep(Math.min(250, Math.max(1, idleUntil - now())));
      }
      try {
        const tree = [appPid, ...findDescendantProcesses(appPid, readProcesses()).map((proc) => proc.pid)];
        memory = readMemory(tree, kernelPids, platform);
      } catch (err) {
        memoryReason = err.message;
      }
    }

    // 4. Normal shutdown through the app's own `before-quit -> kernelManager.stop() -> app.exit(0)` path:
    // - Windows & Linux: close the main window via CDP `Target.closeTarget`, which triggers
    //   `window-all-closed -> app.quit() -> before-quit`.
    // - macOS: closing the last window intentionally keeps the app running (`main.ts` skips
    //   `app.quit()` on darwin), so send `SIGTERM` to the Electron main process (handled by
    //   Electron's POSIX signal handler -> `Browser::Quit()` -> `before-quit`).
    currentStep = 'shutdown-app';
    const stopStartedAt = now();
    if (platform === 'darwin') {
      shutdownMethod = 'sigterm';
      cdp.close();
      cdp = null;
      if (appPid) {
        try {
          sendSignal(appPid, 'SIGTERM');
        } catch {
          // Process may have just exited.
        }
      }
    } else {
      shutdownMethod = 'cdp-close-target';
      await Promise.race([
        cdp.send('Target.closeTarget', { targetId: pageTarget.targetId }, undefined, 5000).catch(() => {}),
        sleep(5000),
      ]);
      cdp.close();
      cdp = null;
    }

    const waitMs = Math.min(stopTimeoutMs, remainingMs());
    const stopResult = await Promise.race([
      exitedPromise,
      sleep(waitMs).then(() => ({ timedOut: true })),
    ]);

    if (stopResult.timedOut) {
      ensureNotTimedOut();
      throw new Error(`步骤 [${currentStep}] 发送正常关闭指令（${shutdownMethod}）后，应用主进程未在 ${stopTimeoutMs} ms 内退出${tailText()}`);
    }
    const stopMs = now() - stopStartedAt;
    if (stopResult.code !== 0 || stopResult.signal !== null) {
      throw new Error(`步骤 [${currentStep}] 应用主进程未以退出码 0 正常退出（method=${shutdownMethod}, code=${stopResult.code}, signal=${stopResult.signal}）${tailText()}`);
    }

    // 5. Verify recorded kernel PIDs have also exited
    currentStep = 'assert-kernel-exited';
    const goneDeadline = Math.min(overallDeadline, now() + 3000);
    while (now() < goneDeadline) {
      const alive = kernelPids.filter((pid) => isProcessAlive(pid));
      if (alive.length === 0) break;
      await sleep(50);
    }
    const lingeringKernelPids = kernelPids.filter((pid) => isProcessAlive(pid));
    if (lingeringKernelPids.length > 0) {
      throw new Error(`步骤 [${currentStep}] 应用退出后内核子进程仍存活: PID=${lingeringKernelPids.join(', ')}${tailText()}`);
    }

    // 6. Verify shutdown traces in desktop-kernel.log ([STOP]) and kernel.log ("内核正在退出")
    currentStep = 'assert-shutdown-logs';
    const desktopKernelLogPath = path.join(isolatedLogsDir, 'desktop-kernel.log');
    const kernelLogPath = path.join(isolatedLogsDir, 'kernel.log');
    const desktopKernelLogText = fs.existsSync(desktopKernelLogPath)
      ? fs.readFileSync(desktopKernelLogPath, 'utf8')
      : '';
    try {
      stopRecord = assertDesktopKernelStopLog(desktopKernelLogText, { appPid, kernelPids });
    } catch (err) {
      throw new Error(`步骤 [${currentStep}] ${err instanceof Error ? err.message : String(err)}${tailText()}`, { cause: err });
    }
    const kernelLogText = fs.existsSync(kernelLogPath)
      ? fs.readFileSync(kernelLogPath, 'utf8')
      : '';
    try {
      kernelShutdown = assertKernelShutdownLog(kernelLogText, { kernelPids });
    } catch (err) {
      throw new Error(`步骤 [${currentStep}] ${err instanceof Error ? err.message : String(err)}${tailText()}`, { cause: err });
    }

    startup.kernelMs = kernelStartMs(desktopKernelLogText, appPid);

    currentStep = 'done';
    return {
      executable: resolved.executable,
      executableResolution: resolved.resolution,
      platform,
      appPid,
      pageUrl,
      kernelPort,
      kernelPids,
      kernels,
      shutdownMethod,
      stopRecord: stopRecord.summary,
      kernelShutdown: kernelShutdown.summary,
      totalMs: now() - startedAt,
      stopMs,
      exitCode: stopResult.code,
      startup,
      size: directorySize(resolved.appRoot),
      idleMs,
      memory,
      memoryReason,
    };
  } catch (err) {
    failureDiagnostics = buildFailureDiagnostics(now());
    failedError = formatFailureError(err, failureDiagnostics);
    throw failedError;
  } finally {
    cdp?.close();
    // Kill ONLY the process tree started by this run if still alive.
    if (appPid && (exitInfo === null || isProcessAlive(appPid))) {
      killProcessTree(appPid, { platform, listProcesses });
      await Promise.race([exitedPromise, sleep(3000)]);
    }
    for (const kpid of kernelPids) {
      if (isProcessAlive(kpid)) {
        killProcessTree(kpid, { platform, listProcesses });
      }
    }

    // Collect sanitized logs if logDir is specified.
    if (logDir) {
      flushOutput();
      fs.mkdirSync(logDir, { recursive: true });
      writeSanitizedLogFile(path.join(logDir, 'app-output.log'), `${outputLines.join('\n')}\n`);
      for (const name of ISOLATED_LOG_FILES) {
        copySanitizedLogIfExists(path.join(isolatedLogsDir, name), path.join(logDir, name));
      }
      const summary = {
        ok: failedError === null,
        step: currentStep,
        platform,
        executable: resolved.executable,
        executableResolution: resolved.resolution,
        appPid,
        pageUrl,
        kernelPort,
        kernelPids,
        kernels,
        shutdownMethod,
        stopRecord: stopRecord?.summary ?? null,
        kernelShutdown: kernelShutdown?.summary ?? null,
        elapsedMs: failureDiagnostics ? failureDiagnostics.elapsedMs : now() - startedAt,
        startup,
        exitInfo,
        error: failedError ? sanitizeLogText(failedError instanceof Error ? failedError.message : String(failedError)) : null,
        ...(failureDiagnostics ? { diagnostics: failureDiagnostics } : {}),
      };
      writeSanitizedLogFile(path.join(logDir, 'smoke-summary.json'), `${JSON.stringify(summary, null, 2)}\n`);
    }

    await removeTree(tempRoot);
  }
}

export function parseCliArgs(argv) {
  let targetDir = null;
  let logDir = process.env.AF_SMOKE_LOG_DIR || null;
  let totalTimeoutMs = DEFAULT_TOTAL_TIMEOUT_MS;
  let idleMs = 0;
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--help' || arg === '-h') return { help: true };
    if (arg === '--log-dir') {
      logDir = argv[++i] ?? null;
      continue;
    }
    if (arg === '--timeout-ms') {
      const parsed = Number(argv[++i]);
      if (!Number.isFinite(parsed) || parsed <= 0) {
        throw new Error('--timeout-ms 必须是正整数');
      }
      totalTimeoutMs = parsed;
      continue;
    }
    if (arg === '--idle-ms') {
      const parsed = Number(argv[++i]);
      if (!Number.isInteger(parsed) || parsed < 0) {
        throw new Error('--idle-ms 必须是非负整数');
      }
      idleMs = parsed;
      continue;
    }
    if (!targetDir && !arg.startsWith('-')) {
      targetDir = arg;
    }
  }
  return { help: false, targetDir, logDir, totalTimeoutMs, idleMs };
}

/** What a passed run prints. */
export function resultLines(result) {
  return [
    '[verify-packaged-app] 通过:',
    `  - executable:     ${result.executable} (${result.executableResolution})`,
    `  - pageUrl:        ${result.pageUrl}`,
    `  - kernelPids:     ${result.kernelPids.join(', ')}`,
    ...result.kernels.map(kernelFileLine),
    `  - shutdownMethod: ${result.shutdownMethod}`,
    `  - stopRecord:     ${result.stopRecord}`,
    `  - kernelShutdown: ${result.kernelShutdown}`,
    `  - stopMs:         ${result.stopMs} ms`,
    `  - totalMs:        ${result.totalMs} ms`,
    `  - exitCode:       ${result.exitCode}`,
    pageDocumentLine(result),
    ...measurementLines(result),
  ];
}

async function main() {
  let parsed;
  try {
    parsed = parseCliArgs(process.argv.slice(2));
  } catch (err) {
    console.error(`[verify-packaged-app] 参数错误: ${err instanceof Error ? err.message : String(err)}`);
    return 2;
  }
  if (parsed.help || !parsed.targetDir) {
    console.error('用法: node scripts/verify-packaged-app.mjs <unpacked-dir> [--log-dir <dir>] [--timeout-ms <ms>] [--idle-ms <ms>]');
    return 2;
  }
  try {
    const result = await verifyPackagedApp(parsed.targetDir, {
      logDir: parsed.logDir,
      totalTimeoutMs: parsed.totalTimeoutMs,
      idleMs: parsed.idleMs,
    });
    for (const line of resultLines(result)) console.log(line);
    return 0;
  } catch (error) {
    const msg = sanitizeLogText(error instanceof Error ? error.message : String(error));
    console.error(`[verify-packaged-app] 失败: ${msg}`);
    return 1;
  }
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  process.exitCode = await main();
}
