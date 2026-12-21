// Route edge cases carried over from the removed TypeScript kernel tests (5cd67ea).
// Each test name starts with its original TypeScript test file name.
// Tests that share a single kernel run in the first describe block; tests that
// need their own kernel instance (custom UI directory or database restart) run in the second.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { before, describe, it } from 'node:test';
import { startKernel, suiteKernel, type EventSocket, type Kernel } from '../src/kernel.js';

describe('route edges carried over from the TypeScript kernel tests', () => {
  const ref = suiteKernel();
  let kernel: Kernel;
  let events: EventSocket<any>;
  let sessionId: string;

  before(async () => {
    kernel = ref.kernel;
    events = await kernel.ws<any>();
    sessionId = (await kernel.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
  });

  it('cli-install-policy: every CLI store item says how it installs, and every piped or elevated command is manual', async () => {
    const { status, body } = await kernel.api<any>('GET /api/cli-store');
    assert.equal(status, 200);
    const cliStore = body.cliStore as Array<{
      id: string;
      installCommand: string;
      installMode: string;
      installNote?: string;
    }>;
    assert.ok(cliStore.length >= 20, `expected at least 20 CLI store items, got ${cliStore.length}`);
    assert.equal(new Set(cliStore.map(item => item.id)).size, cliStore.length, 'every CLI store id must be unique');

    for (const item of cliStore) {
      assert.ok(item.installMode === 'in-app' || item.installMode === 'manual', item.id);
      if (/\|\s*(?:ba|z)?sh\b|\biex\b|\bsudo\b/.test(item.installCommand)) {
        assert.equal(item.installMode, 'manual', item.id);
      }
      if (item.installMode === 'manual') {
        assert.ok(typeof item.installNote === 'string' && item.installNote.length > 0, item.id);
      } else {
        assert.equal(item.installNote, undefined, item.id);
      }
    }

    const antigravity = cliStore.find(item => item.id === 'antigravity');
    assert.equal(antigravity?.installMode, 'manual');
    const claude = cliStore.find(item => item.id === 'claude');
    assert.equal(claude?.installMode, 'in-app');
  });

  it('cli-install-policy: installing a manual-only CLI reports FAILED at once and starts nothing', async () => {
    const storeBefore = await kernel.api<any>('GET /api/cli-store');
    assert.equal(storeBefore.status, 200);
    const target = storeBefore.body.cliStore.find((item: { id: string }) => item.id === 'antigravity');
    assert.equal(target?.installMode, 'manual', 'refusing to call install: antigravity is not manual');

    const install = await kernel.api<any>('POST /api/cli-store/{id}/install', { params: { id: 'antigravity' } });
    assert.equal(install.status, 200);
    assert.deepEqual(install.body, { ok: true, cliId: 'antigravity' });

    const failed = await events.waitFor(
      'CLI_INSTALL_PROGRESS',
      e => e.payload.cliId === 'antigravity' && e.payload.status === 'FAILED',
    );
    assert.equal(failed.payload.progress, 0);
    assert.match(failed.payload.logLine, /终端/);
    assert.equal(failed.payload.error, 'Manual install required');

    const progressEvents = events.events.filter(
      e => e.type === 'CLI_INSTALL_PROGRESS' && e.payload.cliId === 'antigravity',
    );
    assert.equal(progressEvents.length, 1);

    const storeAfter = await kernel.api<any>('GET /api/cli-store');
    assert.equal(storeAfter.status, 200);
    const afterTarget = storeAfter.body.cliStore.find((item: { id: string }) => item.id === 'antigravity');
    assert.equal(afterTarget?.installing, false);
  });

  it('session-title: a title that is not a string is 400 INVALID_SESSION; null means no title', async () => {
    const beforeDetail = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
    assert.equal(beforeDetail.status, 200);
    const originalTitle = beforeDetail.body.session.session.title;
    const count = (await kernel.api<any>('GET /api/sessions')).body.sessions.length;

    const badCreate = await kernel.api<any>('POST /api/sessions', {
      body: { title: 5, workspacePath: kernel.workspace },
    });
    assert.equal(badCreate.status, 400);
    assert.equal(badCreate.body.code, 'INVALID_SESSION');
    assert.equal(badCreate.body.error, '会话参数无效');
    assert.equal((await kernel.api<any>('GET /api/sessions')).body.sessions.length, count);

    const badPatch = await kernel.api<any>('PATCH /api/sessions/{id}', {
      params: { id: sessionId },
      body: { title: 5 },
    });
    assert.equal(badPatch.status, 400);
    assert.equal(badPatch.body.code, 'INVALID_SESSION');
    const afterBadPatch = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
    assert.equal(afterBadPatch.body.session.session.title, originalTitle);

    const nullCreate = await kernel.api<any>('POST /api/sessions', {
      body: { title: null, workspacePath: kernel.workspace },
    });
    assert.equal(nullCreate.status, 201);
    const absentCreate = await kernel.api<any>('POST /api/sessions', {
      body: { workspacePath: kernel.workspace },
    });
    assert.equal(absentCreate.status, 201);
    const nullTitle = nullCreate.body.session.session.title;
    const absentTitle = absentCreate.body.session.session.title;
    assert.equal(nullTitle, absentTitle);
    assert.ok(typeof nullTitle === 'string' && nullTitle.length > 0);
    for (const created of [nullCreate, absentCreate]) {
      const del = await kernel.api<any>('DELETE /api/sessions/{id}', {
        params: { id: created.body.session.session.id },
      });
      assert.equal(del.status, 200);
    }

    const nullPatch = await kernel.api<any>('PATCH /api/sessions/{id}', {
      params: { id: sessionId },
      body: { title: null },
    });
    assert.equal(nullPatch.status, 200);
    const afterNullPatch = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
    assert.equal(afterNullPatch.body.session.session.title, originalTitle);
  });

  it("local-access: a refused workspace move keeps the session's folder and its draft", async () => {
    const draft0 = await kernel.api<any>('GET /api/sessions/{id}/draft', { params: { id: sessionId } });
    assert.equal(draft0.status, 200);
    const saved = await kernel.api<any>('PUT /api/sessions/{id}/draft', {
      params: { id: sessionId },
      body: { revision: draft0.body.revision, text: '本项目', attachmentIds: [] },
    });
    assert.equal(saved.status, 200);

    const beforePath = (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } }))
      .body.session.session.workspacePath;

    const refused = await kernel.api<any>('PATCH /api/sessions/{id}', {
      params: { id: sessionId },
      body: { workspacePath: path.join(kernel.root, 'another-project') },
    });
    assert.equal(refused.status, 409);
    assert.match(refused.body.error, /不可移动原会话/);

    const afterPath = (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } }))
      .body.session.session.workspacePath;
    assert.equal(afterPath, beforePath);

    const draftAfter = await kernel.api<any>('GET /api/sessions/{id}/draft', { params: { id: sessionId } });
    assert.equal(draftAfter.status, 200);
    assert.equal(draftAfter.body.text, '本项目');

    const cleared = await kernel.api<any>('PUT /api/sessions/{id}/draft', {
      params: { id: sessionId },
      body: { revision: draftAfter.body.revision, text: '', attachmentIds: [] },
    });
    assert.equal(cleared.status, 200);
  });

  it('local-access: granting and revoking a skill changes enabled-skills; a refused skill message is not stored', async () => {
    const created = await kernel.api<any>('POST /api/sessions', {
      body: { title: '技能授权', workspacePath: kernel.workspace },
    });
    assert.equal(created.status, 201);
    const sid = created.body.session.session.id as string;

    const createdSkill = await kernel.api<any>('POST /api/skills', {
      body: { name: 'edge-skill', description: '边界', content: '# 边界技能\n只读。' },
    });
    assert.equal(createdSkill.status, 200);

    const enabled = async () =>
      (await kernel.api<any>('GET /api/sessions/{id}/enabled-skills', { params: { id: sid } }))
        .body.skills as Array<{ name: string; content: string }>;

    const pluginsRes = await kernel.api<any>('GET /api/sessions/{id}/plugins', { params: { id: sid } });
    assert.equal(pluginsRes.status, 200);
    const item = pluginsRes.body.items.find(
      (i: { kind: string; label: string }) => i.kind === 'skill' && i.label === 'edge-skill',
    );
    assert.ok(item, 'edge-skill should appear in session plugins');

    assert.deepEqual(await enabled(), []);

    const n0 = (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sid } })).body.session.messages.length;
    const refusedMsg = await kernel.api<any>('POST /api/sessions/{id}/messages', {
      params: { id: sid },
      body: { content: '/skill:edge-skill 看一下' },
    });
    assert.equal(refusedMsg.status, 409);
    const n1 = (await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sid } })).body.session.messages.length;
    assert.equal(n1, n0);

    const unconfirmed = await kernel.api<any>('PATCH /api/sessions/{id}/plugins', {
      params: { id: sid },
      body: { id: item.id, revision: item.revision, enabled: true, confirmed: false },
    });
    assert.equal(unconfirmed.status, 409);
    assert.deepEqual(await enabled(), []);

    const granted = await kernel.api<any>('PATCH /api/sessions/{id}/plugins', {
      params: { id: sid },
      body: { id: item.id, revision: item.revision, enabled: true, confirmed: true },
    });
    assert.equal(granted.status, 200);
    const enabledAfterGrant = await enabled();
    assert.equal(enabledAfterGrant.length, 1);
    assert.equal(enabledAfterGrant[0].name, 'edge-skill');
    assert.equal(enabledAfterGrant[0].content, '');

    const revoked = await kernel.api<any>('PATCH /api/sessions/{id}/plugins', {
      params: { id: sid },
      body: { id: item.id, revision: item.revision, enabled: false, confirmed: false },
    });
    assert.equal(revoked.status, 200);
    assert.deepEqual(await enabled(), []);

    const deleted = await kernel.api<any>('DELETE /api/sessions/{id}', { params: { id: sid } });
    assert.equal(deleted.status, 200);
  });

  it('workspace-boundary: every code index route accepts only a workspace the kernel already knows', async () => {
    const outside = path.join(kernel.root, 'outside');
    mkdirSync(outside);
    writeFileSync(path.join(outside, 'secret.ts'), 'export const outsideSecret = 1;\n');

    const getRoutes: Array<[string, Record<string, string>]> = [
      ['GET /api/repo/status', { workspacePath: outside }],
      ['GET /api/repo/map', { workspacePath: outside }],
      ['GET /api/repo/blueprint', { workspacePath: outside }],
      ['GET /api/repo/symbols/search', { q: 'outside', workspacePath: outside }],
      ['GET /api/repo/references', { symbol: 'outsideSecret', workspacePath: outside }],
      ['GET /api/repo/symbol/body', { file: 'secret.ts', workspacePath: outside }],
    ];
    for (const [route, query] of getRoutes) {
      const res = await kernel.api<any>(route, { query });
      assert.equal(res.status, 403, route);
      assert.equal(res.body.code, 'WORKSPACE_FORBIDDEN', route);
    }

    const postIndex = await kernel.api<any>('POST /api/repo/index', { body: { workspacePath: outside } });
    assert.equal(postIndex.status, 403, 'POST /api/repo/index');
    assert.equal(postIndex.body.code, 'WORKSPACE_FORBIDDEN', 'POST /api/repo/index');

    const postPack = await kernel.api<any>('POST /api/repo/context-pack', {
      body: { taskTitle: 'x', workspacePath: outside },
    });
    assert.equal(postPack.status, 403, 'POST /api/repo/context-pack');
    assert.equal(postPack.body.code, 'WORKSPACE_FORBIDDEN', 'POST /api/repo/context-pack');

    const trailing = await kernel.api<any>('GET /api/repo/status', {
      query: { workspacePath: kernel.workspace + path.sep },
    });
    assert.equal(trailing.status, 200);

    const implicit = await kernel.api<any>('GET /api/repo/status');
    assert.equal(implicit.status, 200);

    const opened = await kernel.api<any>('POST /api/sessions', {
      body: { title: '外部目录', workspacePath: outside },
    });
    assert.equal(opened.status, 201);

    const outsideStatus = await kernel.api<any>('GET /api/repo/status', { query: { workspacePath: outside } });
    assert.equal(outsideStatus.status, 200);
    assert.equal(outsideStatus.body.stats.fileCount, 0);

    const del = await kernel.api<any>('DELETE /api/sessions/{id}', {
      params: { id: opened.body.session.session.id },
    });
    assert.equal(del.status, 200);
  });

  it('no event seen on the socket broke the schema', () => {
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});

