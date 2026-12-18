import assert from 'node:assert/strict';
import http from 'node:http';
import { mkdirSync, mkdtempSync, realpathSync, rmSync } from 'node:fs';
import type { AddressInfo } from 'node:net';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import { startKernelServer } from '../src/server.js';
import { CliScanner } from '../src/scanner/cli-scanner.js';
import { ProviderRouter } from '../src/providers/provider-router.js';
import type { UploadManager } from '../src/uploads/upload-manager.js';

const KEY = 'sk-test-provider-guard-0123456789';

async function kernelFixture(t: TestContext) {
  const root = realpathSync.native(mkdtempSync(path.join(os.tmpdir(), 'af-provtest-')));
  const home = process.env.HOME, userProfile = process.env.USERPROFILE;
  process.env.HOME = process.env.USERPROFILE = root;
  t.after(() => {
    if (home === undefined) delete process.env.HOME; else process.env.HOME = home;
    if (userProfile === undefined) delete process.env.USERPROFILE; else process.env.USERPROFILE = userProfile;
    rmSync(root, { recursive: true, force: true });
  });
  t.mock.method(CliScanner.prototype, 'scanCliTools', async () => []);
  const workspace = path.join(root, 'project');
  mkdirSync(workspace);
  const kernel = await startKernelServer({ port: 0, workspacePath: workspace, dbPath: ':memory:' });
  t.after(async () => kernel.close());
  const base = 'http://127.0.0.1:' + kernel.port;
  const headers = { Authorization: 'Bearer ' + kernel.sessionToken, Origin: base, 'Content-Type': 'application/json' };
  const post = async (route: string, body: unknown) => {
    const res = await fetch(base + route, { method: 'POST', headers, body: JSON.stringify(body) });
    return { status: res.status, body: await res.json() as Record<string, unknown> };
  };
  return { kernel, post };
}

/** A local model endpoint that records the credentials it receives. */
async function endpoint(t: TestContext, handler?: (req: http.IncomingMessage, res: http.ServerResponse) => void) {
  const seen: string[] = [];
  const server = http.createServer((req, res) => {
    seen.push(String(req.headers.authorization ?? req.headers['x-api-key'] ?? ''));
    if (handler) return handler(req, res);
    res.writeHead(200, { 'Content-Type': 'application/json' });
    res.end(JSON.stringify({ data: [{ id: 'fixture-model' }] }));
  });
  server.listen(0, '127.0.0.1');
  await new Promise(resolve => server.once('listening', resolve));
  t.after(() => { server.closeAllConnections(); server.close(); });
  return { url: `http://127.0.0.1:${(server.address() as AddressInfo).port}/v1`, seen };
}

test('a stored key is only reused for the Base URL it was saved with', async t => {
  const { post } = await kernelFixture(t);
  const saved = await endpoint(t);
  const other = await endpoint(t);
  const created = await post('/api/providers', { name: 'fixture', type: 'openai-compatible', baseUrl: saved.url, apiKey: KEY });
  assert.equal(created.status, 200);
  const provider = created.body.provider as { id: string; apiKey: string };
  assert.ok(provider.apiKey.includes('****'));

  for (const apiKey of ['', provider.apiKey]) {
    const moved = await post('/api/providers/test', { providerId: provider.id, type: 'openai-compatible', baseUrl: other.url, apiKey });
    assert.equal(moved.status, 200);
    assert.equal(moved.body.ok, false);
    assert.equal(moved.body.error, 'API_KEY_REQUIRED');
  }
  assert.deepEqual(other.seen, [], 'the other address received nothing');

  const same = await post('/api/providers/test', { providerId: provider.id, type: 'openai-compatible', baseUrl: saved.url + '/', apiKey: provider.apiKey });
  assert.equal(same.body.ok, true);
  assert.deepEqual(saved.seen, ['Bearer ' + KEY]);

  // A key typed into the request may go to the address it is typed for.
  const typed = await post('/api/providers/test', { providerId: provider.id, type: 'openai-compatible', baseUrl: other.url, apiKey: 'sk-typed' });
  assert.equal(typed.body.ok, true);
  assert.deepEqual(other.seen, ['Bearer sk-typed']);

  // Saving a new address without a new key is refused, and the saved address stays.
  const resave = await post('/api/providers', { id: provider.id, name: 'fixture', type: 'openai-compatible', baseUrl: other.url, apiKey: provider.apiKey });
  assert.equal(resave.status, 400);
  assert.equal(resave.body.code, 'API_KEY_REQUIRED');
  const retest = await post('/api/providers/test', { providerId: provider.id, type: 'openai-compatible', baseUrl: saved.url, apiKey: '' });
  assert.equal(retest.body.ok, true);
});

test('connectivity tests only reach https or plain http on this machine', async t => {
  const { post } = await kernelFixture(t);
  for (const baseUrl of ['http://example.invalid/v1', 'ftp://127.0.0.1/v1', 'file:///etc', 'not a url', 'https://user:pass@example.invalid/v1']) {
    const res = await post('/api/providers/test', { type: 'openai-compatible', baseUrl, apiKey: 'sk-typed' });
    assert.equal(res.status, 200);
    assert.equal(res.body.ok, false, baseUrl);
    assert.equal(res.body.error, 'BASE_URL_NOT_ALLOWED', baseUrl);
  }
  const local = await endpoint(t);
  for (const baseUrl of [local.url, local.url.replace('127.0.0.1', 'localhost')]) {
    const res = await post('/api/providers/test', { type: 'openai-compatible', baseUrl, apiKey: 'sk-typed' });
    assert.equal(res.body.ok, true, baseUrl);
  }
});

test('a connectivity test gives up after its deadline, including the fallback probe', async t => {
  const router = new ProviderRouter({} as UploadManager);
  const silent = await endpoint(t, () => { /* never answers */ });
  const slowProbe = await endpoint(t, (req, res) => {
    if (req.url?.endsWith('/models')) { res.writeHead(404); res.end(); }
  });
  for (const [type, url] of [['openai-compatible', silent.url], ['anthropic', silent.url], ['openai-compatible', slowProbe.url]] as const) {
    const started = Date.now();
    const result = await router.testAndFetchModels({ type, baseUrl: url, apiKey: 'sk-typed' }, undefined, 300);
    assert.equal(result.ok, false);
    assert.ok(Date.now() - started < 5000, `${type} ${url} stopped at the deadline`);
  }
  assert.ok(slowProbe.seen.length >= 2, 'the fallback probe was attempted');
});
