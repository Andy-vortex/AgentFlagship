import { execFileSync, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath } from 'node:url';
import {
  httpGet,
  isProcessAlive,
  readReadyFile,
  resolvePackagedLayout,
} from '../../../scripts/verify-packaged-kernel.mjs';

const desktop = resolve(import.meta.dirname, '..');
const readJson = path => JSON.parse(fs.readFileSync(path, 'utf8'));
const { version, build } = readJson(join(desktop, 'package.json'));
const output = join(desktop, build.directories.output);
const appName = `${build.productName}.app`;
const dmg = join(output, `${build.productName}-${version}-${process.arch}.dmg`);
const run = (command, args) => execFileSync(command, args, { cwd: desktop, stdio: 'inherit', windowsHide: true });

export const EXPECTED_SCHEMA_VERSION = 7;
const DEFAULT_READY_TIMEOUT_MS = 30_000;
const DEFAULT_STOP_TIMEOUT_MS = 10_000;
const POSIX_SIGTERM_AT_MS = 8_000;
const sleep = ms => new Promise(resolvePromise => setTimeout(resolvePromise, ms));

// node-pty 同时附带 Windows、macOS 等平台的预编译文件，不能只按 .node 后缀签名。
const machO = new Set([0xfeedface, 0xcefaedfe, 0xfeedfacf, 0xcffaedfe, 0xcafebabe, 0xbebafeca, 0xcafebabf, 0xbfbafeca]);
function isMachO(path) {
  const header = Buffer.alloc(4);
  const fd = fs.openSync(path, 'r');
  try {
    return fs.readSync(fd, header) === 4 && machO.has(header.readUInt32BE());
  } finally {
    fs.closeSync(fd);
  }
}

export function signingTargets(app) {
  const targets = [];
  function visit(dir) {
    for (const name of fs.readdirSync(dir).sort()) {
      const path = join(dir, name);
      const stat = fs.lstatSync(path);
      if (stat.isDirectory()) visit(path);
      else if (stat.isFile() && (stat.mode & 0o111 || /\.(node|dylib|so)$/.test(name)) && isMachO(path)) {
        targets.push(path);
      }
    }
    if (/\.(app|framework|xpc|appex)$/.test(dir)) targets.push(dir);
  }
  if (!fs.lstatSync(app).isDirectory()) throw new Error(`无效的应用目录 ${app}`);
  visit(app);
  return targets;
}

export function signApp(app) {
  for (const target of signingTargets(app)) {
    execFileSync('codesign', ['--force', '--sign', '-', '--timestamp=none', target], { stdio: 'pipe' });
  }
}

export function readKernelVersion(bin) {
  const outputText = execFileSync(bin, ['--version'], {
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
    windowsHide: true,
    timeout: 10_000,
  }).trim();
  const match = /^agentflagship-kernel\s+(\S+)$/.exec(outputText);
  if (!match) throw new Error(`内核 --version 输出格式异常: ${outputText}`);
  return match[1];
}

export function verifyApp(app, expected) {
  if (!fs.lstatSync(app).isDirectory()) throw new Error(`无效的应用目录 ${app}`);
  execFileSync('codesign', ['--verify', '--deep', '--strict', '--verbose=2', app], { stdio: 'pipe' });
  const contents = join(app, 'Contents');
  const plist = key => execFileSync('plutil', ['-extract', key, 'raw', join(contents, 'Info.plist')], { encoding: 'utf8' }).trim();
  if (plist('CFBundleIdentifier') !== build.appId) throw new Error(`应用标识不符 ${app}`);
  const { bin } = resolvePackagedLayout(app);
  const versions = [
    plist('CFBundleShortVersionString'),
    readJson(join(contents, 'Resources', 'ui/build-info.json')).version,
    readKernelVersion(bin),
  ];
  if (versions.some(value => value !== expected)) throw new Error(`应用、UI 或内核版本不符 ${versions.join(' / ')}`);
  console.log(`[mac] 验签和版本检查通过 ${app} ${expected}`);
}

