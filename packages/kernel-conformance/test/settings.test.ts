import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';
import { startFakeProvider } from '../src/fake-provider.js';
import { suiteKernel, type EventSocket, type Kernel } from '../src/kernel.js';

describe('agents, skills, providers, routing and memories', () => {
  const ref = suiteKernel();
  let kernel: Kernel;
  let events: EventSocket;
  const cleanups: Array<() => unknown> = [];
  let provider: { baseUrl: string; requests: string[] };
  before(async () => {
    kernel = ref.kernel;
    events = await kernel.ws();
    provider = await startFakeProvider({ after: fn => cleanups.push(fn) });
  });
  after(() => Promise.all(cleanups.map(fn => fn())));

  it('agents and the CLI store: list, rescan (AGENTS_UPDATED), quota refresh', async () => {
    const agents = await kernel.api('GET /api/agents');
    assert.equal(agents.status, 200);
    assert.equal((await kernel.api('GET /api/cli-store')).status, 200);
    events.clear();
    const scan = await kernel.api('POST /api/agents/scan');
    assert.equal(scan.status, 200);
    await events.waitFor('AGENTS_UPDATED');
    const refresh = await kernel.api('POST /api/agents/quota/refresh');
    assert.equal(refresh.status, 200);
    assert.equal(refresh.body.ok, true);
  });

  it('POST /api/cli-store/{id}/install for an unknown id reports FAILED progress without running anything', async () => {
    const started = await kernel.api('POST /api/cli-store/{id}/install', { params: { id: 'no-such-cli' } });
    assert.equal(started.status, 200);
    assert.deepEqual(started.body, { ok: true, cliId: 'no-such-cli' });
    const progress = await events.waitFor('CLI_INSTALL_PROGRESS', e => e.payload.cliId === 'no-such-cli');
    assert.equal(progress.payload.status, 'FAILED');
  });

  it('skills: create, import, delete, each broadcasting SKILLS_UPDATED; bad input is 400, unknown id 404', async () => {
    events.clear();
    const created = await kernel.api('POST /api/skills', { body: { name: 'contract-skill', description: '契约', content: '# 技能\n做事' } });
    assert.equal(created.status, 200);
    await events.waitFor('SKILLS_UPDATED');
    const imported = await kernel.api('POST /api/skills/import', { body: { filename: 'imported.md', content: '# 导入\n内容' } });
    assert.equal(imported.status, 200);
    const list = await kernel.api('GET /api/skills');
    assert.equal(list.status, 200);
    assert.ok(list.body.skills.some((s: { id: string }) => s.id === created.body.skill.id));
    assert.equal((await kernel.api('POST /api/skills', { body: { name: ' ', content: 'x' } })).body.code, 'INVALID_SKILL');
    assert.equal((await kernel.api('POST /api/skills/import', { body: { filename: '', content: 'x' } })).status, 400);
    const deleted = await kernel.api('DELETE /api/skills/{id}', { params: { id: created.body.skill.id } });
    assert.equal(deleted.status, 200);
    const missing = await kernel.api('DELETE /api/skills/{id}', { params: { id: 'no-such-skill' } });
    assert.equal(missing.status, 404);
    assert.equal(missing.body.code, 'SKILL_NOT_FOUND');
  });

  let providerId: string;
  it('providers: connectivity test against a loopback endpoint, save (PROVIDERS_UPDATED), key never echoed', async () => {
    const tested = await kernel.api('POST /api/providers/test', { body: { type: 'openai-compatible', baseUrl: provider.baseUrl, apiKey: 'sk-contract-test' } });
    assert.equal(tested.status, 200);
    assert.equal(tested.body.ok, true);
    assert.ok(provider.requests.some(r => r.endsWith('/models')));
    const refused = await kernel.api('POST /api/providers/test', { body: { type: 'openai-compatible', baseUrl: 'http://example.invalid/v1', apiKey: 'k' } });
    assert.equal(refused.status, 200);
    assert.equal(refused.body.ok, false);
    assert.equal((await kernel.api('POST /api/providers/test', { body: { type: 'openai-compatible', baseUrl: ' ' } })).status, 400);
    events.clear();
    const saved = await kernel.api('POST /api/providers', { body: {
      name: '契约服务商', type: 'openai-compatible', baseUrl: provider.baseUrl, apiKey: 'sk-contract-secret', models: ['stub-model'], selectedModel: 'stub-model',
    } });
    assert.equal(saved.status, 200);
    providerId = saved.body.provider.id;
    assert.ok(!JSON.stringify(saved.body).includes('sk-contract-secret'), 'the stored key is not returned');
    await events.waitFor('PROVIDERS_UPDATED');
    const list = await kernel.api('GET /api/providers');
    assert.equal(list.status, 200);
    assert.ok(!JSON.stringify(list.body).includes('sk-contract-secret'));
    const invalid = await kernel.api('POST /api/providers', { body: { name: '', baseUrl: '' } });
    assert.equal(invalid.status, 400);
    assert.equal(invalid.body.code, 'INVALID_PROVIDER');
  });

  it('custom agents: create on a saved provider, delete; an unknown provider is 404', async () => {
    const created = await kernel.api('POST /api/custom-agents', { body: {
      name: 'contract-agent', displayName: '契约成员', providerId, modelId: 'stub-model',
    } });
    assert.equal(created.status, 200);
    const agentId = created.body.customAgent.id;
    const unknown = await kernel.api('POST /api/custom-agents', { body: { name: 'x', displayName: 'x', providerId: 'no-such-provider', modelId: 'm' } });
    assert.equal(unknown.status, 404);
    assert.equal(unknown.body.code, 'PROVIDER_NOT_FOUND');
    assert.equal((await kernel.api('POST /api/custom-agents', { body: {} })).status, 400);
    const deleted = await kernel.api('DELETE /api/custom-agents/{id}', { params: { id: agentId } });
    assert.equal(deleted.status, 200);
    assert.equal((await kernel.api('DELETE /api/custom-agents/{id}', { params: { id: agentId } })).status, 404);
  });

  it('routing policy: read, save (ROUTING_POLICY_UPDATED), simulate, dispatch logs', async () => {
    const current = await kernel.api('GET /api/routing-policy');
    assert.equal(current.status, 200);
    events.clear();
    const saved = await kernel.api('PUT /api/routing-policy', { body: { manualFallback: null } });
    assert.equal(saved.status, 200);
    await events.waitFor('ROUTING_POLICY_UPDATED');
    const badFallback = await kernel.api('PUT /api/routing-policy', { body: { manualFallback: { targetKind: 'api', providerId: 'no-such-provider', modelId: 'm' } } });
    assert.equal(badFallback.status, 404);
    assert.equal((await kernel.api('PUT /api/routing-policy', { body: { manualFallback: { targetKind: 'cli', modelId: ' ' } } })).status, 400);
    const simulated = await kernel.api('POST /api/routing-policy/simulate', { body: {} });
    assert.equal(simulated.status, 200);
    const logs = await kernel.api('GET /api/routing-policy/dispatch-logs', { query: { limit: '5' } });
    assert.equal(logs.status, 200);
    const cleared = await kernel.api('DELETE /api/routing-policy/dispatch-logs');
    assert.equal(cleared.status, 200);
    assert.equal(cleared.body.ok, true);
  });

  it('local relays: snapshot, rescan, import of an unknown relay is 404, CLI model override', async () => {
    assert.equal((await kernel.api('GET /api/local-relays')).status, 200);
    assert.equal((await kernel.api('POST /api/local-relays/scan')).status, 200);
    const unknown = await kernel.api('POST /api/local-relays/import', { body: { relayId: 'no-such-relay' } });
    assert.equal(unknown.status, 404);
    assert.equal(unknown.body.code, 'LOCAL_RELAY_NOT_FOUND');
    assert.equal((await kernel.api('POST /api/local-relays/import', { body: {} })).status, 400);
    const override = await kernel.api('PUT /api/local-relays/cli-override', { body: { agentId: 'claude', modelId: 'stub-model' } });
    assert.equal(override.status, 200);
    assert.equal(override.body.cliModelOverrides.claude, 'stub-model');
    assert.equal((await kernel.api('PUT /api/local-relays/cli-override', { body: { agentId: 'claude', modelId: null } })).status, 200);
    assert.equal((await kernel.api('PUT /api/local-relays/cli-override', { body: {} })).status, 400);
  });

  it('telemetry, 3D office settings, recent logs', async () => {
    assert.equal((await kernel.api('GET /api/telemetry/token-efficiency')).status, 200);
    const config = await kernel.api('GET /api/office3d/diy-config');
    assert.equal(config.status, 200);
    const saved = await kernel.api('PUT /api/office3d/diy-config', { body: config.body.config });
    assert.equal(saved.status, 200);
    assert.equal((await kernel.api('PUT /api/office3d/diy-config', { rawBody: 'null', headers: { 'Content-Type': 'application/json' } })).status, 400);
    const logs = await kernel.api('GET /api/logs/recent', { query: { lines: '20' } });
    assert.equal(logs.status, 200);
  });

  it('memories: create (MEMORY_ADDED), list, patch, delete; unknown id 404', async () => {
    events.clear();
    const created = await kernel.api('POST /api/memories', { body: { workspacePath: kernel.workspace, ruleSummary: '提交前跑测试' } });
    assert.equal(created.status, 200);
    const id = created.body.memory.id;
    await events.waitFor('MEMORY_ADDED', e => e.memory.id === id);
    assert.equal((await kernel.api('POST /api/memories', { body: { workspacePath: '', ruleSummary: '' } })).body.code, 'INVALID_MEMORY');
    const all = await kernel.api('GET /api/memories');
    assert.equal(all.status, 200);
    const scoped = await kernel.api('GET /api/memories', { query: { workspacePath: kernel.workspace } });
    assert.ok(scoped.body.memories.some((m: { id: string }) => m.id === id));
    const patched = await kernel.api('PATCH /api/memories/{id}', { params: { id }, body: { pinned: true } });
    assert.equal(patched.status, 200);
    assert.equal(patched.body.memory.pinned, true);
    assert.equal((await kernel.api('PATCH /api/memories/{id}', { params: { id: 'no-such-memory' }, body: {} })).status, 404);
    assert.equal((await kernel.api('DELETE /api/memories/{id}', { params: { id } })).status, 200);
    const gone = await kernel.api('DELETE /api/memories/{id}', { params: { id } });
    assert.equal(gone.status, 404);
    assert.equal(gone.body.code, 'MEMORY_NOT_FOUND');
  });

  it('providers: delete (PROVIDERS_UPDATED); unknown id 404', async () => {
    events.clear();
    const deleted = await kernel.api('DELETE /api/providers/{id}', { params: { id: providerId } });
    assert.equal(deleted.status, 200);
    await events.waitFor('PROVIDERS_UPDATED');
    const missing = await kernel.api('DELETE /api/providers/{id}', { params: { id: providerId } });
    assert.equal(missing.status, 404);
    assert.equal(missing.body.code, 'PROVIDER_NOT_FOUND');
  });

  it('no event seen on the socket broke the schema', () => {
    assert.deepEqual(events.invalid.map(e => e.message), []);
  });
});
