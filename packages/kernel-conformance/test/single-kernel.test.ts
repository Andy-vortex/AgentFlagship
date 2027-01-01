import assert from 'node:assert/strict';
import { spawn, type ChildProcess } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { kernelCommand, makeBin, startKernel } from '../src/kernel.js';
import { startWritesDone } from '../src/start-writes.js';

const EXIT_ALREADY_RUNNING = 20;
const EXPECTED_MESSAGE = '这个数据目录已经有一个 AgentFlagship 内核在运行';

interface FileSnapshot {
  size: number;
  sha256: string;
}

/**
 * Recursively snapshots every regular file and subdirectory under `dataDir` EXCEPT `logs/`
 * (the rejected newcomer is allowed to append to `logs/kernel.log`, and nothing else).
 */
function snapshotDataDir(dataDir: string): { dirs: string[]; files: Record<string, FileSnapshot> } {
  const dirs: string[] = [];
  const files: Record<string, FileSnapshot> = {};
  const walk = (dir: string, relBase: string) => {
    for (const entry of readdirSync(dir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
      const rel = relBase ? `${relBase}/${entry.name}` : entry.name;
      if (rel === 'logs' || rel.startsWith('logs/')) continue;
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        dirs.push(rel);
        walk(full, rel);
      } else if (entry.isFile()) {
        const stat = statSync(full);
        // On Windows, `kernel.lock` is held with a mandatory exclusive lock by the first kernel,
        // so reading its bytes fails with EBUSY/EACCES; record its size (0) and a marker instead.
        let sha256: string;
        try {
          sha256 = createHash('sha256').update(readFileSync(full)).digest('hex');
        } catch {
          sha256 = '<locked>';
        }
        files[rel] = { size: stat.size, sha256 };
      }
    }
  };
  walk(dataDir, '');
  return { dirs, files };
}

function runSubcommand(home: string, workspace: string, root: string, args: string[]): Promise<{ code: number | null; stdout: string; stderr: string }> {
  const { argv, cwd } = kernelCommand();
  const PATH = makeBin(path.join(root, 'bin-sub')).join(path.delimiter);
  return new Promise((resolve, reject) => {
    const child = spawn(argv[0], [...argv.slice(1), ...args], {
      cwd: cwd ?? root,
      env: {
        PATH,
        HOME: home,
        USERPROFILE: home,
        AGENT_OFFICE_WORKSPACE: workspace,
        SYSTEMROOT: process.env.SYSTEMROOT,
        TEMP: process.env.TEMP,
        TMP: process.env.TMP,
      },
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: true,
    });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', b => { stdout += b; });
    child.stderr.on('data', b => { stderr += b; });
    child.once('error', reject);
    child.once('exit', code => resolve({ code, stdout, stderr }));
  });
}

