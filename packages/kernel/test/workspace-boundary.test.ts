import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import { startKernelServer } from '../src/server.js';
import { CliScanner } from '../src/scanner/cli-scanner.js';

const posix = process.platform !== 'win32';

async function fixture(t: TestContext) {
  const root = realpathSync.native(mkdtempSync(path.join(os.tmpdir(), 'af-boundary-')));
  const home = process.env.HOME, userProfile = process.env.USERPROFILE;
  process.env.HOME = process.env.USERPROFILE = root;
  t.after(() => {
    if (home === undefined) delete process.env.HOME; else process.env.HOME = home;
    if (userProfile === undefined) delete process.env.USERPROFILE; else process.env.USERPROFILE = userProfile;
    rmSync(root, { recursive: true, force: true });
  });
  t.mock.method(CliScanner.prototype, 'scanCliTools', async () => []);
  const workspace = path.join(root, 'project');
  const outside = path.join(root, 'outside');
  mkdirSync(path.join(workspace, 'src'), { recursive: true });
  mkdirSync(outside);
  writeFileSync(path.join(workspace, 'src', 'app.ts'), 'export function inside() { return 1; }\n');
  writeFileSync(path.join(workspace, 'logo.svg'), '<svg xmlns="http://www.w3.org/2000/svg"/>');
  writeFileSync(path.join(outside, 'private.ts'), 'export function outsideSecret() { return 2; }\n');
  writeFileSync(path.join(outside, 'private.svg'), '<svg xmlns="http://www.w3.org/2000/svg"/>');
  const kernel = await startKernelServer({ port: 0, workspacePath: workspace, dbPath: ':memory:' });
  t.after(async () => kernel.close());
  const base = 'http://127.0.0.1:' + kernel.port;
  const headers = { Authorization: 'Bearer ' + kernel.sessionToken, Origin: base, 'Content-Type': 'application/json' };
  const get = (route: string) => fetch(base + route, { headers });
  const post = (route: string, body: unknown) => fetch(base + route, { method: 'POST', headers, body: JSON.stringify(body) });
  const session = kernel.repo.listSessions()[0];
  return { root, workspace, outside, get, post, session, kernel };
}

test('file routes resolve real paths: a symlinked directory pointing outside the workspace is refused', { skip: !posix && 'symlinks need privileges on Windows' }, async t => {
  const { workspace, outside, get, session } = await fixture(t);
  symlinkSync(outside, path.join(workspace, 'linked'), 'dir');
  const q = (route: string, rel: string) => get(`${route}?sessionId=${session.id}&path=${encodeURIComponent(rel)}`);

  const file = await q('/api/workspace/file', 'src/app.ts');
  assert.equal(file.status, 200);
  assert.match(String((await file.json()).content), /inside/);
  assert.equal((await q('/api/workspace/asset', 'logo.svg')).status, 200);

  for (const [route, rel] of [['/api/workspace/file', 'linked/private.ts'], ['/api/workspace/asset', 'linked/private.svg']]) {
    const res = await q(route, rel);
    assert.equal(res.status, 403, route);
    assert.ok(!(await res.text()).includes('outsideSecret'));
  }
  const symbol = await get(`/api/repo/symbol/body?sessionId=${session.id}&file=${encodeURIComponent('linked/private.ts')}`);
  assert.equal(symbol.status, 403);
  assert.ok(!(await symbol.text()).includes('outsideSecret'));
  const own = await get(`/api/repo/symbol/body?sessionId=${session.id}&file=src/app.ts`);
  assert.equal(own.status, 200);
  assert.equal((await q('/api/workspace/file', 'src/missing.ts')).status, 404);
});

test('repository index routes accept only workspaces the kernel already knows', async t => {
  const { workspace, outside, get, post, kernel } = await fixture(t);
  const enc = encodeURIComponent;
  for (const route of ['/api/repo/status', '/api/repo/map', '/api/repo/blueprint', '/api/repo/symbols/search?q=outside&x=1', '/api/repo/references?symbol=outsideSecret&x=1']) {
    const join = route.includes('?') ? '&' : '?';
    const res = await get(`${route}${join}workspacePath=${enc(outside)}`);
    assert.equal(res.status, 403, route);
    assert.equal((await res.json()).code, 'WORKSPACE_FORBIDDEN');
  }
  for (const [route, body] of [['/api/repo/index', { workspacePath: outside }], ['/api/repo/context-pack', { taskTitle: 'x', workspacePath: outside }]] as const) {
    const res = await post(route, body);
    assert.equal(res.status, 403, route);
  }
  assert.equal((await post('/api/repo/index?workspacePath=' + enc(outside), {})).status, 403);
  assert.equal(kernel.repo.getRepoIndexStats(outside).fileCount, 0, 'nothing was indexed outside');

  // The known workspace, with or without a trailing slash, and the session default still work.
  assert.equal((await get('/api/repo/status?workspacePath=' + enc(workspace + path.sep))).status, 200);
  const indexed = await post('/api/repo/index', { workspacePath: workspace });
  assert.equal(indexed.status, 200);
  assert.equal((await get('/api/repo/status')).status, 200);

  // Opening a new folder (a new session) makes it a known workspace.
  const created = await post('/api/sessions', { workspacePath: outside });
  assert.equal(created.status, 201);
  assert.equal((await get('/api/repo/status?workspacePath=' + enc(outside))).status, 200);
});
