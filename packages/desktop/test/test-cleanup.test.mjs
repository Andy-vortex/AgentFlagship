// 测试收尾管理器（fixtures/test-cleanup.mjs）的单元测试与源码守卫。
// 不起真内核；所有测试均在短命假句柄 / 假子进程上完成。
import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { getTestCleanup } from './fixtures/test-cleanup.mjs';

function createFakeTestContext() {
  const afterHooks = [];
  const diagnostics = [];
  return {
    after(fn) {
      afterHooks.push(fn);
    },
    diagnostic(msg) {
      diagnostics.push(msg);
    },
    diagnostics,
    async runAfter() {
      for (const fn of afterHooks) {
        await fn();
      }
    },
  };
}

/**
 * 临时替换 process.kill：
 * - signal === 0 放行给原生探测（不发结束信号）；
 * - 任何非 0 信号只记录不发出，确保测试进程和机器上其他进程绝对安全。
 */
async function withRecordedProcessKill(fn) {
  const origKill = process.kill;
  const signalCalls = [];
  process.kill = (pid, signal) => {
    if (signal === 0) {
      return origKill.call(process, pid, 0);
    }
    signalCalls.push({ pid, signal });
    return true;
  };
  try {
    return await fn(signalCalls);
  } finally {
    process.kill = origKill;
  }
}

function collectTestFiles(dir) {
  const results = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      results.push(...collectTestFiles(full));
    } else if (entry.isFile() && /\.(?:mjs|cjs|js|ts)$/.test(entry.name)) {
      results.push(full);
    }
  }
  return results;
}

/**
 * 在源码中查找所有非 probe(0) 的 process.kill 调用。
 * 允许：第二个参数裁剪后恰好为 `0`（只探测存活）；
 * 禁止：单参或第二个参数不是 `0` 的任何调用。
 */
function findUnsafeProcessKillCalls(source) {
  const pattern = new RegExp('\\bprocess\\.kill\\s*\\(', 'g');
  const violations = [];
  let match;
  while ((match = pattern.exec(source)) !== null) {
    const startIdx = match.index;
    const openParenIdx = startIdx + match[0].length - 1;
    let depth = 1;
    let i = openParenIdx + 1;
    let inSingle = false;
    let inDouble = false;
    let inTemplate = false;
    let escaped = false;
    while (i < source.length && depth > 0) {
      const ch = source[i];
      if (escaped) {
        escaped = false;
      } else if (ch === '\\') {
        escaped = true;
      } else if (inSingle) {
        if (ch === "'") inSingle = false;
      } else if (inDouble) {
        if (ch === '"') inDouble = false;
      } else if (inTemplate) {
        if (ch === '`') inTemplate = false;
      } else if (ch === "'") {
        inSingle = true;
      } else if (ch === '"') {
        inDouble = true;
      } else if (ch === '`') {
        inTemplate = true;
      } else if (ch === '(') {
        depth += 1;
      } else if (ch === ')') {
        depth -= 1;
      }
      i += 1;
    }
    const callText = source.slice(startIdx, i);
    const argsText = source.slice(openParenIdx + 1, i - 1);
    // 按顶层逗号拆分参数
    const args = [];
    let cur = '';
    let argDepth = 0;
    for (const ch of argsText) {
      if (ch === '(' || ch === '[' || ch === '{') argDepth += 1;
      else if (ch === ')' || ch === ']' || ch === '}') argDepth -= 1;
      if (ch === ',' && argDepth === 0) {
        args.push(cur.trim());
        cur = '';
      } else {
        cur += ch;
      }
    }
    if (cur.trim().length > 0) args.push(cur.trim());
    const isSafeZeroProbe = args.length === 2 && args[1] === '0';
    if (!isSafeZeroProbe) {
      const line = source.slice(0, startIdx).split('\n').length;
      violations.push({ line, callText });
    }
  }
  return violations;
}