describe('route edges that need their own kernel', () => {
  it('ui-csp: client routes and static assets carry the same strict CSP, without unsafe-eval', async t => {
    const ui = realpathSync(mkdtempSync(path.join(os.tmpdir(), 'af-conformance-ui-')));
    mkdirSync(path.join(ui, 'assets'));
    writeFileSync(
      path.join(ui, 'index.html'),
      '<!doctype html><html><head><script>window.__boot = 1;</script><script src="/assets/index.js"></script></head><body></body></html>',
    );
    writeFileSync(path.join(ui, 'preview-frame.html'), '<!doctype html><html><body></body></html>');
    writeFileSync(path.join(ui, 'assets', 'index.js'), 'export {};');

    const k = await startKernel(t, { uiDist: ui });
    t.after(() => rmSync(ui, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }));

    const hash = "'sha256-" + createHash('sha256').update('window.__boot = 1;', 'utf8').digest('base64') + "'";
    const seen: string[] = [];
    for (const url of ['/', '/some/client/route', '/assets/index.js']) {
      const res = await fetch(k.base + url);
      assert.equal(res.status, 200, url);
      const csp = res.headers.get('content-security-policy') ?? '';
      const directives = csp.split('; ');
      const scriptSrc = directives.find(d => d.startsWith('script-src '));
      assert.equal(scriptSrc, `script-src 'self' ${hash}`, url);
      assert.doesNotMatch(csp, /unsafe-eval/, url);
      for (const required of ["img-src 'self' data: blob:", "object-src 'none'", "frame-ancestors 'none'"]) {
        assert.ok(directives.includes(required), `${url}: missing ${required}`);
      }
      seen.push(csp);
      await res.arrayBuffer();
    }
    assert.equal(seen[1], seen[0]);
    assert.equal(seen[2], seen[0]);
  });

  it('secret-storage: a real start seals a plaintext key left by an older version', async t => {
    const one = await startKernel(t);
    const created = await one.api<any>('POST /api/providers', {
      body: {
        name: '旧明文',
        type: 'openai-compatible',
        baseUrl: 'https://example.invalid/v1',
        apiKey: 'sk-legacy-plain-0001',
        models: ['m'],
      },
    });
    assert.equal(created.status, 200);
    const listOne = await one.api<any>('GET /api/providers');
    assert.equal(listOne.status, 200);
    const masked = listOne.body.providers.find((p: { name: string }) => p.name === '旧明文')?.maskedApiKey as string;
    assert.ok(typeof masked === 'string' && masked.length > 0);
    await one.stop();

    const dataDir = path.join(one.home, '.agenthub');
    const dbPath = path.join(dataDir, 'history.db');
    const rw = new DatabaseSync(dbPath);
    try {
      rw.prepare("UPDATE providers SET api_key = 'sk-legacy-plain-0001' WHERE name = '旧明文'").run();
    } finally {
      rw.close();
    }
    const check = new DatabaseSync(dbPath, { readOnly: true });
    try {
      const row = check.prepare("SELECT api_key FROM providers WHERE name = '旧明文'").get() as { api_key: string };
      assert.equal(row.api_key, 'sk-legacy-plain-0001');
    } finally {
      check.close();
    }

    const two = await startKernel(t, { reuse: { root: one.root, home: one.home, workspace: one.workspace } });
    const listTwo = await two.api<any>('GET /api/providers');
    assert.equal(listTwo.status, 200);
    assert.equal(listTwo.body.providers.find((p: { name: string }) => p.name === '旧明文')?.maskedApiKey, masked);
    await two.stop();

    const ro = new DatabaseSync(dbPath, { readOnly: true });
    try {
      const row = ro.prepare("SELECT api_key FROM providers WHERE name = '旧明文'").get() as { api_key: string };
      assert.match(row.api_key, /^afsec:v1:[A-Za-z0-9_-]+$/);
      assert.ok(!row.api_key.includes('sk-legacy-plain-0001'));
    } finally {
      ro.close();
    }

    const dbFiles = readdirSync(dataDir).filter(name => name.startsWith('history.db'));
    assert.ok(dbFiles.includes('history.db'));
    for (const name of dbFiles) {
      const raw = readFileSync(path.join(dataDir, name));
      assert.equal(raw.includes('sk-legacy-plain-0001'), false, name);
    }
  });
});
