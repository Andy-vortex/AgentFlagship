// Package-level smoke test for a prepared desktop bundle directory or electron-builder
// unpacked directory. Runs headless (windowsHide: true, temporary HOME/USERPROFILE):
//   1. Checks that the Rust kernel binary and UI index.html are present (and executable on POSIX).
//   2. Starts the binary with PORT=0, --ready-file, --exit-when-stdin-closes, AGENT_OFFICE_UI_DIST.
//   3. Verifies /api/health (200 ok:true), / (200 HTML + CSP), /api/sessions without token (401).
//   4. Closes stdin and asserts exit code 0 within 10 s and no lingering process.
//   5. Checks that <temp-home>/.agenthub/history.db was created with user_version >= 6.
//
// CLI usage:
//   node scripts/verify-packaged-kernel.mjs <bundle-or-unpacked-dir>
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath } from 'node:url';

const TOKEN_PATTERN = /^[A-Za-z0-9_-]{43}$/;
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export function kernelBinaryName(platform = process.platform) {
  return platform === 'win32' ? 'agentflagship-kernel.exe' : 'agentflagship-kernel';
}

function candidateResourceDirs(targetDir) {
  const abs = path.resolve(targetDir);
  const dirs = [
    abs,
    path.join(abs, 'resources'),
    path.join(abs, 'Contents', 'Resources'),
  ];
  try {
    for (const entry of fs.readdirSync(abs, { withFileTypes: true })) {
      if (entry.isDirectory() && entry.name.endsWith('.app')) {
        dirs.push(path.join(abs, entry.name, 'Contents', 'Resources'));
      }
    }
  } catch {
    // Handled by directory validation below.
  }
  return dirs;
}

/**
 * Locate the packaged Rust kernel binary and UI dist directory inside either a prepared
 * bundle directory (`packages/desktop/bundle`) or an electron-builder unpacked directory.
 */
