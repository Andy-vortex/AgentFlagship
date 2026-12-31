// 共用的桌面端测试收尾管理器：
// 1) 同一个 TestContext 共享一个 t.after 钩子，分阶段执行：前置停止（如 restarter / 本地 server）
//    -> 停止所有已登记的启动器与子进程 -> 校验并按进程号兜底强杀未退出的子进程 -> 删除临时目录。
// 2) 每个登记项各自 try/catch 隔离，前一个抛错绝不阻止后一个执行。
// 3) 兜底发生时不会悄悄吞掉，而是抛出包含具体标签与进程号的错误让测试变红。
import { spawn as nodeSpawn } from 'node:child_process';
import fs from 'node:fs';
import { KernelLauncher } from '../../src/kernel-launch.ts';

export function removeTree(dir) {
  fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}

export function isProcessAlive(pid) {
  if (typeof pid !== 'number' || !Number.isInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return error.code === 'EPERM';
  }
}

async function waitUntilExited(entry, timeoutMs = 2000) {
  const { child, pid } = entry;
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const childDone = !child || child.exitCode !== null || child.signalCode !== null;
    if (childDone && !isProcessAlive(pid)) return true;
    await new Promise((r) => setTimeout(r, 25));
  }
  const childDone = !child || child.exitCode !== null || child.signalCode !== null;
  return childDone && !isProcessAlive(pid);
}

function forceKillEntry(entry) {
  if (entry.child && entry.child.exitCode === null && entry.child.signalCode === null) {
    try {
      entry.child.kill('SIGKILL');
    } catch {
      // ignore
    }
  }
  if (typeof entry.pid === 'number' && entry.pid > 0 && isProcessAlive(entry.pid)) {
    try {
      process.kill(entry.pid, 'SIGKILL');
    } catch {
      // ignore
    }
  }
}

const cleanupsByTest = new WeakMap();

export function getTestCleanup(t) {
  let cleanup = cleanupsByTest.get(t);
  if (cleanup) return cleanup;

  const preStops = [];
  const launchers = [];
  const directChildren = [];
  const pidResolvers = [];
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
     * 自动记录该启动器通过 spawn 起过的每一个真实子进程及其 PID，并在收尾阶段统一停止与校验。
     */
    createLauncher(label, options, { reportPids = false } = {}) {
      const spawned = [];
      const launcherOptions = { ...options };
      if (!launcherOptions.spawn) {
        launcherOptions.spawn = (command, args, spawnOpts) => {
          const child = nodeSpawn(command, args, spawnOpts);
          spawned.push({ label, child, pid: child.pid });
          return child;
        };
      }
      const launcher = new KernelLauncher(launcherOptions);
      launchers.push({ label, launcher, spawned, reportPids });
      return launcher;
    },

    /**
     * 登记一个直接由 spawn 启动的子进程；默认认为它应当在测试结束前已退出，
     * 收尾时若仍存活会强杀；当 expectStopped=true 时，触发兜底强杀会使测试变红。
     */
    trackChild(label, child, { expectStopped = false } = {}) {
      directChildren.push({ label, child, pid: child.pid, expectStopped });
    },

    /**
     * 登记一个延迟解析的 PID（例如子进程再拉起的孙子进程），用于收尾阶段校验与兜底。
     */
    trackPid(label, resolvePid) {
      pidResolvers.push({ label, resolvePid });
    },

    /** 返回本测试中已记录的全部子进程 PID（用于日志或断言校验） */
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
      for (const item of pidResolvers) {
        const pid = item.resolvePid();
        if (typeof pid === 'number' && pid > 0) {
          result.push({ label: item.label, pid });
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

    // 阶段 2：逐个停止所有登记的 KernelLauncher，并在 stop() 后校验其起过的所有子进程都已退出
    const reportedPids = [];
    for (const item of [...launchers].reverse()) {
      try {
        await item.launcher.stop();
      } catch (error) {
        errors.push(new Error(`收尾停止 ${item.label} 抛错: ${error?.message ?? String(error)}`, { cause: error }));
      }

      for (const entry of item.spawned) {
        if (typeof entry.pid !== 'number' || entry.pid <= 0) continue;
        const alreadyExited = entry.child.exitCode !== null || entry.child.signalCode !== null;
        const exitedCleanly = alreadyExited && await waitUntilExited(entry, 2000);
        if (!exitedCleanly) {
          forceKillEntry(entry);
          const goneAfterKill = await waitUntilExited(entry, 2000);
          const status = goneAfterKill ? '已按进程号兜底强杀' : '兜底强杀后仍存活';
          errors.push(
            new Error(`收尾兜底：${item.label} 的子进程 (pid=${entry.pid}) 在 stop() 后仍未退出，${status}`),
          );
        }
        if (item.reportPids) {
          reportedPids.push(`${item.label}:${entry.pid}(alive=${isProcessAlive(entry.pid)})`);
        }
      }
    }
    if (reportedPids.length > 0 && typeof t.diagnostic === 'function') {
      t.diagnostic(`收尾核对已起子进程: ${reportedPids.join(', ')}`);
    }

    // 阶段 3：停止并校验直接 spawn 的子进程
    for (const entry of [...directChildren].reverse()) {
      const stillRunning = (entry.child.exitCode === null && entry.child.signalCode === null) || isProcessAlive(entry.pid);
      if (!stillRunning) continue;
      forceKillEntry(entry);
      const gone = await waitUntilExited(entry, 2000);
      if (!gone) {
        errors.push(new Error(`收尾兜底：直接子进程 ${entry.label} (pid=${entry.pid}) 强杀后仍存活`));
      } else if (entry.expectStopped) {
        errors.push(new Error(`收尾兜底：直接子进程 ${entry.label} (pid=${entry.pid}) 未在测试中退出，已强杀`));
      }
    }

    // 阶段 4：校验通过 PID 追踪的孙子进程（如嵌套测试里的 fake-kernel）
    for (const item of [...pidResolvers].reverse()) {
      let pid;
      try {
        pid = item.resolvePid();
      } catch {
        continue;
      }
      if (typeof pid !== 'number' || pid <= 0) continue;
      const exited = await waitUntilExited({ child: null, pid }, 2000);
      if (!exited) {
        forceKillEntry({ child: null, pid });
        const gone = await waitUntilExited({ child: null, pid }, 2000);
        const status = gone ? '已按进程号兜底强杀' : '兜底强杀后仍存活';
        errors.push(new Error(`收尾兜底：${item.label} (pid=${pid}) 仍存活，${status}`));
      }
    }

    // 阶段 5：所有进程确认退出之后，再逐个删除临时目录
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
