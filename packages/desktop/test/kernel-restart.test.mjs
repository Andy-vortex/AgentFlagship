import assert from 'node:assert/strict';
import test from 'node:test';
import { DEFAULT_RESTART_POLICY, KernelRestarter, MANUAL_RETRY_REASON, describeKernelExit } from '../src/kernel-restart.ts';

function harness({ starts = [], policy } = {}) {
  let now = 0;
  const timers = [];
  const statuses = [];
  const stopped = [];
  let calls = 0;
  const restarter = new KernelRestarter({
    start: async () => {
      const outcome = starts[calls++] ?? 'ok';
      if (outcome === 'fail') throw new Error('启动失败');
      return { port: 3001 + calls };
    },
    stopStarted: (result) => { stopped.push(result); },
    onStatus: (status, result) => statuses.push(result ? { ...status, port: result.port } : status),
    policy,
    now: () => now,
    schedule: (fn, ms) => {
      const timer = { fn, ms, cancelled: false, cancel() { this.cancelled = true; } };
      timers.push(timer);
      return timer;
    },
  });
  return {
    restarter, statuses, timers, stopped,
    get calls() { return calls; },
    advance(ms) { now += ms; },
    async fire() {
      const timer = timers.find(t => !t.cancelled && !t.fired);
      assert.ok(timer, 'expected a scheduled restart');
      timer.fired = true;
      now += timer.ms;
      timer.fn();
      for (let i = 0; i < 5; i++) await Promise.resolve();
    },
  };
}

test('意外退出后按退避延迟重启，成功后报告已恢复', async () => {
  const h = harness();
  h.restarter.handleUnexpectedExit('code=1');
  assert.deepEqual(h.statuses[0], { state: 'restarting', attempt: 1, maxAttempts: 3, delayMs: 1000, reason: 'code=1' });
  assert.equal(h.calls, 0, 'waits for the delay before starting');
  await h.fire();
  assert.equal(h.calls, 1);
  assert.deepEqual(h.statuses[1], { state: 'restarted', attempt: 1, port: 3002 });
});

test('窗口期内连续失败时逐步拉长间隔，超过上限后放弃并说明原因', async () => {
  const h = harness({ starts: ['fail', 'fail', 'fail'] });
  h.restarter.handleUnexpectedExit('code=1');
  await h.fire();
  await h.fire();
  await h.fire();
  assert.deepEqual(h.timers.map(t => t.ms), [1000, 3000, 10000]);
  const last = h.statuses.at(-1);
  assert.equal(last.state, 'gave-up');
  assert.equal(last.attempts, 3);
  assert.match(last.reason, /启动失败/);
  assert.equal(h.timers.length, 3, 'no further restart is scheduled');
  h.restarter.handleUnexpectedExit('code=1');
  assert.equal(h.timers.length, 3, 'stays given up until the user retries');
});

test('重启成功后又崩溃，计入同一时间窗；窗口过后重新计数', async () => {
  const h = harness();
  for (let i = 0; i < 3; i++) {
    h.restarter.handleUnexpectedExit('code=1');
    await h.fire();
  }
  h.restarter.handleUnexpectedExit('code=1');
  assert.equal(h.statuses.at(-1).state, 'gave-up');

  const later = harness();
  for (let i = 0; i < 3; i++) {
    later.restarter.handleUnexpectedExit('code=1');
    await later.fire();
    later.advance(DEFAULT_RESTART_POLICY.windowMs);
  }
  later.restarter.handleUnexpectedExit('code=1');
  assert.equal(later.statuses.at(-1).state, 'restarting');
  assert.equal(later.timers.at(-1).ms, 1000, 'an old crash does not lengthen the delay');
});

test('用户在放弃后点击重试会立即再试一次', async () => {
  const h = harness({ starts: ['fail', 'fail', 'fail', 'ok'] });
  h.restarter.handleUnexpectedExit('code=1');
  await h.fire(); await h.fire(); await h.fire();
  assert.equal(h.statuses.at(-1).state, 'gave-up');
  h.restarter.retry();
  assert.equal(h.timers.at(-1).ms, 0);
  await h.fire();
  assert.equal(h.statuses.at(-1).state, 'restarted');
});

test('主动退出取消待执行的重启，之后的退出事件不再触发重启', async () => {
  const h = harness();
  h.restarter.handleUnexpectedExit('code=1');
  h.restarter.stop();
  assert.equal(h.timers[0].cancelled, true);
  h.restarter.handleUnexpectedExit('code=1');
  h.restarter.retry();
  assert.equal(h.timers.length, 1);
  assert.equal(h.calls, 0);
});

