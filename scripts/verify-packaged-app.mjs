// End-to-end smoke test for the unpacked Electron desktop app (Windows / macOS / Linux).
// Launches the packaged app in a completely isolated environment (temporary HOME / USERPROFILE /
// APPDATA / LOCALAPPDATA / XDG_* / --user-data-dir, narrowed PATH), observes it over Chrome
// DevTools Protocol (--remote-debugging-port=0, no product-code backdoors, no --no-sandbox),
// verifies the four startup/shutdown invariants, and writes sanitized diagnostics on failure.
//
// CLI usage:
//   node scripts/verify-packaged-app.mjs <unpacked-dir> [--log-dir <dir>] [--timeout-ms <ms>]
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const DEFAULT_TOTAL_TIMEOUT_MS = 120_000;
const DEFAULT_DEVTOOLS_TIMEOUT_MS = 45_000;
const DEFAULT_PAGE_TIMEOUT_MS = 45_000;
const DEFAULT_UI_TIMEOUT_MS = 45_000;
const DEFAULT_STOP_TIMEOUT_MS = 20_000;
const DEFAULT_CDP_CALL_TIMEOUT_MS = 10_000;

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
      return { executable: preferred, appRoot: abs, platform };
    }
    const entries = fs.readdirSync(abs, { withFileTypes: true })
      .filter((e) => e.isFile() && e.name.toLowerCase().endsWith('.exe'))
      .filter((e) => !WINDOWS_EXCLUDED_EXES.has(e.name.toLowerCase()) && !e.name.toLowerCase().startsWith('uninstall'))
      .map((e) => path.join(abs, e.name))
      .sort();
    if (entries.length === 1) {
      return { executable: entries[0], appRoot: abs, platform };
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
        return { executable: preferred, appRoot: bundle, platform };
      }
      const files = fs.readdirSync(macosDir, { withFileTypes: true })
        .filter((e) => e.isFile())
        .map((e) => path.join(macosDir, e.name))
        .sort();
      if (files.length === 1) {
        return { executable: files[0], appRoot: bundle, platform };
      }
    }
    throw new Error(`未在 macOS 解包目录中找到 .app/Contents/MacOS 主程序: ${abs}`);
  }

  // Linux unpacked directory
  const linuxCandidates = [
    '@agent-office-desktop',
    'agent-office-desktop',
    'desktop',
    'agentflagship',
    'AgentFlagship',
  ];
  for (const name of linuxCandidates) {
    const candidate = path.join(abs, name);
    if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) {
      return { executable: candidate, appRoot: abs, platform };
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
    return { executable: fallback[0], appRoot: abs, platform };
  }
  throw new Error(`未在 Linux 解包目录中找到主程序可执行文件: ${abs}（候选: ${linuxCandidates.join(', ')}）`);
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
 * Determine whether a process snapshot entry corresponds to the packaged Rust kernel binary.
 */