async function sha256Hex(path) {
  const hash = createHash('sha256');
  for await (const data of fs.createReadStream(path)) hash.update(data);
  return hash.digest('hex');
}

export async function checksumLine(path) {
  return `${await sha256Hex(path)}  ${basename(path)}\n`;
}

export async function verifyChecksum(path) {
  const line = fs.readFileSync(`${path}.sha256`, 'utf8');
  if (line !== await checksumLine(path)) throw new Error(`SHA-256 校验失败 ${path}`);
  return line;
}

function checkHistory(db, schema) {
  if (db.prepare('PRAGMA integrity_check').get().integrity_check !== 'ok' ||
      db.prepare('PRAGMA user_version').get().user_version !== schema ||
      db.prepare('PRAGMA foreign_key_check').get()) throw new Error('SQLite 结构或完整性校验失败');
  const message = db.prepare(`SELECT m.content FROM messages m JOIN sessions s ON s.id=m.session_id
    WHERE s.id='old' AND m.id='message'`).get();
  if (message?.content !== '旧版历史消息') throw new Error('无法读取旧版历史消息');
}

function removeTree(dir) {
  fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}

function forceKillProcess(child, pid) {
  try {
    child?.kill('SIGKILL');
  } catch {
    // 进程已退出时忽略
  }
  if (typeof pid === 'number' && pid > 0 && isProcessAlive(pid)) {
    try {
      process.kill(pid, 'SIGKILL');
    } catch {
      // 进程已退出时忽略
    }
  }
}

async function stopKernelCleanly(child, pid, exitedPromise, { platform, stopTimeoutMs, tailText }) {
  let sigtermTimer = null;
  if (platform !== 'win32') {
    const sigtermAt = Math.min(POSIX_SIGTERM_AT_MS, Math.floor(stopTimeoutMs * 0.8));
    if (sigtermAt > 0 && sigtermAt < stopTimeoutMs) {
      sigtermTimer = setTimeout(() => {
        try {
          child.kill('SIGTERM');
        } catch {
          // 忽略已退出的进程
        }
      }, sigtermAt);
    }
  }
  try {
    child.stdin?.end();
    const stopResult = await Promise.race([
      exitedPromise,
      sleep(stopTimeoutMs).then(() => ({ timedOut: true })),
    ]);
    if (stopResult.timedOut) {
      throw new Error(`关闭 stdin 后 Rust 内核未在 ${stopTimeoutMs} ms 内退出${tailText()}`);
    }
    if (stopResult.code !== 0 || stopResult.signal !== null) {
      throw new Error(`Rust 内核未干净退出（code=${stopResult.code}, signal=${stopResult.signal}）${tailText()}`);
    }
  } finally {
    if (sigtermTimer) clearTimeout(sigtermTimer);
  }
  const goneDeadline = Date.now() + 2000;
  while (isProcessAlive(pid) && Date.now() < goneDeadline) {
    await sleep(25);
  }
  if (isProcessAlive(pid)) {
    throw new Error(`Rust 内核退出后 PID ${pid} 仍然存活`);
  }
}

