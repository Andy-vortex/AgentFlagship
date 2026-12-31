// 共用的桌面端测试收尾管理器：
// 1) 同一个 TestContext 共享一个 t.after 钩子，分阶段执行：前置停止（如 restarter / 本地 server）
//    -> 停止所有已登记的启动器 -> 按句柄核对并兜底结束未退出的子进程 -> 删除临时目录。
// 2) 有句柄的子进程以句柄（exitCode / signalCode / exit 事件）为唯一依据，绝不对裸进程号发结束信号。
// 3) 每个登记项各自 try/catch 隔离，前一个抛错绝不阻止后一个执行。
// 4) 兜底发生时不会悄悄吞掉，而是抛出包含具体标签与进程号的错误让测试变红。
import { spawn as nodeSpawn } from 'node:child_process';
import fs from 'node:fs';
import { KernelLauncher } from '../../src/kernel-launch.ts';

export function removeTree(dir) {
  fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}

/**
 * 仅作存活探测（信号 0），绝不用于决定结束谁，也不能单凭它判测试红（进程号可能已被系统复用）。
 */
export function isProcessAlive(pid) {
  if (typeof pid !== 'number' || !Number.isInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return error.code === 'EPERM';
  }
}

function hasHandleExited(child) {
  return !child || child.exitCode !== null || child.signalCode !== null;
}

function waitForHandleExit(child, timeoutMs = 2000) {
  if (hasHandleExited(child)) return Promise.resolve(true);
  return new Promise((resolve) => {
    let settled = false;
    const done = (exited) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (typeof child.off === 'function') {
        child.off('exit', onExit);
        child.off('close', onClose);
      } else if (typeof child.removeListener === 'function') {
        child.removeListener('exit', onExit);
        child.removeListener('close', onClose);
      }
      resolve(exited);
    };
    const onExit = () => done(true);
    const onClose = () => {
      if (hasHandleExited(child)) done(true);
    };
    const timer = setTimeout(() => {
      done(hasHandleExited(child));
    }, timeoutMs);
    if (typeof timer.unref === 'function') timer.unref();
    if (typeof child.once === 'function') {
      child.once('exit', onExit);
      child.once('close', onClose);
    }
    if (hasHandleExited(child)) done(true);
  });
}

function killByHandle(child) {
  if (hasHandleExited(child)) return;
  try {
    child.kill('SIGKILL');
  } catch {
    // ignore
  }
}

const cleanupsByTest = new WeakMap();

