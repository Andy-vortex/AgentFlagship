import assert from 'node:assert/strict';
import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { before, describe, it } from 'node:test';
import { suiteKernel, type Kernel } from '../src/kernel.js';

// 1x1 transparent PNG.
const PNG = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==', 'base64');

describe('workbench, workspace files, code index, plans and plugins', () => {
  const ref = suiteKernel();
  let kernel: Kernel;
  let sessionId: string;
  before(async () => {
    kernel = ref.kernel;
    mkdirSync(path.join(kernel.workspace, 'src'));
    writeFileSync(path.join(kernel.workspace, 'src', 'math.ts'),
      'export function addNumbers(a: number, b: number): number {\n  return a + b;\n}\n\nexport const total = addNumbers(1, 2);\n');
    writeFileSync(path.join(kernel.workspace, 'logo.png'), PNG);
    writeFileSync(path.join(kernel.workspace, '.env'), 'SECRET=1\n');
    const boot = await kernel.api<any>('GET /api/bootstrap');
    sessionId = boot.body.activeSession.session.id;
  });

  it('workbench: overview and focus; an invalid action is 400', async () => {
    const overview = await kernel.api<any>('GET /api/workbench');
    assert.equal(overview.status, 200);
    const focused = await kernel.api<any>('PATCH /api/workbench', { body: { type: 'focus', sessionId } });
    assert.equal(focused.status, 200);
    assert.equal((await kernel.api<any>('PATCH /api/workbench', { body: { type: 'nothing' } })).status, 400);
  });

  it('workspace tree lists files and hides sensitive ones', async () => {
    const tree = await kernel.api<any>('GET /api/workspace/tree', { query: { sessionId } });
    assert.equal(tree.status, 200);
    assert.equal(tree.body.rootPath, kernel.workspace);
    const names = JSON.stringify(tree.body.nodes);
    assert.match(names, /math\.ts/);
    assert.doesNotMatch(names, /"\.env"/);
  });

  it('workspace file: preview inside the workspace; outside paths and sensitive files are 403', async () => {
    const file = await kernel.api<any>('GET /api/workspace/file', { query: { sessionId, path: 'src/math.ts' } });
    assert.equal(file.status, 200);
    assert.equal(file.body.path, 'src/math.ts');
    assert.equal(file.body.truncated, false);
    assert.match(file.body.content, /addNumbers/);
    assert.equal((await kernel.api<any>('GET /api/workspace/file', { query: { sessionId } })).body.code, 'MISSING_PATH');
    assert.equal((await kernel.api<any>('GET /api/workspace/file', { query: { sessionId, path: '../outside.txt' } })).body.code, 'PATH_FORBIDDEN');
    assert.equal((await kernel.api<any>('GET /api/workspace/file', { query: { sessionId, path: '.env' } })).body.code, 'SENSITIVE_FILE_BLOCKED');
    assert.equal((await kernel.api<any>('GET /api/workspace/file', { query: { sessionId, path: 'missing.txt' } })).status, 404);
  });

  it('workspace asset: image bytes with nosniff; other types are 403', async () => {
    const asset = await kernel.api<any>('GET /api/workspace/asset', { query: { sessionId, path: 'logo.png' } });
    assert.equal(asset.status, 200);
    assert.equal(asset.headers.get('content-type'), 'image/png');
    assert.equal(asset.headers.get('x-content-type-options'), 'nosniff');
    assert.deepEqual(Buffer.from(asset.body as ArrayBuffer), PNG);
    const text = await kernel.api<any>('GET /api/workspace/asset', { query: { sessionId, path: 'src/math.ts' } });
    assert.equal(text.status, 403);
    assert.equal(text.body.code, 'UNSUPPORTED_ASSET_TYPE');
    assert.equal((await kernel.api<any>('GET /api/workspace/asset', { query: { sessionId, path: 'none.png' } })).status, 404);
  });

  it('code index: index, status, map, symbol search, symbol body, references, blueprint, context pack', async () => {
    const indexed = await kernel.api<any>('POST /api/repo/index', { body: { sessionId, force: true } });
    assert.equal(indexed.status, 200);
    assert.equal((await kernel.api<any>('GET /api/repo/status', { query: { sessionId } })).status, 200);
    assert.equal((await kernel.api<any>('GET /api/repo/map', { query: { sessionId, maxChars: '2000' } })).status, 200);
    const found = await kernel.api<any>('GET /api/repo/symbols/search', { query: { sessionId, q: 'addNumbers' } });
    assert.equal(found.status, 200);
    assert.equal((await kernel.api<any>('GET /api/repo/symbols/search', { query: { sessionId } })).body.code, 'MISSING_QUERY');
    const body = await kernel.api<any>('GET /api/repo/symbol/body', { query: { sessionId, file: 'src/math.ts', symbol: 'addNumbers' } });
    assert.equal(body.status, 200);
    assert.equal((await kernel.api<any>('GET /api/repo/symbol/body', { query: { sessionId } })).body.code, 'MISSING_FILE');
    assert.equal((await kernel.api<any>('GET /api/repo/references', { query: { sessionId, symbol: 'addNumbers' } })).status, 200);
    assert.equal((await kernel.api<any>('GET /api/repo/references', { query: { sessionId } })).body.code, 'MISSING_SYMBOL');
    assert.equal((await kernel.api<any>('GET /api/repo/blueprint', { query: { sessionId } })).status, 200);
    const pack = await kernel.api<any>('POST /api/repo/context-pack', { body: { sessionId, taskTitle: '加法', executionSpec: '改 addNumbers', targetFiles: ['src/math.ts'] } });
    assert.equal(pack.status, 200);
    assert.equal((await kernel.api<any>('POST /api/repo/context-pack', { body: { sessionId } })).body.code, 'MISSING_TASK_TITLE');
  });

  it('code index refuses a workspacePath the kernel does not know (403 WORKSPACE_FORBIDDEN)', async () => {
    const outside = path.join(kernel.root, 'home');
    const query = await kernel.api<any>('GET /api/repo/status', { query: { workspacePath: outside } });
    assert.equal(query.status, 403);
    assert.equal(query.body.code, 'WORKSPACE_FORBIDDEN');
    const posted = await kernel.api<any>('POST /api/repo/index', { body: { workspacePath: outside } });
    assert.equal(posted.status, 403);
  });

  it('plan, team, delivery and recovery routes refuse unknown plans and runs with the declared errors', async () => {
    const params = { id: sessionId, planId: 'no-such-plan' };
    assert.equal((await kernel.api<any>('GET /api/sessions/{id}/plan/{planId}/teams', { params })).status, 409);
    assert.equal((await kernel.api<any>('POST /api/sessions/{id}/plan/{planId}/teams', { params, body: { members: [] } })).status, 400);
    assert.equal((await kernel.api<any>('GET /api/sessions/{id}/plan/{planId}/dispatch-preview', { params })).status, 409);
    const approve = await kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId }, body: {} });
    assert.equal(approve.body.code, 'INVALID_PLAN_REQUEST');
    assert.equal((await kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId }, body: { planId: 'no-such-plan' } })).status, 404);
    assert.equal((await kernel.api<any>('POST /api/sessions/{id}/plan/revise', { params: { id: sessionId }, body: { planId: 'p' } })).body.code, 'INVALID_REVISE_REQUEST');
    assert.equal((await kernel.api<any>('POST /api/sessions/{id}/plan/revise', { params: { id: sessionId }, body: { planId: 'no-such-plan', feedback: '再想想' } })).status, 404);
    assert.equal((await kernel.api<any>('POST /api/sessions/{id}/plan/cancel', { params: { id: sessionId }, body: {} })).body.code, 'INVALID_CANCEL_REQUEST');
    assert.equal((await kernel.api<any>('POST /api/sessions/{id}/plan/cancel', { params: { id: sessionId }, body: { planId: 'no-such-plan' } })).status, 404);
    assert.equal((await kernel.api<any>('POST /api/threads/{id}/intervene', { params: { id: 'no-such-thread' }, body: {} })).body.code, 'INVALID_INTERVENE');
    assert.equal((await kernel.api<any>('POST /api/threads/{id}/intervene', { params: { id: 'no-such-thread' }, body: { action: 'pause' } })).status, 404);
    const check = await kernel.api<any>('POST /api/sessions/{id}/deliveries/{runId}/check', { params: { id: sessionId, runId: 'no-such-run' }, body: { revision: 1, candidate: 'a'.repeat(40) } });
    assert.equal(check.status, 409);
    assert.equal(check.body.code, 'DELIVERY_CONFLICT');
    // Only a well-formed request: malformed bodies are an open question (docs/kernel-contract/open-questions.md).
    const recovery = await kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: sessionId, runId: 'no-such-run' },
      body: { action: 'end', revision: 0, expectedSha: '', idempotencyKey: 'contract-1' } });
    assert.equal(recovery.status, 409);
    assert.equal(recovery.body.code, 'RECOVERY_CONFLICT');
  });

  it('plugins: catalog for a session; unknown session 404', async () => {
    const catalog = await kernel.api<any>('GET /api/sessions/{id}/plugins', { params: { id: sessionId } });
    assert.equal(catalog.status, 200);
    assert.equal((await kernel.api<any>('GET /api/sessions/{id}/plugins', { params: { id: 'no-such-session' } })).status, 404);
    // PATCH /api/sessions/{id}/plugins is left out on purpose: see docs/kernel-contract/open-questions.md.
  });
});
