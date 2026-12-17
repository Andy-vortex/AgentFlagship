import assert from 'node:assert/strict';
import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { before, describe, it } from 'node:test';
import { suiteKernel, type Kernel } from '../src/kernel.js';

// Consent: a kernel reads another tool's config file only after the user granted that source,
// and workspace commands are listed for the user to decide on. The fake home is the suite's own
// temp folder; the fixture key below is made up and must never come back in any answer.
const FIXTURE_KEY = 'sk-contract-fixture-not-a-real-key-0123456789';
const FIXTURE_MODEL = 'contract-claude-model';

describe('consent: other tools\' config sources and workspace commands', () => {
  const ref = suiteKernel();
  let kernel: Kernel;
  before(() => {
    kernel = ref.kernel;
    mkdirSync(path.join(kernel.home, '.claude'), { recursive: true });
    writeFileSync(path.join(kernel.home, '.claude', 'settings.json'), JSON.stringify({
      model: FIXTURE_MODEL,
      env: { ANTHROPIC_BASE_URL: 'http://127.0.0.1:9/never-called', ANTHROPIC_AUTH_TOKEN: FIXTURE_KEY },
    }));
  });

  const claudeBinding = async () => {
    const scan = await kernel.api<any>('POST /api/local-relays/scan');
    assert.equal(scan.status, 200);
    assert.ok(!JSON.stringify(scan.body).includes(FIXTURE_KEY), 'a scan never returns another tool\'s key');
    return scan.body.cliBindings.find((b: { agentId: string }) => b.agentId === 'claude');
  };

  it('GET /api/external-sources lists every source, none granted on a fresh home, paths under that home', async () => {
    const { status, body } = await kernel.api<any>('GET /api/external-sources');
    assert.equal(status, 200);
    assert.ok(body.sources.length >= 1);
    const ids = body.sources.map((s: { id: string }) => s.id);
    assert.equal(new Set(ids).size, ids.length, 'ids are unique');
    assert.ok(ids.includes('claude'));
    for (const source of body.sources) {
      assert.equal(source.granted, false, source.id + ' must start without consent');
      assert.equal(source.grantedAt, undefined);
      for (const p of source.paths) assert.ok(path.resolve(p).startsWith(path.resolve(kernel.home)), p + ' is under HOME');
    }
  });

  it('without consent the config is not read; granting reads it; withdrawing stops it again', async () => {
    assert.notEqual((await claudeBinding())?.currentModel, FIXTURE_MODEL, 'not read before consent');

    const granted = await kernel.api<any>('PUT /api/external-sources/{id}', { params: { id: 'claude' }, body: { granted: true } });
    assert.equal(granted.status, 200);
    const claude = granted.body.sources.find((s: { id: string }) => s.id === 'claude');
    assert.equal(claude.granted, true);
    assert.ok(Number.isFinite(claude.grantedAt));
    assert.ok(granted.body.sources.filter((s: { id: string }) => s.id !== 'claude').every((s: { granted: boolean }) => !s.granted),
      'consent is per source');
    assert.equal((await claudeBinding())?.currentModel, FIXTURE_MODEL, 'read after consent');

    const again = await kernel.api<any>('PUT /api/external-sources/{id}', { params: { id: 'claude' }, body: { granted: true } });
    assert.equal(again.body.sources.find((s: { id: string }) => s.id === 'claude').grantedAt, claude.grantedAt,
      'granting twice keeps the first time');

    const withdrawn = await kernel.api<any>('PUT /api/external-sources/{id}', { params: { id: 'claude' }, body: { granted: false } });
    assert.equal(withdrawn.status, 200);
    assert.equal(withdrawn.body.sources.find((s: { id: string }) => s.id === 'claude').granted, false);
    assert.notEqual((await claudeBinding())?.currentModel, FIXTURE_MODEL, 'not read after withdrawal');
    const listed = await kernel.api<any>('GET /api/external-sources');
    assert.ok(listed.body.sources.every((s: { granted: boolean }) => !s.granted));
  });

  it('PUT /api/external-sources/{id}: unknown source is 404, a body without a boolean is 400', async () => {
    const unknown = await kernel.api<any>('PUT /api/external-sources/{id}', { params: { id: 'no-such-source' }, body: { granted: true } });
    assert.equal(unknown.status, 404);
    assert.equal(unknown.body.code, 'EXTERNAL_SOURCE_NOT_FOUND');
    for (const body of [{}, { granted: 'yes' }, { granted: 1 }]) {
      const bad = await kernel.api<any>('PUT /api/external-sources/{id}', { params: { id: 'claude' }, body });
      assert.equal(bad.status, 400, JSON.stringify(body));
      assert.equal(bad.body.code, 'INVALID_EXTERNAL_SOURCE_CONSENT');
    }
    const notJson = await kernel.api<any>('PUT /api/external-sources/{id}', {
      params: { id: 'claude' }, rawBody: 'not json', headers: { 'Content-Type': 'application/json' },
    });
    assert.equal(notJson.status, 400);
    assert.equal((await kernel.api<any>('GET /api/external-sources')).body.sources.find((s: { id: string }) => s.id === 'claude').granted, false,
      'a refused request changes nothing');
  });

  it('GET /api/workspace-commands: empty on a fresh kernel, with and without a workspace filter', async () => {
    const all = await kernel.api<any>('GET /api/workspace-commands');
    assert.equal(all.status, 200);
    assert.deepEqual(all.body.requests, []);
    const filtered = await kernel.api<any>('GET /api/workspace-commands', { query: { workspacePath: kernel.workspace } });
    assert.equal(filtered.status, 200);
    assert.deepEqual(filtered.body.requests, []);
  });

  it('POST /api/workspace-commands/{id}/decision: bad body is 400, unknown record is 404', async () => {
    for (const body of [{}, { decision: 'approve' }, { decision: 'maybe', contentHash: 'x' }, { decision: 'approve', contentHash: 1 }]) {
      const bad = await kernel.api<any>('POST /api/workspace-commands/{id}/decision', { params: { id: 'no-such-record' }, body });
      assert.equal(bad.status, 400, JSON.stringify(body));
      assert.equal(bad.body.code, 'INVALID_WORKSPACE_COMMAND_DECISION');
    }
    for (const decision of ['approve', 'refuse']) {
      const missing = await kernel.api<any>('POST /api/workspace-commands/{id}/decision', {
        params: { id: 'no-such-record' }, body: { decision, contentHash: '0'.repeat(64) },
      });
      assert.equal(missing.status, 404);
      assert.equal(missing.body.code, 'WORKSPACE_COMMANDS_NOT_FOUND');
    }
  });

  it('DELETE /api/workspace-commands/{id}: unknown record is 404', async () => {
    const missing = await kernel.api<any>('DELETE /api/workspace-commands/{id}', { params: { id: 'no-such-record' } });
    assert.equal(missing.status, 404);
    assert.equal(missing.body.code, 'WORKSPACE_COMMANDS_NOT_FOUND');
  });
});