test('核心：句柄已退出但同号进程（process.pid）仍存活时，收尾不发任何信号且不红', async () => {
  const fakeT = createFakeTestContext();
  const cleanup = getTestCleanup(fakeT);

  const exitedHandle = Object.assign(new EventEmitter(), {
    pid: process.pid,
    exitCode: 0,
    signalCode: null,
    killCalls: [],
    kill(signal) {
      this.killCalls.push(signal);
      return true;
    },
  });
  cleanup.trackChild('reused-pid-child', exitedHandle, { expectStopped: true });

  // 同时覆盖 createLauncher 路径（含 reportPids=true：probeAlive=true 只多报一句话，不发信号也不判红）
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'af-cleanup-launcher-'));
  cleanup.addTempDir(root);
  const launcherChild = Object.assign(new EventEmitter(), {
    pid: process.pid,
    exitCode: null,
    signalCode: null,
    stdin: Object.assign(new EventEmitter(), { end() {} }),
    stdout: new EventEmitter(),
    stderr: new EventEmitter(),
    killCalls: [],
    kill(signal) {
      this.killCalls.push(signal);
      return true;
    },
  });
  const launcher = cleanup.createLauncher(
    'reused-pid-launcher',
    {
      log: () => {},
      tmpDir: root,
      spawn: () => {
        queueMicrotask(() => {
          launcherChild.exitCode = 1;
          launcherChild.emit('exit', 1, null);
          launcherChild.emit('close', 1, null);
        });
        return launcherChild;
      },
    },
    { reportPids: true },
  );
  await assert.rejects(
    launcher.start({
      preferredPort: 3001,
      plan: () => ({ command: 'fake', args: [], cwd: root, env: {}, logDetail: { mode: 'rust' } }),
    }),
    /Kernel 进程意外退出/,
  );

  await withRecordedProcessKill(async (signalCalls) => {
    await fakeT.runAfter();
    assert.deepEqual(signalCalls, [], '绝不应对裸进程号发任何结束信号');
    assert.deepEqual(exitedHandle.killCalls, [], '已退出的句柄也不应再调用 child.kill');
    assert.deepEqual(launcherChild.killCalls, [], '已退出的启动器子进程句柄也不应再调用 child.kill');
  });

  assert.equal(fakeT.diagnostics.length, 1);
  assert.match(fakeT.diagnostics[0], new RegExp(`reused-pid-launcher:${process.pid}\\(exitCode=1,signal=null,probeAlive=true\\)`));
  assert.equal(fs.existsSync(root), false);
});

test('句柄未退出时：只通过句柄结束、等到 exit 事件、测试因兜底而红且错误含标签', async () => {
  const fakeT = createFakeTestContext();
  const cleanup = getTestCleanup(fakeT);

  const stuckHandle = Object.assign(new EventEmitter(), {
    pid: process.pid,
    exitCode: null,
    signalCode: null,
    killCalls: [],
    kill(signal) {
      this.killCalls.push(signal);
      setTimeout(() => {
        this.signalCode = signal ?? 'SIGKILL';
        this.emit('exit', null, this.signalCode);
      }, 20);
      return true;
    },
  });
  cleanup.trackChild('stuck-child-tag', stuckHandle, { expectStopped: true });

  await withRecordedProcessKill(async (signalCalls) => {
    await assert.rejects(
      fakeT.runAfter(),
      (err) => {
        assert.match(err.message, /stuck-child-tag/);
        return true;
      },
    );
    assert.deepEqual(stuckHandle.killCalls, ['SIGKILL'], '应通过子进程句柄发送 SIGKILL');
    assert.deepEqual(signalCalls, [], '绝不应对裸进程号调用结束信号');
  });
});

test('一个收尾项抛错时：其余项照常执行，临时目录最后删除', async () => {
  const fakeT = createFakeTestContext();
  const cleanup = getTestCleanup(fakeT);
  const order = [];

  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'af-cleanup-unit-'));
  cleanup.addTempDir(dir);

  cleanup.addPreStop('second-prestop-runs-after-first-throws', () => {
    assert.equal(fs.existsSync(dir), true, '临时目录不得在前置停止完成前被删');
    order.push('prestop-ok');
  });
  cleanup.addPreStop('first-prestop-throws', () => {
    order.push('prestop-throw');
    throw new Error('boom-from-prestop');
  });

  const handle = Object.assign(new EventEmitter(), {
    pid: 999999,
    exitCode: null,
    signalCode: null,
    kill(signal) {
      assert.equal(fs.existsSync(dir), true, '临时目录不得在子进程结束前被删');
      order.push(`child-kill:${signal}`);
      this.signalCode = signal ?? 'SIGKILL';
      queueMicrotask(() => this.emit('exit', null, this.signalCode));
      return true;
    },
  });
  cleanup.trackChild('later-child', handle, { expectStopped: false });

  await withRecordedProcessKill(async (signalCalls) => {
    await assert.rejects(
      fakeT.runAfter(),
      /boom-from-prestop/,
    );
    assert.deepEqual(signalCalls, []);
  });

  assert.deepEqual(order, ['prestop-throw', 'prestop-ok', 'child-kill:SIGKILL']);
  assert.equal(fs.existsSync(dir), false, '其余项全部跑完后，临时目录必须已被删除');
});

test('源码守卫：packages/desktop/test/ 下除 probe(0) 外不出现对裸进程号发信号的调用', () => {
  const testDir = path.dirname(fileURLToPath(import.meta.url));
  const files = collectTestFiles(testDir);
  assert.ok(files.length > 0, '应扫描到 packages/desktop/test/ 下的测试文件');

  const violations = [];
  for (const file of files) {
    const source = fs.readFileSync(file, 'utf8');
    const hits = findUnsafeProcessKillCalls(source);
    for (const hit of hits) {
      violations.push(`${path.relative(testDir, file)}:${hit.line} -> ${hit.callText}`);
    }
  }
  assert.deepEqual(
    violations,
    [],
    `发现禁止的裸进程号发信号调用（仅允许第二个参数为 0 的存活探测）：\n${violations.join('\n')}`,
  );
});
