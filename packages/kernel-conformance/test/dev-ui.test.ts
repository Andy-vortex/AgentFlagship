import assert from 'node:assert/strict';
import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { before, describe, it } from 'node:test';
import { isTypeScriptKernel, startKernel, suiteKernel, type Kernel } from '../src/kernel.js';
import { upgrade } from '../src/ws-client.js';

const posix = process.platform !== 'win32';
const mode = (file: string) => statSync(file).mode & 0o777;

function rawGet(port: number, reqPath: string, headers: Record<string, string>): Promise<{ status: number; body: string }> {
  return new Promise((resolve, reject) => {
    const req = http.request({ host: '127.0.0.1', port, path: reqPath, headers, setHost: false }, res => {
      let body = '';
      res.on('data', c => { body += c; });
      res.on('end', () => resolve({ status: res.statusCode ?? 0, body }));
    });
    req.on('error', reject);
    req.end();
  });
}

async function waitForDevSession(kernel: Kernel): Promise<{ dir: string; file: string }> {
  const tmpDir = path.join(kernel.root, 'tmp');
  const deadline = Date.now() + 5_000;
  while (Date.now() < deadline) {
    const dirs = existsSync(tmpDir) ? readdirSync(tmpDir).filter(name => name.startsWith('af-dev-')) : [];
    if (dirs.length === 1) {
      const dir = path.join(tmpDir, dirs[0]);
      const file = path.join(dir, 'session');
      if (existsSync(file) && kernel.output().includes(file)) return { dir, file };
    }
    await new Promise(r => setTimeout(r, 50));
  }
  const dirs = existsSync(tmpDir) ? readdirSync(tmpDir) : [];
  throw new Error(`af-dev-*/session did not appear in ${tmpDir} (entries: ${dirs.join(', ') || '-'})\n` + kernel.output());
}

describe('--dev-ui access rules', () => {
  const ref = suiteKernel({ args: ['--dev-ui'] });
  let kernel: Kernel;
  before(() => { kernel = ref.kernel; });

  it('allows the 5173 dev origins for HTTP, CORS preflight, and WebSocket while still requiring the session token', async () => {
    for (const origin of ['http://localhost:5173', 'http://127.0.0.1:5173']) {
      const ok = await kernel.api<any>('GET /api/health', { headers: { Origin: origin } });
      assert.equal(ok.status, 200, origin);
      assert.equal(ok.body.ok, true, origin);
      assert.equal(ok.headers.get('access-control-allow-origin'), origin, origin);

      const preflight = await fetch(kernel.base + '/api/sessions', {
        method: 'OPTIONS',
        headers: {
          Origin: origin,
          'Access-Control-Request-Method': 'POST',
          'Access-Control-Request-Headers': 'authorization,content-type',
        },
      });
      assert.equal(preflight.status, 204, origin);
      assert.equal(preflight.headers.get('access-control-allow-origin'), origin, origin);
      assert.match(preflight.headers.get('access-control-allow-headers') ?? '', /Authorization/i, origin);

      for (const token of [null, 'wrong-token']) {
        const unauth = await kernel.api<any>('GET /api/health', { headers: { Origin: origin }, token });
        assert.equal(unauth.status, 401, `${origin} with token ${token}`);
        assert.equal(unauth.headers.get('www-authenticate'), 'Bearer', origin);
      }

      const good = ['agentflagship.v1', 'auth.' + kernel.token];
      const accepted = await upgrade(kernel.port, { origin, protocols: good });
      assert.equal(accepted.status, 101, origin);
      assert.equal(accepted.protocol, 'agentflagship.v1', origin);
      await accepted.socket!.close();

      assert.equal((await upgrade(kernel.port, { origin, protocols: ['agentflagship.v1'] })).status, 401, origin);
      assert.equal((await upgrade(kernel.port, { origin, protocols: ['agentflagship.v1', 'auth.wrong'] })).status, 401, origin);
    }

    const same = await kernel.api<any>('GET /api/health', { headers: { Origin: kernel.base } });
    assert.equal(same.status, 200);
    assert.equal(same.headers.get('access-control-allow-origin'), kernel.base);
  });

  it('refuses foreign origins, wrong schemes or ports, and 5173 as Host even with --dev-ui', async () => {
    const auth = 'Bearer ' + kernel.token;
    const good = ['agentflagship.v1', 'auth.' + kernel.token];

    for (const origin of [
      'https://localhost:5173',
      'https://127.0.0.1:5173',
      'http://localhost:5174',
      'http://127.0.0.1:5174',
      'https://example.invalid',
      'http://example.invalid:5173',
      'null',
    ]) {
      const denied = await kernel.api<any>('GET /api/health', { headers: { Origin: origin } });
      assert.equal(denied.status, 403, origin);
      assert.equal(denied.headers.get('access-control-allow-origin'), null, origin);

      const preflight = await fetch(kernel.base + '/api/health', {
        method: 'OPTIONS',
        headers: { Origin: origin, 'Access-Control-Request-Method': 'GET' },
      });
      assert.equal(preflight.status, 403, origin);
      assert.equal(preflight.headers.get('access-control-allow-origin'), null, origin);

      assert.equal((await upgrade(kernel.port, { origin, protocols: good })).status, 403, origin);
    }

    assert.equal((await upgrade(kernel.port, { protocols: good })).status, 403, 'Origin is still required for WS');

    for (const Host of ['localhost:5173', '127.0.0.1:5173', 'example.invalid']) {
      const denied = await rawGet(kernel.port, '/api/health', { Host, Authorization: auth });
      assert.equal(denied.status, 403, Host);
      assert.equal((await upgrade(kernel.port, { origin: 'http://localhost:5173', protocols: good, host: Host })).status, 403, Host);
    }
  });
});

describe('--dev-ui session file', () => {
  it('writes an owner-only af-dev-*/session file in the temp folder without printing the token, and removes it on exit', async t => {
    const kernel = await startKernel(t, { args: ['--dev-ui'] });
    const { dir, file } = await waitForDevSession(kernel);

    assert.ok(!kernel.output().includes(kernel.token), 'session token must never be printed to stdout/stderr');
    assert.equal(readFileSync(file, 'utf8'), kernel.token);
    if (posix) {
      assert.equal(mode(dir), 0o700);
      assert.equal(mode(file), 0o600);
    }

    const code = await kernel.stop();
    // On Windows the TypeScript kernel ignores IPC disconnect under --dev-ui and has no SIGTERM,
    // so stop() must terminate it and Node's exit hook cannot run; Rust stops cleanly via stdin EOF.
    const canCleanStop = posix || !isTypeScriptKernel();
    if (canCleanStop) {
      assert.equal(code, 0, 'clean shutdown expected\n' + kernel.output());
      assert.ok(!existsSync(file), 'session file should be removed on exit');
      assert.ok(!existsSync(dir), 'af-dev-* folder should be removed on exit');
    }
  });
});