export function isKernelProcessEntry(entry, platform = process.platform) {
  if (!entry) return false;
  const expected = kernelBinaryName(platform).toLowerCase();
  const candidates = [entry.executablePath, entry.command, entry.name].filter(
    (v) => typeof v === 'string' && v.trim().length > 0,
  );
  for (const raw of candidates) {
    const firstToken = raw.trim().split(/\s+/)[0].replace(/^["']|["']$/g, '');
    const base = path.win32.basename(firstToken.replace(/\//g, '\\')).toLowerCase();
    if (base === expected) return true;
  }
  return false;
}

function listLinuxProcesses() {
  const result = [];
  let entries;
  try {
    entries = fs.readdirSync('/proc');
  } catch {
    return result;
  }
  for (const name of entries) {
    if (!/^\d+$/.test(name)) continue;
    const pid = Number(name);
    try {
      const status = fs.readFileSync(`/proc/${pid}/status`, 'utf8');
      const ppidMatch = /^PPid:\s*(\d+)/m.exec(status);
      const nameMatch = /^Name:\s*(.+)$/m.exec(status);
      if (!ppidMatch) continue;
      const ppid = Number(ppidMatch[1]);
      let executablePath = '';
      try {
        executablePath = fs.readlinkSync(`/proc/${pid}/exe`);
      } catch {
        // Permission or race; fall back to cmdline/comm
      }
      let command = '';
      try {
        command = fs.readFileSync(`/proc/${pid}/cmdline`, 'utf8').replace(/\0+/g, ' ').trim();
      } catch {
        // ignore
      }
      result.push({
        pid,
        ppid,
        name: nameMatch ? nameMatch[1].trim() : '',
        executablePath,
        command,
      });
    } catch {
      // Process may have exited mid-scan.
    }
  }
  return result;
}

function listDarwinProcesses() {
  try {
    const raw = execFileSync('ps', ['-axo', 'pid=,ppid=,comm='], {
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'ignore'],
      timeout: 5000,
    });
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
    return result;
  } catch {
    return [];
  }
}

function listWindowsProcesses() {
  try {
    const script =
      'Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,Name,ExecutablePath | ConvertTo-Json -Compress';
    const raw = execFileSync(
      'powershell',
      ['-NoProfile', '-NonInteractive', '-Command', script],
      {
        encoding: 'utf8',
        stdio: ['ignore', 'pipe', 'ignore'],
        windowsHide: true,
        timeout: 10_000,
      },
    ).trim();
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    const items = Array.isArray(parsed) ? parsed : [parsed];
    return items
      .filter((item) => item && Number.isInteger(item.ProcessId) && Number.isInteger(item.ParentProcessId))
      .map((item) => ({
        pid: item.ProcessId,
        ppid: item.ParentProcessId,
        name: String(item.Name ?? ''),
        executablePath: String(item.ExecutablePath ?? ''),
        command: String(item.ExecutablePath ?? item.Name ?? ''),
      }));
  } catch {
    return [];
  }
}

export function listSystemProcesses(platform = process.platform) {
  if (platform === 'linux') return listLinuxProcesses();
  if (platform === 'darwin') return listDarwinProcesses();
  if (platform === 'win32') return listWindowsProcesses();
  return [];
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

  const snapshot = listProcesses(platform);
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
  const logDir = options.logDir ? path.resolve(options.logDir) : null;
  const listProcesses = options.listProcesses ?? listSystemProcesses;
  const createCdp = options.createCdp ?? ((url) => new CdpClient(url));

  const startedAt = Date.now();
  const overallDeadline = startedAt + totalTimeoutMs;
  const remainingMs = () => Math.max(0, overallDeadline - Date.now());

  let currentStep = 'resolve-executable';
  const resolved = options.spawnPlan
    ? { executable: targetDir ?? '<custom>', appRoot: targetDir ?? '<custom>', platform }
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
  let pageUrl = null;
  let kernelPort = null;
  let failedError = null;

  const ensureNotTimedOut = () => {
    if (Date.now() >= overallDeadline) {
      throw new Error(`总时限超时（${totalTimeoutMs} ms），卡在步骤 [${currentStep}]${tailText()}`);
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
    const devToolsDeadline = Math.min(overallDeadline, Date.now() + devToolsTimeoutMs);
    let devTools = null;
    while (Date.now() < devToolsDeadline) {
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

    currentStep = 'connect-devtools';
    cdp = createCdp(devTools.wsUrl);
    await cdp.open(Math.min(10_000, remainingMs()));

    // 2. Assertion (a): Find page target whose URL is the app's own local kernel UI
    currentStep = 'assert-page-target';
    const pageDeadline = Math.min(overallDeadline, Date.now() + pageTimeoutMs);
    let pageTarget = null;
    while (Date.now() < pageDeadline) {
      ensureNotTimedOut();
      ensureAppAlive();
      const { targetInfos = [] } = await cdp.send('Target.getTargets', {}, undefined, Math.min(5000, remainingMs()));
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

    // Assertion (b): Stable root marker [data-testid="app-shell"] + preload bridge present
    currentStep = 'assert-ui-root-marker';
    const rootDeadline = Math.min(overallDeadline, Date.now() + uiTimeoutMs);
    let rootSnapshot = null;
    while (Date.now() < rootDeadline) {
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

    // Assertion (c): Authenticated /api/bootstrap & WebSocket succeeded without logging token
    currentStep = 'assert-bootstrap-loaded';
    const bootstrapDeadline = Math.min(overallDeadline, Date.now() + uiTimeoutMs);
    let uiState = null;
    while (Date.now() < bootstrapDeadline) {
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

    // Assertion (d): Isolated data directory and logs created
    currentStep = 'assert-isolated-data-and-logs';
    const dataDir = path.join(dirs.homeDir, '.agenthub');
    const dbPath = path.join(dataDir, 'history.db');
    const logsDir = path.join(dataDir, 'logs');
    const expectedLogs = ['desktop-main.log', 'desktop-kernel.log', 'kernel.log'];
    if (!fs.existsSync(dbPath) || !fs.statSync(dbPath).isFile()) {
      throw new Error(`步骤 [${currentStep}] 隔离目录下未生成内核数据库: ${dbPath}${tailText()}`);
    }
    if (!fs.existsSync(logsDir) || !fs.statSync(logsDir).isDirectory()) {
      throw new Error(`步骤 [${currentStep}] 隔离目录下未生成日志目录: ${logsDir}${tailText()}`);
    }
    const missingLogs = expectedLogs.filter((name) => !fs.existsSync(path.join(logsDir, name)));
    if (missingLogs.length > 0) {
      throw new Error(`步骤 [${currentStep}] 隔离日志目录缺少预期日志文件: ${missingLogs.join(', ')}（目录: ${logsDir}）${tailText()}`);
    }

    // Assertion (e): Kernel child process is running under appPid (parent-child tree)
    currentStep = 'assert-kernel-child-running';
    if (!appPid) {
      throw new Error(`步骤 [${currentStep}] 无法获取应用主进程 PID`);
    }
    const descendants = findDescendantProcesses(appPid, listProcesses(platform));
    kernelPids = descendants
      .filter((proc) => isKernelProcessEntry(proc, platform))
      .map((proc) => proc.pid);
    if (kernelPids.length === 0) {
      const summary = descendants.map((d) => `${d.pid}:${d.name}`).join(', ') || '(none)';
      throw new Error(`步骤 [${currentStep}] 在应用进程树（rootPid=${appPid}）中未找到 Rust 内核子进程（后代进程: ${summary}）${tailText()}`);
    }

    // 4. Normal shutdown via CDP Browser.close (+ SIGTERM on macOS if app stays open after window close)
    currentStep = 'shutdown-app';
    const stopStartedAt = Date.now();
    await Promise.race([
      cdp.send('Browser.close', {}, undefined, 5000).catch(() => {}),
      sleep(5000),
    ]);
    cdp.close();
    cdp = null;

    let stopResult;
    if (platform === 'darwin') {
      const firstWait = Math.min(5000, stopTimeoutMs, remainingMs());
      stopResult = await Promise.race([
        exitedPromise,
        sleep(firstWait).then(() => ({ timedOut: true })),
      ]);
      if (stopResult.timedOut && exitInfo === null && appPid) {
        // On macOS, main.ts does not call app.quit() on window-all-closed; SIGTERM triggers
        // Electron's normal before-quit -> kernelManager.stop() -> app.exit(0) path.
        try {
          process.kill(appPid, 'SIGTERM');
        } catch {
          // Process may have just exited.
        }
        const restWait = Math.max(1000, Math.min(stopTimeoutMs - firstWait, remainingMs()));
        stopResult = await Promise.race([
          exitedPromise,
          sleep(restWait).then(() => ({ timedOut: true })),
        ]);
      }
    } else {
      const waitMs = Math.min(stopTimeoutMs, remainingMs());
      stopResult = await Promise.race([
        exitedPromise,
        sleep(waitMs).then(() => ({ timedOut: true })),
      ]);
    }

    if (stopResult.timedOut) {
      ensureNotTimedOut();
      throw new Error(`步骤 [${currentStep}] 发送正常关闭指令后，应用主进程未在 ${stopTimeoutMs} ms 内退出${tailText()}`);
    }
    const stopMs = Date.now() - stopStartedAt;
    if (stopResult.code !== 0 || stopResult.signal !== null) {
      throw new Error(`步骤 [${currentStep}] 应用主进程未以退出码 0 正常退出（code=${stopResult.code}, signal=${stopResult.signal}）${tailText()}`);
    }

    // 5. Verify recorded kernel PIDs have also exited
    currentStep = 'assert-kernel-exited';
    const goneDeadline = Math.min(overallDeadline, Date.now() + 3000);
    while (Date.now() < goneDeadline) {
      const alive = kernelPids.filter((pid) => isProcessAlive(pid));
      if (alive.length === 0) break;
      await sleep(50);
    }
    const lingeringKernelPids = kernelPids.filter((pid) => isProcessAlive(pid));
    if (lingeringKernelPids.length > 0) {
      throw new Error(`步骤 [${currentStep}] 应用退出后内核子进程仍存活: PID=${lingeringKernelPids.join(', ')}${tailText()}`);
    }

    currentStep = 'done';
    return {
      executable: resolved.executable,
      platform,
      appPid,
      pageUrl,
      kernelPort,
      kernelPids,
      totalMs: Date.now() - startedAt,
      stopMs,
      exitCode: stopResult.code,
    };
  } catch (err) {
    failedError = err;
    throw err;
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
      const isolatedLogs = path.join(dirs.homeDir, '.agenthub', 'logs');
      for (const name of ['desktop-main.log', 'desktop-kernel.log', 'kernel.log']) {
        copySanitizedLogIfExists(path.join(isolatedLogs, name), path.join(logDir, name));
      }
      const summary = {
        ok: failedError === null,
        step: currentStep,
        platform,
        executable: resolved.executable,
        appPid,
        pageUrl,
        kernelPort,
        kernelPids,
        elapsedMs: Date.now() - startedAt,
        exitInfo,
        error: failedError ? sanitizeLogText(failedError instanceof Error ? failedError.message : String(failedError)) : null,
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
    if (!targetDir && !arg.startsWith('-')) {
      targetDir = arg;
    }
  }
  return { help: false, targetDir, logDir, totalTimeoutMs };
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
    console.error('用法: node scripts/verify-packaged-app.mjs <unpacked-dir> [--log-dir <dir>] [--timeout-ms <ms>]');
    return 2;
  }
  try {
    const result = await verifyPackagedApp(parsed.targetDir, {
      logDir: parsed.logDir,
      totalTimeoutMs: parsed.totalTimeoutMs,
    });
    console.log('[verify-packaged-app] 通过:');
    console.log(`  - executable: ${result.executable}`);
    console.log(`  - pageUrl:    ${result.pageUrl}`);
    console.log(`  - kernelPids: ${result.kernelPids.join(', ')}`);
    console.log(`  - stopMs:     ${result.stopMs} ms`);
    console.log(`  - totalMs:    ${result.totalMs} ms`);
    console.log(`  - exitCode:   ${result.exitCode}`);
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
