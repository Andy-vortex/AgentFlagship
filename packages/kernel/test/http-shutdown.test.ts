import assert from 'node:assert/strict';
import { once } from 'node:events';
import http from 'node:http';
import { mkdirSync, mkdtempSync, realpathSync, rmSync } from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import { WebSocket, WebSocketServer } from 'ws';
import { closeHttpServer, SHUTDOWN_GRACE_MS, trackRequests } from '../src/http-shutdown.js';
import { CliScanner } from '../src/scanner/cli-scanner.js';
import { startKernelServer } from '../src/server.js';

/** A TCP connection that never sends a byte, as a browser keeps in its pool after a page load. */
async function unusedConnection(t: TestContext, port: number): Promise<{ socket: net.Socket; closed: Promise<void> }> {
  const socket = net.connect(port, '127.0.0.1');
  socket.on('error', () => {});
  t.after(() => socket.destroy());
  await once(socket, 'connect');
  return { socket, closed: new Promise(resolve => socket.once('close', () => resolve())) };
}

async function within<T>(promise: Promise<T>, ms: number): Promise<T | 'timeout'> {
  let timer: NodeJS.Timeout | undefined;
  const result = await Promise.race([promise, new Promise<'timeout'>(r => { timer = setTimeout(() => r('timeout'), ms); })]);
  clearTimeout(timer);
  return result;
}

async function plainServer(t: TestContext, handler: http.RequestListener = (_q, s) => s.end('ok')) {
  const server = http.createServer(handler);
  const requests = trackRequests(server);
  const wss = new WebSocketServer({ noServer: true });
  server.on('upgrade', (request, socket, head) => wss.handleUpgrade(request, socket, head, ws => wss.emit('connection', ws, request)));
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  t.after(() => { server.closeAllConnections(); server.close(); });
  return { server, wss, requests, port: (server.address() as net.AddressInfo).port };
}

test('kernel.close() completes while a client holds a connection that never sent a request', async t => {
  const root = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'af-shutdown-')));
  const saved = { HOME: process.env.HOME, USERPROFILE: process.env.USERPROFILE };
  process.env.HOME = root;
  process.env.USERPROFILE = root;
  t.after(() => {
    for (const [key, value] of Object.entries(saved)) if (value === undefined) delete process.env[key]; else process.env[key] = value;
    rmSync(root, { recursive: true, force: true });
  });
  t.mock.method(CliScanner.prototype, 'scanCliTools', async () => []);
  const workspace = path.join(root, 'project');
  mkdirSync(workspace);
  const kernel = await startKernelServer({ port: 0, workspacePath: workspace, dbPath: ':memory:' });
  const health = await fetch('http://127.0.0.1:' + kernel.port + '/api/health', { headers: { Authorization: 'Bearer ' + kernel.sessionToken } });
  assert.equal(health.status, 200);
  const unused = await unusedConnection(t, kernel.port);
  const startedAt = Date.now();
  const result = await within(kernel.close().then(() => 'closed' as const), SHUTDOWN_GRACE_MS + 3000);
  assert.equal(result, 'closed', 'close() must not wait for the client to drop its connection');
  assert.ok(Date.now() - startedAt < SHUTDOWN_GRACE_MS + 1000, `close() took ${Date.now() - startedAt} ms`);
  assert.equal(await within(unused.closed, 1000), undefined, 'the unused connection is closed from the server side');
});

test('closeHttpServer ends an unused connection, a kept-alive connection and a WebSocket without waiting out the grace', async t => {
  const { server, wss, requests, port } = await plainServer(t);
  const unused = await unusedConnection(t, port);
  const agent = new http.Agent({ keepAlive: true });
  t.after(() => agent.destroy());
  const kept = await new Promise<net.Socket>((resolve, reject) => {
    http.get({ host: '127.0.0.1', port, agent }, response => {
      const socket = response.socket;
      response.resume();
      response.once('end', () => resolve(socket));
    }).once('error', reject);
  });
  const keptClosed = new Promise<void>(resolve => kept.once('close', () => resolve()));
  const client = new WebSocket('ws://127.0.0.1:' + port);
  await once(client, 'open');
  const wsClosed = once(client, 'close');
  const startedAt = Date.now();
  await closeHttpServer(server, wss, requests, 10_000);
  assert.ok(Date.now() - startedAt < 2000, `nothing was being answered, so no grace is spent (took ${Date.now() - startedAt} ms)`);
  assert.equal(await within(Promise.all([unused.closed, keptClosed, wsClosed]).then(() => 'all'), 1000), 'all');
});

test('closeHttpServer lets a request being answered finish within the grace', async t => {
  let release!: () => void;
  const answering = new Promise<void>(resolve => { release = resolve; });
  let received!: () => void;
  const arrived = new Promise<void>(resolve => { received = resolve; });
  const { server, wss, requests, port } = await plainServer(t, (_request, response) => {
    received();
    void answering.then(() => response.end('finished'));
  });
  const reply = new Promise<string>((resolve, reject) => {
    http.get({ host: '127.0.0.1', port }, response => {
      let body = '';
      response.on('data', chunk => { body += chunk; });
      response.once('end', () => resolve(body));
    }).once('error', reject);
  });
  await arrived;
  const closing = closeHttpServer(server, wss, requests, 10_000);
  setTimeout(release, 300);
  assert.equal(await reply, 'finished', 'the answer is not cut off');
  assert.equal(await within(closing.then(() => 'closed'), 2000), 'closed');
});

test('closeHttpServer ends a request that is still unanswered when the grace is over', async t => {
  const { server, wss, requests, port } = await plainServer(t, () => { /* never answers */ });
  const reply = new Promise<string>(resolve => {
    http.get({ host: '127.0.0.1', port }, () => resolve('answered')).once('error', error => resolve('cut: ' + (error as NodeJS.ErrnoException).code));
  });
  await new Promise(r => setTimeout(r, 100));
  const startedAt = Date.now();
  await closeHttpServer(server, wss, requests, 300);
  const took = Date.now() - startedAt;
  assert.ok(took >= 250 && took < 2000, `the grace is waited out and no longer (took ${took} ms)`);
  assert.match(await reply, /^cut: /);
});