// 只处理独立目录内的模拟数据，先生成一致性备份，再启动 Rust 内核演练升级并核对恢复。
export async function rehearseUpgrade(dir, kernelBin, options = {}) {
  if (!kernelBin || typeof kernelBin !== 'string') {
    throw new Error('缺少 Rust 内核二进制路径');
  }
  const expectedSchema = options.expectedSchemaVersion ?? EXPECTED_SCHEMA_VERSION;
  const readyTimeoutMs = options.readyTimeoutMs ?? DEFAULT_READY_TIMEOUT_MS;
  const stopTimeoutMs = options.stopTimeoutMs ?? DEFAULT_STOP_TIMEOUT_MS;
  const platform = options.platform ?? process.platform;

  const source = new DatabaseSync(':memory:');
  const backup = join(dir, 'backup.db');
  const restored = join(dir, 'restore.db');
  try {
    source.exec(fs.readFileSync(join(desktop, 'test/history-v1.2.0.sql'), 'utf8'));
    source.exec(`INSERT INTO sessions (id,title,workspace_path,supervisor_agent_id,created_at,updated_at)
      VALUES ('old','旧版会话','/fixture','test',1,1);
      INSERT INTO messages (id,session_id,sender_id,type,content,timestamp)
      VALUES ('message','old','test','USER_TEXT','旧版历史消息',1);`);
    source.prepare('VACUUM INTO ?').run(backup);
  } finally {
    source.close();
  }
  const original = await checksumLine(backup);

  const tempRoot = fs.mkdtempSync(join(os.tmpdir(), 'af-rehearse-'));
  const homeDir = join(tempRoot, 'home');
  const dataDir = join(homeDir, '.agenthub');
  const workspaceDir = join(tempRoot, 'workspace');
  const readyDir = join(tempRoot, 'ready');
  const readyFile = join(readyDir, 'ready.json');
  const upgraded = join(dataDir, 'history.db');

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
  let pid;
  let exitInfo = null;
  let spawnError = null;
  let exitedResolve;
  const exitedPromise = new Promise(resolvePromise => {
    exitedResolve = resolvePromise;
  });

  try {
    fs.mkdirSync(dataDir, { recursive: true });
    fs.mkdirSync(workspaceDir, { recursive: true });
    fs.mkdirSync(readyDir, { recursive: true });
    fs.copyFileSync(backup, upgraded, fs.constants.COPYFILE_EXCL);

    const env = {
      ...process.env,
      HOME: homeDir,
      USERPROFILE: homeDir,
      HOST: '127.0.0.1',
      PORT: '0',
      AGENT_OFFICE_WORKSPACE: workspaceDir,
      ...(options.extraEnv ?? {}),
    };
    delete env.ELECTRON_RUN_AS_NODE;
    delete env.AF_DESKTOP_KERNEL;
    delete env.AF_KERNEL_BIN;
    delete env.AGENT_OFFICE_UI_DIST;

    const defaultArgs = ['--ready-file', readyFile, '--exit-when-stdin-closes'];
    const launch = options.spawnPlan
      ? options.spawnPlan({ bin: kernelBin, args: defaultArgs, env, cwd: dirname(kernelBin) })
      : { command: kernelBin, args: defaultArgs, env, cwd: dirname(kernelBin) };

    child = spawn(launch.command, launch.args, {
      cwd: launch.cwd,
      env: launch.env,
      stdio: ['pipe', 'pipe', 'pipe'],
      windowsHide: true,
    });
    pid = child.pid;

    child.stdin?.on('error', () => {});
    child.stdout?.on('data', chunk => appendLog('stdout', chunk));
    child.stderr?.on('data', chunk => appendLog('stderr', chunk));
    child.once('error', error => {
      spawnError = error;
      exitedResolve({ code: null, signal: null });
    });
    child.once('exit', (code, signal) => {
      exitInfo = { code, signal };
      exitedResolve(exitInfo);
    });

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
          // 令牌文件尽力立即清理
        }
        break;
      }
      await sleep(50);
    }
    if (!ready) {
      throw new Error(`等待 Rust 内核就绪超时（${readyTimeoutMs} ms）${tailText()}`);
    }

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

    await stopKernelCleanly(child, pid, exitedPromise, { platform, stopTimeoutMs, tailText });

    const db = new DatabaseSync(upgraded, { readOnly: true });
    try {
      checkHistory(db, expectedSchema);
    } finally {
      db.close();
    }
  } finally {
    if (child && exitInfo === null && !spawnError) {
      forceKillProcess(child, pid);
      await Promise.race([exitedPromise, sleep(2000)]);
    } else if (typeof pid === 'number' && pid > 0 && isProcessAlive(pid)) {
      forceKillProcess(child, pid);
    }
    removeTree(tempRoot);
  }

  if (original !== await checksumLine(backup)) throw new Error('升级前备份已被改写');
  fs.copyFileSync(backup, restored, fs.constants.COPYFILE_EXCL);
  const old = new DatabaseSync(restored, { readOnly: true });
  try {
    checkHistory(old, 4);
  } finally {
    old.close();
  }
  console.log(`[mac] v1.2.0 样本备份、升级和恢复通过，schema 4 → ${expectedSchema}`);
}