export function getTestCleanup(t) {
  let cleanup = cleanupsByTest.get(t);
  if (cleanup) return cleanup;

  const preStops = [];
  const launchers = [];
  const directChildren = [];
  const tempDirs = [];

  cleanup = {
    addPreStop(label, fn) {
      preStops.push({ label, fn });
    },

    addTempDir(dir) {
      tempDirs.push(dir);
    },

    /**
     * 创建一个受收尾管理器托管的 KernelLauncher：
     * 自动记录该启动器通过 spawn 起过的每一个子进程句柄，并在收尾阶段统一停止与按句柄核对。
     */
    createLauncher(label, options, { reportPids = false } = {}) {
      const spawned = [];
      const launcherOptions = { ...options };
      const baseSpawn = launcherOptions.spawn ?? nodeSpawn;
      launcherOptions.spawn = (command, args, spawnOpts) => {
        const child = baseSpawn(command, args, spawnOpts);
        spawned.push({ label, child, pid: child?.pid });
        return child;
      };
      const launcher = new KernelLauncher(launcherOptions);
      launchers.push({ label, launcher, spawned, reportPids });
      return launcher;
    },

    /**
     * 登记一个直接由 spawn 启动的子进程句柄；收尾时仅依据句柄状态判断是否已退出，
     * 仍未退出则仅通过句柄强杀并等待句柄的 exit 事件；
     * 当 expectStopped=true 时，触发兜底强杀会使测试变红。
     */
    trackChild(label, child, { expectStopped = false } = {}) {
      directChildren.push({ label, child, pid: child?.pid, expectStopped });
    },

    /** 返回本测试中已记录的子进程登记项（用于日志或断言校验） */
    getTrackedPids() {
      const result = [];
      for (const item of launchers) {
        for (const entry of item.spawned) {
          if (typeof entry.pid === 'number' && entry.pid > 0) {
            result.push({ label: entry.label, pid: entry.pid });
          }
        }
      }
      for (const entry of directChildren) {
        if (typeof entry.pid === 'number' && entry.pid > 0) {
          result.push({ label: entry.label, pid: entry.pid });
        }
      }
      return result;
    },
  };

  t.after(async () => {
    const errors = [];

    // 阶段 1：先停前置依赖（restarter、临时 HTTP/TCP server 等），防止收尾期间拉起新进程
    for (const item of [...preStops].reverse()) {
      try {
        await item.fn();
      } catch (error) {
        errors.push(new Error(`收尾失败（${item.label}）: ${error?.message ?? String(error)}`, { cause: error }));
      }
    }

    // 阶段 2：逐个停止所有登记的 KernelLauncher，并在 stop() 后仅按句柄核对其起过的所有子进程
    const reportedPids = [];
    for (const item of [...launchers].reverse()) {
      try {
        await item.launcher.stop();
      } catch (error) {
        errors.push(new Error(`收尾停止 ${item.label} 抛错: ${error?.message ?? String(error)}`, { cause: error }));
      }

      for (const entry of item.spawned) {
        if (typeof entry.pid !== 'number' || entry.pid <= 0) continue;
        if (!hasHandleExited(entry.child)) {
          killByHandle(entry.child);
          const exitedAfterKill = await waitForHandleExit(entry.child, 2000);
          const status = exitedAfterKill ? '已通过句柄兜底强杀并收到 exit' : '通过句柄兜底强杀后仍未收到 exit';
          errors.push(
            new Error(`收尾兜底：${item.label} 的子进程 (pid=${entry.pid}) 在 stop() 后仍未退出，${status}`),
          );
        }
        if (item.reportPids) {
          const handleState = hasHandleExited(entry.child)
            ? `exitCode=${entry.child.exitCode},signal=${entry.child.signalCode}`
            : 'handle-still-open';
          reportedPids.push(`${item.label}:${entry.pid}(${handleState},probeAlive=${isProcessAlive(entry.pid)})`);
        }
      }
    }
    if (reportedPids.length > 0 && typeof t.diagnostic === 'function') {
      t.diagnostic(`收尾核对已起子进程: ${reportedPids.join(', ')}`);
    }

    // 阶段 3：仅按句柄停止并校验直接 spawn 的子进程
    for (const entry of [...directChildren].reverse()) {
      if (hasHandleExited(entry.child)) continue;
      killByHandle(entry.child);
      const exitedAfterKill = await waitForHandleExit(entry.child, 2000);
      if (!exitedAfterKill) {
        errors.push(new Error(`收尾兜底：直接子进程 ${entry.label} (pid=${entry.pid}) 通过句柄强杀后仍未收到 exit`));
      } else if (entry.expectStopped) {
        errors.push(new Error(`收尾兜底：直接子进程 ${entry.label} (pid=${entry.pid}) 未在测试中退出，已通过句柄强杀`));
      }
    }

    // 阶段 4：所有受控子进程确认退出之后，再逐个删除临时目录
    for (const dir of [...tempDirs].reverse()) {
      try {
        removeTree(dir);
      } catch (error) {
        errors.push(new Error(`收尾删除临时目录失败 (${dir}): ${error?.message ?? String(error)}`, { cause: error }));
      }
    }

    if (errors.length === 1) {
      throw errors[0];
    }
    if (errors.length > 1) {
      throw new AggregateError(errors, `收尾阶段发生 ${errors.length} 个错误：\n${errors.map((e) => `- ${e.message}`).join('\n')}`);
    }
  });

  cleanupsByTest.set(t, cleanup);
  return cleanup;
}