export function resolvePackagedLayout(targetDir, options = {}) {
  if (!targetDir || typeof targetDir !== 'string') {
    throw new Error('缺少 bundle 或 unpacked 目录参数');
  }
  const platform = options.platform ?? process.platform;
  const abs = path.resolve(targetDir);
  if (!fs.existsSync(abs) || !fs.statSync(abs).isDirectory()) {
    throw new Error(`目标目录不存在或不是目录: ${abs}`);
  }

  const binName = kernelBinaryName(platform);
  const candidates = candidateResourceDirs(abs);
  const searchedBins = [];

  let matched = null;
  for (const resDir of candidates) {
    for (const sub of ['kernel-rs', 'kernel']) {
      const binPath = path.join(resDir, sub, binName);
      searchedBins.push(binPath);
      if (fs.existsSync(binPath) && fs.statSync(binPath).isFile()) {
        matched = { resourcesDir: resDir, bin: binPath, kernelSubdir: sub };
        break;
      }
    }
    if (matched) break;
  }

  if (!matched) {
    throw new Error(`未找到打包后的 Rust 内核二进制（${binName}），已检查:\n  - ${searchedBins.join('\n  - ')}`);
  }

  if (platform !== 'win32') {
    try {
      fs.accessSync(matched.bin, fs.constants.X_OK);
    } catch {
      throw new Error(`Rust 内核二进制缺少可执行权限: ${matched.bin}`);
    }
  }

  const uiDir = path.join(matched.resourcesDir, 'ui');
  const uiIndex = path.join(uiDir, 'index.html');
  if (!fs.existsSync(uiIndex) || !fs.statSync(uiIndex).isFile()) {
    throw new Error(`未找到打包后的前端入口文件: ${uiIndex}`);
  }

  return {
    resourcesDir: matched.resourcesDir,
    bin: matched.bin,
    kernelSubdir: matched.kernelSubdir,
    uiDir,
    uiIndex,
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

export function httpGet(port, pathname, token, timeoutMs = 3000) {
  return new Promise((resolve, reject) => {
    const req = http.get(
      {
        hostname: '127.0.0.1',
        port,
        path: pathname,
        headers: token ? { Authorization: `Bearer ${token}` } : {},
        timeout: timeoutMs,
      },
      (res) => {
        let body = '';
        res.setEncoding('utf8');
        res.on('data', (chunk) => {
          body += chunk;
        });
        res.on('end', () => resolve({
          status: res.statusCode ?? 0,
          headers: res.headers,
          body,
        }));
      },
    );
    req.on('error', reject);
    req.on('timeout', () => {
      req.destroy(new Error(`HTTP 请求超时: ${pathname}`));
    });
  });
}

export function readReadyFile(file) {
  let raw;
  try {
    raw = fs.readFileSync(file, 'utf8');
  } catch {
    return { state: 'absent' };
  }
  let parsed;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return { state: 'invalid', reason: 'ready 文件不是合法 JSON' };
  }
  if (!parsed || parsed.type !== 'kernel-ready') {
    return { state: 'invalid', reason: `ready.type 非法: ${String(parsed?.type)}` };
  }
  if (!Number.isInteger(parsed.port) || parsed.port <= 0 || parsed.port > 65535) {
    return { state: 'invalid', reason: `ready.port 非法: ${String(parsed.port)}` };
  }
  if (typeof parsed.token !== 'string' || !TOKEN_PATTERN.test(parsed.token)) {
    return { state: 'invalid', reason: 'ready.token 格式非法' };
  }
  return { state: 'ready', port: parsed.port, token: parsed.token };
}

function removeTree(dir) {
  fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}

/**
 * Run the full package-level smoke verification against a bundle or unpacked directory.
 */
export async function verifyPackagedKernel(targetDir, options = {}) {
  const platform = options.platform ?? process.platform;
  const readyTimeoutMs = options.readyTimeoutMs ?? 30_000;
  const stopTimeoutMs = options.stopTimeoutMs ?? 10_000;
  const checkDb = options.checkDb ?? true;

  const layout = resolvePackagedLayout(targetDir, { platform });

  const tempRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'af-pkg-smoke-'));
  const homeDir = path.join(tempRoot, 'home');
  const workspaceDir = path.join(tempRoot, 'workspace');
  const readyDir = path.join(tempRoot, 'ready');
  const readyFile = path.join(readyDir, 'ready.json');
  fs.mkdirSync(homeDir, { recursive: true });
  fs.mkdirSync(workspaceDir, { recursive: true });
  fs.mkdirSync(readyDir, { recursive: true });

  const env = {
    ...process.env,
    HOME: homeDir,
    USERPROFILE: homeDir,
    HOST: '127.0.0.1',
    PORT: '0',
    AGENT_OFFICE_WORKSPACE: workspaceDir,
    AGENT_OFFICE_UI_DIST: layout.uiDir,
    ...(options.extraEnv ?? {}),
  };
  delete env.ELECTRON_RUN_AS_NODE;
  delete env.AF_DESKTOP_KERNEL;
  delete env.AF_KERNEL_BIN;

  const defaultArgs = ['--ready-file', readyFile, '--exit-when-stdin-closes'];
  const launch = options.spawnPlan
    ? options.spawnPlan({ layout, args: defaultArgs, env, cwd: path.dirname(layout.bin) })
    : { command: layout.bin, args: defaultArgs, env, cwd: path.dirname(layout.bin) };

  const logLines = [];
  const appendLog = (tag, chunk) => {
    for (const line of String(chunk).split(/\r?\n/)) {
      const trimmed = line.trimEnd();
      if (trimmed) {
        logLines.push(`[${tag}] ${trimmed}`);
        if (logLines.length > 60) logLines.shift();
      }
    }
  };
  const tailText = () => (logLines.length > 0 ? `\n--- kernel output ---\n${logLines.join('\n')}` : '');

  let child = null;
  let exitInfo = null;
  let spawnError = null;
  let exitedResolve;
  const exitedPromise = new Promise((resolve) => {
    exitedResolve = resolve;
  });

  try {
    const startedAt = Date.now();
    child = spawn(launch.command, launch.args, {
      cwd: launch.cwd,
      env: launch.env,
      stdio: ['pipe', 'pipe', 'pipe'],
      windowsHide: true,
    });
    const pid = child.pid;

    child.stdin?.on('error', () => {});
    child.stdout?.on('data', (d) => appendLog('stdout', d));
    child.stderr?.on('data', (d) => appendLog('stderr', d));
    child.once('error', (err) => {
      spawnError = err;
      exitedResolve({ code: null, signal: null });
    });
    child.once('exit', (code, signal) => {
      exitInfo = { code, signal };
      exitedResolve(exitInfo);
    });

    // 1. Wait for ready file
    const readyDeadline = Date.now() + readyTimeoutMs;
    let ready = null;
    while (Date.now() < readyDeadline) {
      if (spawnError) {
        throw new Error(`无法启动 Rust 内核二进制（${spawnError.code ?? spawnError.message}）${tailText()}`);
      }
      if (exitInfo) {
        throw new Error(`Rust 内核在就绪前退出（code=${exitInfo.code}, signal=${exitInfo.signal}）${tailText()}`);
      }
      const state = readReadyFile(readyFile);
      if (state.state === 'invalid') {
        throw new Error(`就绪文件内容无效: ${state.reason}${tailText()}`);
      }
      if (state.state === 'ready') {
        ready = state;
        try {
          fs.unlinkSync(readyFile);
        } catch {
          // Best-effort cleanup of token file.
        }
        break;
      }
      await sleep(50);
    }
    if (!ready) {
      throw new Error(`等待 Rust 内核就绪超时（${readyTimeoutMs} ms）${tailText()}`);
    }
    const readyMs = Date.now() - startedAt;

    // 2. HTTP checks: /api/health, /, /api/sessions (unauthenticated)
    const health = await httpGet(ready.port, '/api/health', ready.token);
    if (health.status !== 200) {
      throw new Error(`/api/health 返回非 200 状态码: ${health.status}${tailText()}`);
    }
    let healthJson;
    try {
      healthJson = JSON.parse(health.body);
    } catch {
      throw new Error(`/api/health 返回非 JSON: ${health.body}${tailText()}`);
    }
    if (!healthJson?.ok) {
      throw new Error(`/api/health 返回 ok !== true: ${health.body}${tailText()}`);
    }

    const rootPage = await httpGet(ready.port, '/', undefined);
    if (rootPage.status !== 200) {
      throw new Error(`GET / 返回非 200 状态码: ${rootPage.status}${tailText()}`);
    }
    if (!/<!doctype html|<html/i.test(rootPage.body)) {
      throw new Error(`GET / 未返回预期 HTML 页面${tailText()}`);
    }
    if (!rootPage.headers['content-security-policy']) {
      throw new Error(`GET / 缺少 Content-Security-Policy 响应头${tailText()}`);
    }

    const unauth = await httpGet(ready.port, '/api/sessions', undefined);
    if (unauth.status !== 401) {
      throw new Error(`未携带令牌访问 /api/sessions 期望 401，实际为 ${unauth.status}${tailText()}`);
    }

    // 3. Clean shutdown via closing stdin
    const stopStartedAt = Date.now();
    child.stdin?.end();
    const stopResult = await Promise.race([
      exitedPromise,
      sleep(stopTimeoutMs).then(() => ({ timedOut: true })),
    ]);
    if (stopResult.timedOut) {
      throw new Error(`关闭 stdin 后 Rust 内核未在 ${stopTimeoutMs} ms 内退出${tailText()}`);
    }
    const stopMs = Date.now() - stopStartedAt;
    if (stopResult.code !== 0 || stopResult.signal !== null) {
      throw new Error(`Rust 内核未干净退出（code=${stopResult.code}, signal=${stopResult.signal}）${tailText()}`);
    }

    // 4. Verify process does not linger
    const goneDeadline = Date.now() + 2000;
    while (isProcessAlive(pid) && Date.now() < goneDeadline) {
      await sleep(25);
    }
    if (isProcessAlive(pid)) {
      throw new Error(`Rust 内核退出后 PID ${pid} 仍然存活`);
    }

    // 5. Verify history.db was created and migrated
    let schemaVersion = null;
    if (checkDb) {
      const dbPath = path.join(homeDir, '.agenthub', 'history.db');
      if (!fs.existsSync(dbPath)) {
        throw new Error(`临时数据目录未生成 history.db: ${dbPath}`);
      }
      const db = new DatabaseSync(dbPath, { readOnly: true });
      try {
        const row = db.prepare('PRAGMA user_version').get();
        schemaVersion = Number(row?.user_version ?? 0);
      } finally {
        db.close();
      }
      if (!Number.isInteger(schemaVersion) || schemaVersion < 6) {
        throw new Error(`history.db user_version 异常: ${schemaVersion}（期望 >= 6）`);
      }
    }

    return {
      bin: layout.bin,
      uiDir: layout.uiDir,
      port: ready.port,
      pid,
      readyMs,
      stopMs,
      exitCode: stopResult.code,
      schemaVersion,
    };
  } finally {
    if (child && exitInfo === null && !spawnError) {
      try {
        child.kill('SIGKILL');
      } catch {
        // Ignore if already exited.
      }
      await Promise.race([exitedPromise, sleep(2000)]);
    }
    removeTree(tempRoot);
  }
}

async function main() {
  const targetDir = process.argv[2];
  if (!targetDir || targetDir === '--help' || targetDir === '-h') {
    console.error('用法: node scripts/verify-packaged-kernel.mjs <bundle-or-unpacked-dir>');
    return 2;
  }
  try {
    const result = await verifyPackagedKernel(targetDir);
    console.log('[verify-packaged-kernel] 通过:');
    console.log(`  - bin:           ${result.bin}`);
    console.log(`  - ui:            ${result.uiDir}`);
    console.log(`  - port:          ${result.port}`);
    console.log(`  - readyMs:       ${result.readyMs} ms`);
    console.log(`  - stopMs:        ${result.stopMs} ms`);
    console.log(`  - exitCode:      ${result.exitCode}`);
    console.log(`  - schemaVersion: ${result.schemaVersion}`);
    return 0;
  } catch (error) {
    console.error(`[verify-packaged-kernel] 失败: ${error instanceof Error ? error.message : String(error)}`);
    return 1;
  }
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  process.exitCode = await main();
}