async function matchesLocalKernelBinary(installedBin, localBin, scratchDir) {
  const installedHash = await sha256Hex(installedBin);
  if (installedHash === await sha256Hex(localBin)) return true;
  if (process.platform !== 'darwin') return false;
  // signApp 会原地给 Mach-O 内核二进制写入 ad-hoc 签名；若 localBin 是 bundle/kernel-rs 下未签名产物，
  // 将其复制到临时目录并以相同参数签名后再比对哈希。
  const signedCopyDir = join(scratchDir, 'signed-local');
  fs.mkdirSync(signedCopyDir, { recursive: true });
  const signedCopy = join(signedCopyDir, basename(installedBin));
  fs.copyFileSync(localBin, signedCopy);
  execFileSync('codesign', ['--force', '--sign', '-', '--timestamp=none', signedCopy], { stdio: 'pipe' });
  return installedHash === await sha256Hex(signedCopy);
}

export async function verifyImage(image, expected, local, expectedCommit) {
  const localBin = local ?? resolvePackagedLayout(join(desktop, 'bundle')).bin;
  run('hdiutil', ['verify', image]);
  const dir = fs.mkdtempSync(join(dirname(image), '.verify-'));
  const mount = join(dir, 'mount');
  const installed = join(dir, 'Applications', appName);
  let mounted = false;
  try {
    fs.mkdirSync(mount);
    run('hdiutil', ['attach', '-readonly', '-nobrowse', '-mountpoint', mount, image]);
    mounted = true;
    const source = join(mount, appName);
    verifyApp(source, expected);
    if (expectedCommit) {
      const info = readJson(join(source, 'Contents/Resources/ui/build-info.json'));
      if (info.gitCommit !== expectedCommit || info.channel !== 'stable') throw new Error('镜像提交或通道不符');
    }
    run('ditto', [source, installed]);
    run('hdiutil', ['detach', mount]);
    mounted = false;
    verifyApp(installed, expected);
    // 只运行与当前工作区构建产物一致的 Rust 内核二进制，不启动桌面程序。
    const { bin: kernelBin } = resolvePackagedLayout(installed);
    if (!await matchesLocalKernelBinary(kernelBin, localBin, dir)) {
      throw new Error('安装包 Rust 内核二进制与本地构建不符');
    }
    await rehearseUpgrade(dir, kernelBin);
  } finally {
    // 必须先成功卸载，防止递归清理进入仍挂载的卷。
    if (mounted) run('hdiutil', ['detach', mount]);
    removeTree(dir);
  }
}

async function main(args) {
  if (process.platform !== 'darwin') throw new Error('此命令需要 macOS');
  if (args.length === 1 && args[0] === '--verify') {
    const line = await verifyChecksum(dmg);
    await verifyImage(dmg, version);
    console.log(`[mac] SHA-256 ${line.trim()}`);
    return;
  }
  if (args.length) throw new Error('仅支持无参数打包或 --verify 复验');
  const arch = process.arch;
  const app = join(output, arch === 'x64' ? 'mac' : `mac-${arch}`, appName);
  const builder = (...args) => run('electron-builder', ['--mac', ...args, `--${arch}`, '--publish', 'never']);
  run('pnpm', ['run', 'prepare:bundle']);
  builder('dir');
  signApp(app);
  verifyApp(app, version);
  fs.rmSync(`${dmg}.sha256`, { force: true });
  builder('dmg', '--prepackaged', app);
  await verifyImage(dmg, version);
  const line = await checksumLine(dmg);
  fs.writeFileSync(`${dmg}.sha256`, line, { flag: 'wx' });
  console.log(`[mac] 仅供本地验签，未公证。SHA-256 ${line.trim()}`);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) await main(process.argv.slice(2));