describe('single kernel per data directory (DB2)', () => {
  it('refuses a second HTTP kernel on the same data directory without touching any non-log files, while the first keeps serving', { timeout: 120_000 }, async t => {
    const first = await startKernel(t);
    const dataDir = path.join(first.home, '.agenthub');
    const created = await first.api<any>('POST /api/sessions', { body: { title: '第一个内核仍在服务' } });
    assert.equal(created.status, 201);

    // Whatever differs afterwards is then the second kernel's doing: the first writes nothing more by itself.
    await startWritesDone(first);
    const before = snapshotDataDir(dataDir);
    const logPath = path.join(dataDir, 'logs', 'kernel.log');
    const logLenBefore = existsSync(logPath) ? readFileSync(logPath, 'utf8').length : 0;

    await assert.rejects(
      startKernel(t, { reuse: { root: first.root, home: first.home, workspace: first.workspace } }),
      (err: Error & { exitCode?: number | null }) => {
        assert.equal(err.exitCode, EXIT_ALREADY_RUNNING, `expected exit code ${EXIT_ALREADY_RUNNING}, got ${err.exitCode}\n${err.message}`);
        assert.ok(err.message.includes(EXPECTED_MESSAGE), `missing human-readable message:\n${err.message}`);
        assert.ok(err.message.includes('这一个没有启动'), `missing tail phrase:\n${err.message}`);
        assert.ok(err.message.includes(`进程号：${first.pid}`), `expected holder pid ${first.pid} in stderr:\n${err.message}`);
        assert.ok(err.message.includes(`端口：${first.port}`), `expected holder port ${first.port} in stderr:\n${err.message}`);
        return true;
      },
    );

    const after = snapshotDataDir(dataDir);
    assert.deepEqual(after, before, 'second kernel must not create, delete, or modify any file in dataDir outside logs/');

    const newLog = readFileSync(logPath, 'utf8').slice(logLenBefore);
    assert.ok(newLog.includes(EXPECTED_MESSAGE), `kernel.log should record the refusal:\n${newLog}`);

    // The first kernel must still be healthy and serving requests.
    const health = await first.api<any>('GET /api/health');
    assert.equal(health.status, 200);
    const check = await first.api<any>('GET /api/sessions/{id}', { params: { id: created.body.session.session.id } });
    assert.equal(check.status, 200);
    assert.equal(check.body.session.session.title, '第一个内核仍在服务');
  });

  it('starts cleanly on the same data directory immediately after the first kernel is force-killed (SIGKILL), and a third kernel reports the second kernel pid and port', { timeout: 120_000 }, async t => {
    const first = await startKernel(t);
    const created = await first.api<any>('POST /api/sessions', { body: { title: '强杀后重起仍在' } });
    assert.equal(created.status, 201);
    const sessionId = created.body.session.session.id;

    process.kill(first.pid, 'SIGKILL');
    await first.exited;

    const second = await startKernel(t, { reuse: { root: first.root, home: first.home, workspace: first.workspace } });
    const health = await second.api<any>('GET /api/health');
    assert.equal(health.status, 200);
    const found = await second.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
    assert.equal(found.status, 200);
    assert.equal(found.body.session.session.title, '强杀后重起仍在');

    // A third kernel started while the second is running must report the SECOND kernel's PID and port,
    // never the killed first kernel's stale sidecar.
    await assert.rejects(
      startKernel(t, { reuse: { root: first.root, home: first.home, workspace: first.workspace } }),
      (err: Error & { exitCode?: number | null }) => {
        assert.equal(err.exitCode, EXIT_ALREADY_RUNNING, `expected exit code ${EXIT_ALREADY_RUNNING}, got ${err.exitCode}\n${err.message}`);
        assert.ok(err.message.includes(EXPECTED_MESSAGE), `missing human-readable message:\n${err.message}`);
        assert.ok(err.message.includes(`进程号：${second.pid}`), `expected second kernel pid ${second.pid} in stderr:\n${err.message}`);
        assert.ok(err.message.includes(`端口：${second.port}`), `expected second kernel port ${second.port} in stderr:\n${err.message}`);
        if (first.pid !== second.pid) {
          assert.ok(!err.message.includes(`进程号：${first.pid}`), `must not report killed first kernel pid ${first.pid}:\n${err.message}`);
        }
        if (first.port !== second.port) {
          assert.ok(!err.message.includes(`端口：${first.port}`), `must not report killed first kernel port ${first.port}:\n${err.message}`);
        }
        return true;
      },
    );
  });

  it('allows --mcp-stdio, --version, and --contain-shim while an HTTP kernel is running on the same data directory', { timeout: 120_000 }, async t => {
    const first = await startKernel(t);

    // 1. --version
    const ver = await runSubcommand(first.home, first.workspace, first.root, ['--version']);
    assert.equal(ver.code, 0, `--version failed: ${ver.stderr}`);
    assert.match(ver.stdout.trim(), /^agentflagship-kernel /);

    // 2. --contain-shim (malformed args -> SHIM_SETUP_FAILED=125, NOT blocked by EXIT_ALREADY_RUNNING=20)
    const shim = await runSubcommand(first.home, first.workspace, first.root, ['--contain-shim']);
    assert.equal(shim.code, 125, `--contain-shim should exit 125, got ${shim.code}: ${shim.stderr}`);

    // 3. --mcp-stdio speaks MCP on stdio while sharing the running kernel's data directory
    const { argv, cwd } = kernelCommand();
    const PATH = makeBin(path.join(first.root, 'bin-mcp')).join(path.delimiter);
    const child: ChildProcess = spawn(argv[0], [...argv.slice(1), '--mcp-stdio'], {
      cwd: cwd ?? first.root,
      env: {
        PATH,
        HOME: first.home,
        USERPROFILE: first.home,
        AGENT_OFFICE_WORKSPACE: first.workspace,
        SYSTEMROOT: process.env.SYSTEMROOT,
        TEMP: process.env.TEMP,
        TMP: process.env.TMP,
      },
      stdio: ['pipe', 'pipe', 'pipe'],
      windowsHide: true,
    });
    t.after(async () => {
      if (child.exitCode === null && child.signalCode === null) {
        const done = new Promise(resolve => child.once('exit', resolve));
        child.kill();
        await done;
      }
    });
    let stderr = '';
    child.stderr!.on('data', b => { stderr += b; });
    let buf = '';
    const pending = new Map<number, (msg: any) => void>();
    child.stdout!.on('data', chunk => {
      buf += chunk;
      let idx: number;
      while ((idx = buf.indexOf('\n')) >= 0) {
        const line = buf.slice(0, idx).trim();
        buf = buf.slice(idx + 1);
        if (!line) continue;
        try {
          const msg = JSON.parse(line);
          pending.get(msg.id)?.(msg);
        } catch { /* ignore */ }
      }
    });
    const req = (id: number, method: string, params: unknown) => new Promise<any>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`${method} timed out\n${stderr}`)), 30_000);
      pending.set(id, msg => { clearTimeout(timer); resolve(msg); });
      child.stdin!.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
    });
    const init = await req(1, 'initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'db2-test', version: '1' } });
    assert.equal(init.jsonrpc, '2.0');
    assert.ok(init.result?.capabilities?.tools);
    const listed = await req(2, 'tools/list', {});
    assert.ok(Array.isArray(listed.result?.tools) && listed.result.tools.length > 0);
    child.stdin!.end();
    const mcpCode = await new Promise<number | null>(resolve => child.once('exit', resolve));
    assert.equal(mcpCode, 0, `--mcp-stdio exited ${mcpCode}: ${stderr}`);

    // First HTTP kernel still healthy afterwards.
    assert.equal((await first.api<any>('GET /api/health')).status, 200);
  });
});