test('启动进行中时主动退出：新启动的内核被立即停止，不报告恢复', async () => {
  let release;
  const statuses = [];
  const stopped = [];
  const timers = [];
  const restarter = new KernelRestarter({
    start: () => new Promise(resolve => { release = resolve; }),
    stopStarted: (r) => { stopped.push(r); },
    onStatus: (s) => statuses.push(s.state),
    now: () => 0,
    schedule: (fn, _ms) => { const t = { cancel() {} }; timers.push(() => fn()); return t; },
  });
  restarter.handleUnexpectedExit('code=1');
  timers[0]();
  restarter.handleUnexpectedExit('code=1');
  assert.equal(timers.length, 1, 'a second exit report during a restart is ignored');
  restarter.stop();
  release({ port: 1 });
  for (let i = 0; i < 5; i++) await Promise.resolve();
  assert.deepEqual(stopped, [{ port: 1 }]);
  assert.deepEqual(statuses, ['restarting']);
});

test('退出原因描述：POSIX 信号与 Windows 状态码', () => {
  assert.equal(describeKernelExit(1, null, 'linux'), '退出码 1');
  assert.equal(describeKernelExit(null, 'SIGKILL', 'darwin'), '被系统信号 SIGKILL 结束');
  assert.equal(describeKernelExit(3221225477, null, 'win32'), '退出码 0xC0000005');
  assert.equal(describeKernelExit(1, null, 'win32'), '退出码 1');
});

test('手动重试只在已放弃时生效：内核在运行、正在等待或正在重启时都不会再起一个', async () => {
  let release;
  const timers = [];
  const restarter = new KernelRestarter({
    start: () => new Promise(resolve => { release = resolve; }),
    onStatus: () => {},
    now: () => 0,
    schedule: (fn, ms) => { const t = { fn, ms, cancel() {} }; timers.push(t); return t; },
  });
  assert.equal(restarter.canRetry, false, 'running kernel');
  assert.equal(restarter.retry(), false);
  restarter.handleUnexpectedExit('code=1');
  assert.equal(restarter.canRetry, false, 'restart pending');
  assert.equal(restarter.retry(), false);
  timers[0].fn();
  assert.equal(restarter.canRetry, false, 'restart in progress');
  assert.equal(restarter.retry(), false);
  release({ port: 1 });
  for (let i = 0; i < 5; i++) await Promise.resolve();
  assert.equal(restarter.canRetry, false, 'restarted kernel is running');
  assert.equal(restarter.retry(), false);
  assert.equal(timers.length, 1);
});

test('放弃后的手动重试清空计数：之后又要连续失败满上限才会再次放弃', async () => {
  const h = harness({ starts: ['fail', 'fail', 'fail', 'fail', 'fail', 'fail'] });
  h.restarter.handleUnexpectedExit('code=1');
  await h.fire(); await h.fire(); await h.fire();
  assert.equal(h.statuses.at(-1).state, 'gave-up');
  assert.equal(h.restarter.canRetry, true);
  assert.equal(h.restarter.retry(), true);
  assert.equal(h.restarter.canRetry, false);
  assert.deepEqual(h.statuses.at(-1), { state: 'restarting', attempt: 1, maxAttempts: 3, delayMs: 0, reason: MANUAL_RETRY_REASON });
  await h.fire();
  assert.equal(h.statuses.at(-1).state, 'restarting', 'first failure after a retry is retried again');
  assert.equal(h.statuses.at(-1).attempt, 2);
  await h.fire(); await h.fire();
  assert.equal(h.statuses.at(-1).state, 'gave-up');
  assert.equal(h.statuses.at(-1).attempts, 3);
  assert.equal(h.calls, 6);
});

test('暂停自动重启（系统结束会话）：不重启、不报告，之后仍可手动重试；退出应用后不能', async () => {
  const h = harness();
  assert.equal(h.restarter.suspend(), true);
  assert.equal(h.timers.length, 0);
  assert.deepEqual(h.statuses, []);
  h.restarter.handleUnexpectedExit('code=1');
  assert.equal(h.timers.length, 0, 'a suspended restarter does not restart on its own');
  assert.equal(h.restarter.suspend(), false, 'already suspended');
  assert.equal(h.restarter.retry(), true);
  await h.fire();
  assert.equal(h.statuses.at(-1).state, 'restarted');

  const quitting = harness();
  quitting.restarter.suspend();
  quitting.restarter.stop();
  assert.equal(quitting.restarter.canRetry, false);
  assert.equal(quitting.restarter.retry(), false);
  assert.equal(quitting.timers.length, 0);
});

test('暂停只在内核本来该运行时生效：重启进行中不打断', () => {
  const h = harness();
  h.restarter.handleUnexpectedExit('code=1');
  assert.equal(h.restarter.suspend(), false, 'a pending restart is left alone');
  assert.equal(h.timers.length, 1);
});
