import assert from 'node:assert/strict';
import http from 'node:http';
import net from 'node:net';
import { before, describe, it } from 'node:test';
import { operations, protocolVersion } from '../src/contract.js';
import { suiteKernel, type Kernel } from '../src/kernel.js';
import { upgrade } from '../src/ws-client.js';

const guarded = operations.filter(o => o.path.startsWith('/api/'));

function rawGet(port: number, path: string, headers: Record<string, string>): Promise<{ status: number; body: string }> {
  return new Promise((resolve, reject) => {
    const req = http.request({ host: '127.0.0.1', port, path, headers, setHost: false }, res => {
      let body = '';
      res.on('data', c => { body += c; });
      res.on('end', () => resolve({ status: res.statusCode ?? 0, body }));
    });
    req.on('error', reject);
    req.end();
  });
}

describe('access', () => {
  const ref = suiteKernel();
  let kernel: Kernel;
  before(() => { kernel = ref.kernel; });

  it('GET /api/health answers with a protocolVersion equal to the contract version', async () => {
    const { status, body, headers } = await kernel.api<any>('GET /api/health');
    assert.equal(status, 200);
    assert.equal(body.ok, true);
    assert.ok(Number.isInteger(body.protocolVersion) && body.protocolVersion >= 1);
    assert.equal(body.protocolVersion, protocolVersion);
    assert.equal(headers.get('cache-control'), 'no-store');
    assert.equal(headers.get('x-content-type-options'), 'nosniff');
    assert.equal(headers.get('x-frame-options'), 'DENY');
  });

  it('every /api route refuses a request without the session token, and with a wrong one', async () => {
    assert.ok(guarded.length > 70);
    for (const op of guarded) {
      const params = Object.fromEntries([...op.path.matchAll(/\{(\w+)\}/g)].map(m => [m[1], 'x']));
      for (const token of [null, 'wrong-token']) {
        const result = await kernel.api<any>(op.key, { params, token });
        assert.equal(result.status, 401, op.key + ' with token ' + token);
        assert.equal(result.headers.get('www-authenticate'), 'Bearer', op.key);
      }
    }
  });

  it('a request with another Host or a foreign Origin is refused with 403', async () => {
    const auth = 'Bearer ' + kernel.token;
    const ok = await rawGet(kernel.port, '/api/health', { Host: '127.0.0.1:' + kernel.port, Authorization: auth });
    assert.equal(ok.status, 200);
    const localhost = await rawGet(kernel.port, '/api/health', { Host: 'localhost:' + kernel.port, Authorization: auth });
    assert.equal(localhost.status, 200);
    for (const Host of ['example.invalid', '127.0.0.1:1', '0.0.0.0:' + kernel.port]) {
      const denied = await rawGet(kernel.port, '/api/health', { Host, Authorization: auth });
      assert.equal(denied.status, 403, Host);
      assert.equal(typeof JSON.parse(denied.body).error, 'string');
    }
    for (const Origin of ['null', 'https://example.invalid', 'http://127.0.0.1:1']) {
      const denied = await kernel.api<any>('GET /api/health', { headers: { Origin } });
      assert.equal(denied.status, 403, Origin);
      assert.equal(denied.headers.get('access-control-allow-origin'), null);
    }
    const same = await kernel.api<any>('GET /api/health', { headers: { Origin: kernel.base } });
    assert.equal(same.status, 200);
    assert.equal(same.headers.get('access-control-allow-origin'), kernel.base);
  });

  it('CORS preflight from the same origin is answered without the token', async () => {
    const response = await fetch(kernel.base + '/api/sessions', {
      method: 'OPTIONS', headers: { Origin: kernel.base, 'Access-Control-Request-Method': 'POST', 'Access-Control-Request-Headers': 'authorization,content-type' },
    });
    assert.equal(response.status, 204);
    assert.equal(response.headers.get('access-control-allow-origin'), kernel.base);
    assert.match(response.headers.get('access-control-allow-headers') ?? '', /Authorization/i);
  });

  it('WebSocket: /ws needs same Origin and the auth sub-protocol; only the public protocol is echoed', async () => {
    const origin = kernel.base;
    const good = ['agentflagship.v1', 'auth.' + kernel.token];
    assert.equal((await upgrade(kernel.port, { origin, protocols: ['agentflagship.v1'] })).status, 401);
    assert.equal((await upgrade(kernel.port, { origin, protocols: ['agentflagship.v1', 'auth.wrong'] })).status, 401);
    assert.equal((await upgrade(kernel.port, { origin })).status, 401);
    assert.equal((await upgrade(kernel.port, { origin: 'https://example.invalid', protocols: good })).status, 403);
    assert.equal((await upgrade(kernel.port, { protocols: good })).status, 403, 'Origin is required');
    assert.equal((await upgrade(kernel.port, { origin, protocols: good, host: 'example.invalid' })).status, 403);
    assert.equal((await upgrade(kernel.port, { origin, protocols: good, path: '/other' })).status, 404);
    const accepted = await upgrade(kernel.port, { origin, protocols: good });
    assert.equal(accepted.status, 101);
    assert.equal(accepted.protocol, 'agentflagship.v1');
    await accepted.socket!.close();
  });

  it('a client that resets the connection during a WebSocket handshake does not stop the kernel', async () => {
    const handshake = (origin: string, protocol: string) => `GET /ws HTTP/1.1\r\nHost: 127.0.0.1:${kernel.port}\r\nOrigin: ${origin}\r\n` +
      'Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n' +
      `Sec-WebSocket-Protocol: ${protocol}\r\n\r\n`;
    const texts = [handshake('https://example.invalid', 'agentflagship.v1'), handshake(kernel.base, 'agentflagship.v1, auth.' + kernel.token)];
    for (let round = 0; round < 50; round++) {
      for (const text of texts) {
        await new Promise<void>(resolve => {
          const socket = net.connect(kernel.port, '127.0.0.1', () => { socket.write(text); socket.resetAndDestroy(); resolve(); });
          socket.on('error', () => resolve());
        });
      }
    }
    await new Promise(resolve => setTimeout(resolve, 300));
    assert.equal((await kernel.api<any>('GET /api/health')).status, 200, 'still answering:\n' + kernel.output().slice(-2000));
  });
});
