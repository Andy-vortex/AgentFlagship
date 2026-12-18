import test from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { setTimeout as delay } from 'node:timers/promises';
import { PtyManager } from '../src/pty/pty-manager.js';

// node-pty looks child_process.fork and worker_threads.Worker up on these module objects at call
// time, so replacing the properties here is seen by node-pty without touching node-pty itself.
const require = createRequire(import.meta.url);
const childProcess = require('node:child_process') as typeof import('node:child_process');
const workerThreads = require('node:worker_threads') as typeof import('node:worker_threads');

const PTYS = 20;
const AT_ONCE = 4;
// node-pty's console-list helper gives up after 5 s and only then kills the shell's PID, so a
// stale kill can only be seen by watching for longer than that after the last exit.
const STALE_KILL_WINDOW_MS = 6_500;

function count(name: string): number {
  return process.getActiveResourcesInfo().filter((entry) => entry === name).length;
}

test('Windows: 自然退出的伪终端只关闭控制台，不 fork 进程列表助手、不杀旧 PID、不留工作线程和管道', {
  skip: process.platform !== 'win32' ? 'Windows ConPTY only' : false,
  timeout: 120_000,
}, async () => {
  const forks: string[] = [];
  const kills: number[] = [];
  const workers: Array<{ exited: boolean }> = [];
  const originalFork = childProcess.fork;
  const originalKill = process.kill;
  const OriginalWorker = workerThreads.Worker;
  // Active pipe and process handles before any pty exists; the drained output sockets, the input
  // socket and any helper process must all be gone again afterwards.
  const pipesBefore = count('PipeWrap');
  const processesBefore = count('ProcessWrap');
  childProcess.fork = ((modulePath: string | URL, ...rest: unknown[]) => {
    forks.push(String(modulePath));
    return (originalFork as (...args: unknown[]) => unknown)(modulePath, ...rest);
  }) as typeof childProcess.fork;
  process.kill = ((pid: number, signal?: string | number) => {
    kills.push(pid);
    return originalKill.call(process, pid, signal);
  }) as typeof process.kill;
  // process.getActiveResourcesInfo() does not list worker threads (checked on Node 24), so the
  // workers node-pty starts to drain each output pipe are counted here and must each exit.
  workerThreads.Worker = class extends OriginalWorker {
    constructor(...args: ConstructorParameters<typeof OriginalWorker>) {
      super(...args);
      const entry = { exited: false };
      workers.push(entry);
      this.once('exit', () => { entry.exited = true; });
    }
  } as typeof OriginalWorker;
  try {
    const pool = new PtyManager();
    const pids: number[] = [];
    for (let start = 0; start < PTYS; start += AT_ONCE) {
      await Promise.all(Array.from({ length: Math.min(AT_ONCE, PTYS - start) }, async () => {
        const closed = Promise.withResolvers<number>();
        const handle = await pool.spawnProcess({
          command: process.execPath,
          args: ['-e', 'process.stdout.write("bye")'],
          cwd: process.cwd(),
          onData() {},
          onExit() {},
          onClosed: (code) => closed.resolve(code),
        });
        assert.equal(handle.mode, 'node-pty');
        assert.ok(handle.pid && handle.pid > 0);
        pids.push(handle.pid);
        assert.equal(await closed.promise, 0);
        assert.equal(pool.has(handle.id), false);
      }));
    }
    const lastExit = Date.now();
    const deadline = lastExit + 30_000;
    while (Date.now() < deadline && (
      workers.some((entry) => !entry.exited) || count('PipeWrap') > pipesBefore || count('ProcessWrap') > processesBefore
    )) {
      await delay(100);
    }
    const waitedFor = Date.now() - lastExit;
    if (waitedFor < STALE_KILL_WINDOW_MS) await delay(STALE_KILL_WINDOW_MS - waitedFor);

    assert.deepEqual(forks.filter((file) => file.includes('conpty_console_list_agent')), []);
    assert.deepEqual(kills.filter((pid) => pids.includes(pid)), []);
    assert.equal(pids.length, PTYS);
    assert.equal(workers.length, PTYS, 'one output worker per pty');
    assert.equal(workers.filter((entry) => !entry.exited).length, 0, 'output workers still running');
    assert.equal(count('PipeWrap'), pipesBefore, 'pipe handles left open');
    assert.equal(count('ProcessWrap'), processesBefore, 'child process handles left open');
  } finally {
    childProcess.fork = originalFork;
    process.kill = originalKill;
    workerThreads.Worker = OriginalWorker;
  }
});
