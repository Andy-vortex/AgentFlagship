import assert from 'node:assert/strict';
import http from 'node:http';
import net from 'node:net';
import { describe, it } from 'node:test';
import { startKernel, type Kernel } from '../src/kernel.js';
import { upgrade } from '../src/ws-client.js';

// A clean stop (process.md, Shutdown) finishes in bounded time whatever clients still hold open:
// a TCP connection that never sent a byte (browsers keep one in their pool after a page load), a
// keep-alive connection after one complete request, and a WebSocket. The kernel must not wait for
// the clients to close them.
//
// The clean stop each platform has:
// - POSIX: SIGTERM, for every kernel.
// - Windows, a kernel under test that announces exit-when-stdin-closes: its stdin is closed.
// - Windows, the repository's TypeScript kernel: its Node IPC channel is disconnected (the parent
//   went away), as the desktop app's channel does; kill() there would end it at once without any
//   clean-up and prove nothing.

const STOP_WITHIN_MS = 5000;

const windows = process.platform === 'win32';
const features = (process.env.AO_KERNEL_FEATURES ?? '').split(',').map(f => f.trim());
const underTest = !!process.env.AO_KERNEL_CMD;
const stdinStop = underTest && features.includes('exit-when-stdin-closes');
const stopPath = !windows ? 'SIGTERM' : stdinStop ? 'stdin closed' : underTest ? undefined : 'IPC disconnect';
const skip = stopPath ? false : 'on Windows a kernel under test needs exit-when-stdin-closes for a clean stop';

function start(t: Parameters<typeof startKernel>[0]): Promise<Kernel> {
  return startKernel(t, { ipc: stopPath === 'IPC disconnect' });
}

function requestStop(kernel: Kernel): void {
  if (stopPath === 'SIGTERM') process.kill(kernel.pid, 'SIGTERM');
  else if (stopPath === 'stdin closed') kernel.closeStdin();
  else kernel.disconnect();
}

/** Requests a clean stop and resolves with the exit code and the time it took, or 'timeout'. */
async function stopAndTime(kernel: Kernel): Promise<{ code: number | null | 'timeout'; ms: number }> {
  const startedAt = performance.now();
  requestStop(kernel);
  let timer: NodeJS.Timeout | undefined;
  const code = await Promise.race([
    kernel.exited,
    new Promise<'timeout'>(r => { timer = setTimeout(() => r('timeout'), STOP_WITHIN_MS); }),
  ]);
  clearTimeout(timer);
  return { code, ms: Math.round(performance.now() - startedAt) };
}

function closedPromise(socket: net.Socket): Promise<void> {
  return new Promise(resolve => {
    if (socket.destroyed) resolve();
    else socket.once('close', () => resolve());
  });
}

describe('shutdown with client connections still open', { skip }, () => {
  it('without client connections a clean stop exits 0 in bounded time', async t => {
    const kernel = await start(t);
    assert.equal((await kernel.api<any>('GET /api/health')).status, 200);
    const { code, ms } = await stopAndTime(kernel);
    t.diagnostic(`stop path: ${stopPath}; exited after ${ms} ms with ${code}`);
    assert.equal(code, 0, `the kernel exits 0 within ${STOP_WITHIN_MS} ms of ${stopPath} (took ${ms} ms)\n` + kernel.output());
  });

  it('an unused TCP connection, a used keep-alive connection and a WebSocket do not hold the exit; the kernel closes them', async t => {
    const kernel = await start(t);
    const opened: net.Socket[] = [];
    t.after(() => { for (const socket of opened) socket.destroy(); });

    // 1. A TCP connection that never sends a byte.
    const unused = net.connect(kernel.port, '127.0.0.1');
    unused.on('error', () => {});
    opened.push(unused);
    await new Promise<void>((resolve, reject) => { unused.once('connect', resolve); unused.once('error', reject); });
    const unusedClosed = closedPromise(unused);

    // 2. A keep-alive connection after one complete request, left in the agent's pool.
    const agent = new http.Agent({ keepAlive: true, maxSockets: 1 });
    t.after(() => agent.destroy());
    const used = await new Promise<net.Socket>((resolve, reject) => {
      const request = http.get({ host: '127.0.0.1', port: kernel.port, path: '/api/health', agent,
        headers: { Authorization: 'Bearer ' + kernel.token } }, response => {
        assert.equal(response.statusCode, 200);
        const socket = response.socket;
        response.resume();
        response.once('end', () => resolve(socket));
      });
      request.once('error', reject);
    });
    used.on('error', () => {});
    opened.push(used);
    const usedClosed = closedPromise(used);
    // The response is complete and the connection stays open for the next request.
    await new Promise(r => setImmediate(r));
    assert.equal(used.destroyed, false, 'the keep-alive connection is still open before the stop');

    // 3. A WebSocket.
    const ws = await upgrade(kernel.port, { origin: kernel.base, protocols: ['agentflagship.v1', 'auth.' + kernel.token] });
    assert.equal(ws.status, 101);
    t.after(() => ws.socket!.close());
    const wsClosed = ws.socket!.closed;

    const { code, ms } = await stopAndTime(kernel);
    t.diagnostic(`stop path: ${stopPath}; exited after ${ms} ms with ${code}`);
    assert.equal(code, 0, `the kernel exits 0 within ${STOP_WITHIN_MS} ms of ${stopPath} although clients hold connections (took ${ms} ms)\n` + kernel.output());

    let timer: NodeJS.Timeout | undefined;
    const all = await Promise.race([
      Promise.all([unusedClosed, usedClosed, wsClosed]).then(() => 'closed' as const),
      new Promise<'open'>(r => { timer = setTimeout(() => r('open'), 2000); }),
    ]);
    clearTimeout(timer);
    assert.equal(all, 'closed', `every connection is closed from the kernel's side: unused ${unused.destroyed}, keep-alive ${used.destroyed}`);
  });
});
