import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, symlinkSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { describe, it } from 'node:test';
import { pathToFileURL } from 'node:url';
import { packageDir, repoRoot } from '../src/contract.js';
import { kernelLogTail, killLeftoverStubs, policyFor, requestPlan, startFlowKernel, task, TEST_SCRIPT, until, type PlanTask, type Script, type StubCall } from '../src/flow.js';
import { kernelCommand, startKernel, type EventSocket, type Kernel } from '../src/kernel.js';

// Both kernels must be able to open the other's database. AO_KERNEL_CMD_B names the second
// kernel the same way as AO_KERNEL_CMD (a JSON array of argv); without it this file is skipped.
// Example: the TypeScript kernel as A (AO_KERNEL_CMD unset) and the Rust kernel as B.
function commandB(): { argv: string[] } | undefined {
  const raw = process.env.AO_KERNEL_CMD_B;
  if (!raw) return undefined;
  const argv: unknown = JSON.parse(raw);
  if (!Array.isArray(argv) || argv.length === 0 || argv.some(a => typeof a !== 'string')) {
    throw new Error('AO_KERNEL_CMD_B must be a JSON array of strings, for example ["/path/to/kernel"]');
  }
  return { argv: argv as string[] };
}

const b = commandB();
const skip = b ? false : 'AO_KERNEL_CMD_B is not set';

/**
 * The schema as sqlite_master lists it, with whitespace runs in the SQL folded. The planner's
 * statistics tables (sqlite_stat1/2/3/4, written by PRAGMA optimize) are left out: which of them
 * exist depends on how SQLite was compiled, and builds without one ignore it.
 */
function schema(home: string): string[] {
  const db = new DatabaseSync(path.join(home, '.agenthub', 'history.db'), { readOnly: true });
  try {
    return (db.prepare("SELECT type, name, tbl_name, sql FROM sqlite_master WHERE name NOT GLOB 'sqlite_stat*' ORDER BY type, name").all() as { type: string; name: string; tbl_name: string; sql: string | null }[])
      .map(r => [r.type, r.name, r.tbl_name, (r.sql ?? '').replace(/\s+/g, ' ').trim()].join(' | '));
  } finally { db.close(); }
}

/**
 * Schema version 7 (the small world) exists only in the Rust kernel; the TypeScript kernel stays at
 * 6 until it is removed. These are exactly the objects version 7 adds, as `type | name` in the order
 * schema() lists them. In this repository A is the TypeScript kernel and B the Rust kernel
 * (scripts/kernel-rs.mjs, pair "typescript").
 */
const V7_OBJECTS = [
  'index | sqlite_autoindex_member_equipment_1',
  'index | sqlite_autoindex_member_equipment_2',
  'index | sqlite_autoindex_member_profiles_1',
  'index | sqlite_autoindex_world_balances_1',
  'index | sqlite_autoindex_world_ledger_1',
  'index | sqlite_autoindex_world_owned_items_1',
  'index | sqlite_autoindex_world_owned_items_2',
  'index | world_ledger_agent',
  'index | world_ledger_run',
  'index | world_owned_owner',
  'table | member_equipment',
  'table | member_profiles',
  'table | sqlite_sequence',
  'table | world_balances',
  'table | world_ledger',
  'table | world_owned_items',
  'table | world_profile',
  'trigger | world_ledger_no_delete',
  'trigger | world_ledger_no_overwrite',
  'trigger | world_ledger_no_update',
  'trigger | world_ledger_post',
];
const V7_TABLES = V7_OBJECTS.filter(o => o.startsWith('table | ')).map(o => o.slice('table | '.length));

/** schema() split into the version 7 objects and everything else; `added` lists the v7 names found. */
function splitV7(rows: string[]): { base: string[]; v7: string[]; added: string[] } {
  const key = (row: string) => row.split(' | ').slice(0, 2).join(' | ');
  const v7 = rows.filter(row => V7_OBJECTS.includes(key(row)));
  return { base: rows.filter(row => !V7_OBJECTS.includes(key(row))), v7, added: v7.map(key) };
}

function dbPath(home: string): string {
  return path.join(home, '.agenthub', 'history.db');
}

function userVersion(home: string): number {
  const db = new DatabaseSync(dbPath(home), { readOnly: true });
  try { return Number((db.prepare('PRAGMA user_version').get() as { user_version: number }).user_version); } finally { db.close(); }
}

/**
 * Every row of the given tables (all tables but SQLite's own when none are given), sorted by their
 * text form (FTS5 shadow tables have no rowid to order by).
 */
function rows(home: string, tables?: string[]): Record<string, string[]> {
  const db = new DatabaseSync(dbPath(home), { readOnly: true });
  try {
    const names = tables ?? (db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name").all() as { name: string }[]).map(r => r.name);
    const text = (row: unknown) => JSON.stringify(row, (_, v) => (typeof v === 'bigint' ? v.toString() : v instanceof Uint8Array ? Buffer.from(v).toString('hex') : v));
    return Object.fromEntries(names.map(name => [name, db.prepare(`SELECT * FROM "${name}"`).all().map(text).sort()]));
  } finally { db.close(); }
}

/**
 * World data as the Rust kernel's payroll and shop write it: a salary of 300 to codex (270, and 30
 * to the treasury), a purchase of 200 by codex, the item it bought, worn, and a profile.
 */
function seedWorld(home: string): void {
  const db = new DatabaseSync(dbPath(home));
  try {
    db.exec(`INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, session_id, task_title, base_tier, rework_count, final_tier, created_at)
               VALUES ('salary:run_cross:t1', 'salary', 'codex', 300, 270, 30, 'run_cross', 't1', 's', '跨内核任务', 3, 0, 3, 1);
             INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at)
               VALUES ('purchase:cross-kernel-1', 'purchase', 'codex', 200, -200, 0, 'apparel.top.hoodie-blue', '{}', 2);
             INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at) VALUES ('own_00000000000000c1', 'apparel.top.hoodie-blue', 'member:codex', 2, 2);
             INSERT INTO member_equipment (agent_id, slot, owned_id, equipped_at) VALUES ('codex', 'top', 'own_00000000000000c1', 3);
             INSERT INTO member_profiles (agent_id, display_name, created_at, updated_at) VALUES ('codex', '小林', 1, 1);`);
  } finally { db.close(); }
}

/** The stored balances, after checking that they equal what the ledger adds up to. */
function ledgerSums(home: string): { account: string; balance: number }[] {
  const db = new DatabaseSync(dbPath(home), { readOnly: true });
  try {
    const plain = (list: unknown[]) => (list as { account: string; balance: number | bigint }[]).map(r => ({ account: r.account, balance: Number(r.balance) }));
    const stored = plain(db.prepare('SELECT account, balance FROM world_balances ORDER BY account').all());
    const summed = plain(db.prepare(`SELECT 'member:' || agent_id AS account, sum(member_delta) AS balance FROM world_ledger WHERE agent_id IS NOT NULL GROUP BY agent_id
                                     UNION ALL SELECT 'treasury', sum(treasury_delta) FROM world_ledger ORDER BY account`).all());
    assert.deepEqual(stored, summed, 'the balances equal the ledger');
    return stored;
  } finally { db.close(); }
}

async function fill(kernel: Kernel): Promise<{ id: string; masked: string }> {
  const created = await kernel.api<any>('POST /api/sessions', { body: { title: '跨内核会话' } });
  assert.equal(created.status, 201);
  const id = created.body.session.session.id;
  const sent = await kernel.api<any>('POST /api/sessions/{id}/messages', { params: { id }, body: { content: '跨内核消息' } });
  assert.equal(sent.status, 201);
  await kernel.api<any>('POST /api/memories', { body: { workspacePath: kernel.workspace, ruleSummary: '跨内核记忆' } });
  await kernel.api<any>('PUT /api/external-sources/{id}', { params: { id: 'codex' }, body: { granted: true } });
  await kernel.api<any>('POST /api/providers', { body: { name: '跨内核服务商', type: 'openai-compatible', baseUrl: 'https://example.invalid/v1', apiKey: 'sk-cross-kernel-0123456789', models: ['m'] } });
  const providers = await kernel.api<any>('GET /api/providers');
  const masked = providers.body.providers.find((p: { name: string }) => p.name === '跨内核服务商').maskedApiKey;
  return { id, masked };
}

async function check(kernel: Kernel, { id, masked }: { id: string; masked: string }): Promise<void> {
  const found = await kernel.api<any>('GET /api/sessions/{id}', { params: { id } });
  assert.equal(found.status, 200, kernel.output());
  assert.equal(found.body.session.session.title, '跨内核会话');
  assert.ok(found.body.session.messages.some((m: { content: string }) => m.content === '跨内核消息'));
  const memories = await kernel.api<any>('GET /api/memories', { query: { workspacePath: kernel.workspace } });
  assert.ok(memories.body.memories.some((m: { ruleSummary: string }) => m.ruleSummary === '跨内核记忆'));
  const sources = await kernel.api<any>('GET /api/external-sources');
  assert.equal(sources.body.sources.find((s: { id: string }) => s.id === 'codex').granted, true);
  const providers = await kernel.api<any>('GET /api/providers');
  const provider = providers.body.providers.find((p: { name: string }) => p.name === '跨内核服务商');
  assert.ok(provider, 'the provider is listed');
  assert.ok(masked.length > 0);
  assert.equal(provider.maskedApiKey, masked, 'the sealed key opens with the same key file');
}

describe('switching kernels on one data directory', { skip }, () => {
  for (const [label, first, second] of [['A then B', 'A', 'B'], ['B then A', 'B', 'A']] as const) {
    it(`${label}: the second kernel reads everything the first wrote, schema unchanged`, async t => {
      const pick = (which: 'A' | 'B') => (which === 'A' ? kernelCommand() : b!);
      const one = await startKernel(t, { command: pick(first) });
      const written = await fill(one);
      const code = await one.stop();
      if (process.platform !== 'win32') assert.equal(code, 0, one.output());
      if (first === 'B') seedWorld(one.home);
      const before = schema(one.home);
      const data = rows(one.home);
      const world = first === 'B' ? rows(one.home, V7_TABLES) : undefined;
      const two = await startKernel(t, { command: pick(second), reuse: { root: one.root, home: one.home, workspace: one.workspace } });
      await check(two, written);
      await two.stop();
      const after = schema(one.home);
      if (first === 'A') {
        // The Rust kernel upgrades the TypeScript kernel's version 6 database to 7.
        assert.equal(userVersion(one.home), 7);
        assert.deepEqual(splitV7(before).added, [], 'the TypeScript kernel wrote no version 7 object');
        assert.deepEqual(splitV7(after).base, before, 'every version 6 object is unchanged');
        assert.deepEqual(splitV7(after).added, V7_OBJECTS, 'exactly the version 7 objects were added');
        const upgraded = rows(one.home);
        // Every row stays; the only new row of an old table is the record of step 7.
        const step7 = upgraded.schema_migrations.filter(row => !data.schema_migrations.includes(row)).map(row => JSON.parse(row));
        assert.deepEqual(step7.map(({ version, name }) => ({ version, name })), [{ version: 7, name: 'world_profiles_and_ledger' }]);
        data.schema_migrations.push(JSON.stringify(step7[0]));
        for (const [table, content] of Object.entries(data)) assert.deepEqual(upgraded[table], content.sort(), `rows of ${table} are unchanged`);
        assert.ok(existsSync(dbPath(one.home) + '.schema-v6.bak'), 'the version 6 database was backed up');
      } else {
        // The TypeScript kernel opens the Rust kernel's version 7 database without migrating it and
        // leaves the world tables as they are (the fallback until the TypeScript kernel is removed).
        assert.equal(userVersion(one.home), 7);
        assert.deepEqual(after, before, 'opening the database does not change its schema');
        assert.deepEqual(rows(one.home, V7_TABLES), world, 'the world tables are unchanged');
        // Back on the Rust kernel, the start-up check finds the balances equal to the ledger.
        const three = await startKernel(t, { command: pick('B'), reuse: { root: one.root, home: one.home, workspace: one.workspace } });
        await check(three, written);
        await three.stop();
        assert.deepEqual(rows(one.home, V7_TABLES), world, 'the world tables are still unchanged');
        assert.deepEqual(ledgerSums(one.home), [{ account: 'member:codex', balance: 70 }, { account: 'treasury', balance: 30 }]);
        const log = readFileSync(path.join(one.home, '.agenthub', 'logs', 'kernel.log'), 'utf8');
        assert.ok(!log.includes('"component":"WORLD"'), 'no ledger repair or corruption was reported');
        // TODO(world W4/W5): a batch merged while the TypeScript kernel ran pays no salary then; the
        // Rust kernel pays it on its next start (payroll::back_pay). Add that case once payroll exists.
      }
    });
  }

  it('both kernels create the same schema from scratch', async t => {
    const a = await startKernel(t, { command: kernelCommand() });
    await a.stop();
    const other = await startKernel(t, { command: b! });
    await other.stop();
    assert.equal(userVersion(other.home), 7);
    assert.deepEqual(splitV7(schema(other.home)).base, schema(a.home), 'the same schema apart from version 7');
    assert.deepEqual(splitV7(schema(other.home)).added, V7_OBJECTS, 'exactly the version 7 objects are extra');
    assert.deepEqual(splitV7(schema(a.home)).added, []);
  });
});

/** Rows per table of the database (FTS shadow tables and the planner's statistics left out), read after the kernel stopped. */
function rowCounts(home: string): Record<string, number> {
  const db = new DatabaseSync(path.join(home, '.agenthub', 'history.db'), { readOnly: true });
  try {
    const tables = (db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT GLOB 'sqlite_*' AND name NOT GLOB '*_fts_*' ORDER BY name").all() as { name: string }[]).map(r => r.name);
    return Object.fromEntries(tables.map(name => [name, (db.prepare(`SELECT count(*) AS n FROM "${name}"`).get() as { n: number }).n]));
  } finally { db.close(); }
}

/** The app_settings keys, each cut at its first ':' (so one entry per kind of setting). */
function settingKinds(home: string): string[] {
  const db = new DatabaseSync(path.join(home, '.agenthub', 'history.db'), { readOnly: true });
  try {
    return [...new Set((db.prepare('SELECT key FROM app_settings').all() as { key: string }[]).map(r => r.key.split(':')[0]))].sort();
  } finally { db.close(); }
}

const SOURCE = 'export function addNumbers(a: number, b: number): number {\n  return a + b;\n}\n\nexport const total = addNumbers(1, 2);\n';

interface MoreData {
  sessionId: string;
  otherSessionId: string;
  messageId: string;
  attachment: { id: string; filename: string; originalName: string };
  draftRevision: number;
  skillId: string;
  importedSkillId: string;
  pluginId: string;
  agentName: string;
  contextPackId: string;
  repo: { fileCount: number; symbolCount: number; edgeCount: number };
  office: unknown;
  tabs: string[];
}

/** Writes, through the HTTP API only, every kind of data the first test leaves out (no supervised run: see below). */
async function fillMore(kernel: Kernel): Promise<MoreData> {
  mkdirSync(path.join(kernel.workspace, 'src'), { recursive: true });
  writeFileSync(path.join(kernel.workspace, 'src', 'math.ts'), SOURCE);
  writeFileSync(path.join(kernel.workspace, 'src', 'use.ts'), "import { addNumbers } from './math';\n\nexport const four = addNumbers(2, 2);\n");
  const created = await kernel.api<any>('POST /api/sessions', { body: { title: '跨内核草稿会话', workspacePath: kernel.workspace } });
  assert.equal(created.status, 201);
  const sessionId = created.body.session.session.id;
  const other = await kernel.api<any>('POST /api/sessions', { body: { title: '跨内核第二会话', workspacePath: kernel.workspace } });
  const otherSessionId = other.body.session.session.id;
  const sent = await kernel.api<any>('POST /api/sessions/{id}/messages', { params: { id: sessionId }, body: { content: '跨内核检索词：琥珀色的灯塔' } });
  assert.equal(sent.status, 201);

  const form = new FormData();
  form.append('file', new Blob(['跨内核上传的内容\n'], { type: 'text/plain' }), 'cross-kernel.txt');
  const uploaded = await kernel.api<any>('POST /api/sessions/{id}/uploads', { params: { id: sessionId }, rawBody: form });
  assert.equal(uploaded.status, 201);
  const attachment = uploaded.body.attachment;
  const draft = await kernel.api<any>('GET /api/sessions/{id}/draft', { params: { id: sessionId } });
  const saved = await kernel.api<any>('PUT /api/sessions/{id}/draft', { params: { id: sessionId },
    body: { revision: draft.body.revision, text: '跨内核草稿正文', attachmentIds: [attachment.id] } });
  assert.equal(saved.status, 200);

  const skill = await kernel.api<any>('POST /api/skills', { body: { name: 'cross-kernel-skill', description: '跨内核技能',
    triggers: ['跨内核'], content: '# 跨内核技能\n先读后写。', enabled: true, isPrerequisite: true, prerequisiteScope: 'worker' } });
  assert.equal(skill.status, 200);
  const imported = await kernel.api<any>('POST /api/skills/import', { body: { filename: 'cross-imported.md', content: '# 导入的技能\n内容' } });
  assert.equal(imported.status, 200);
  const catalog = await kernel.api<any>('GET /api/sessions/{id}/plugins', { params: { id: sessionId } });
  const item = catalog.body.items.find((i: { kind: string; label: string }) => i.kind === 'skill' && i.label === 'cross-kernel-skill');
  assert.ok(item, 'the plugin catalog lists the new skill');
  const granted = await kernel.api<any>('PATCH /api/sessions/{id}/plugins', { params: { id: sessionId }, body: { id: item.id, enabled: true, revision: item.revision, confirmed: true } });
  assert.equal(granted.status, 200);

  await kernel.api<any>('POST /api/providers', { body: { name: '跨内核成员服务商', type: 'openai-compatible', baseUrl: 'https://example.invalid/v1', apiKey: 'sk-cross-kernel-agent-0123', models: ['m'] } });
  const providerId = (await kernel.api<any>('GET /api/providers')).body.providers.find((p: { name: string }) => p.name === '跨内核成员服务商').id;
  const agent = await kernel.api<any>('POST /api/custom-agents', { body: { name: 'cross-kernel-agent', displayName: '跨内核成员', providerId, modelId: 'm', systemPrompt: '只做审阅', roleTag: '审阅' } });
  assert.equal(agent.status, 200);

  const policy = await kernel.api<any>('PUT /api/routing-policy', { body: { workerTimeoutSeconds: 777, supervisorSystemPrompt: '跨内核主控提示',
    approvedVerificationChecksByWorkspace: { [kernel.workspace]: ['test', 'build'] }, cliReviewByWorkspace: { [kernel.workspace]: true } } });
  assert.equal(policy.status, 200);
  assert.equal((await kernel.api<any>('PUT /api/local-relays/cli-override', { body: { agentId: 'codex', modelId: 'cross-kernel-model' } })).status, 200);
  const office = { lightingMode: 'off', items: [{ id: 'lamp-1', name: '跨内核台灯', shape: 'floor_lamp', x: 1, y: 0, z: -2, sx: 1, sy: 2, sz: 1, rotationY: 0.5,
    color: '#336699', material: 'neon', animation: 'float', visible: true }] };
  const officeSaved = await kernel.api<any>('PUT /api/office3d/diy-config', { body: office });
  assert.equal(officeSaved.status, 200);
  const focused = await kernel.api<any>('PATCH /api/workbench', { body: { type: 'focus', sessionId: otherSessionId } });
  assert.equal(focused.status, 200);
  assert.ok(focused.body.tabs.length > 0, 'the workbench has a tab');

  await kernel.api<any>('POST /api/memories', { body: { workspacePath: kernel.workspace, ruleSummary: '跨内核记忆二' } });
  const indexed = await kernel.api<any>('POST /api/repo/index', { body: { sessionId, force: true } });
  assert.equal(indexed.status, 200);
  const status = await kernel.api<any>('GET /api/repo/status', { query: { sessionId } });
  const blueprint = await kernel.api<any>('GET /api/repo/blueprint', { query: { sessionId } });
  assert.equal(blueprint.status, 200);
  const pack = await kernel.api<any>('POST /api/repo/context-pack', { body: { sessionId, taskTitle: '跨内核加法', executionSpec: '改 addNumbers', targetFiles: ['src/math.ts'] } });
  assert.equal(pack.status, 200);
  const { fileCount, symbolCount, edgeCount } = status.body.stats;
  assert.ok(symbolCount > 0, 'the code index holds symbols');
  return {
    sessionId, otherSessionId, messageId: sent.body.message.id,
    attachment: { id: attachment.id, filename: attachment.filename, originalName: attachment.originalName },
    draftRevision: saved.body.revision, skillId: skill.body.skill.id, importedSkillId: imported.body.skill.id, pluginId: item.id,
    agentName: 'cross-kernel-agent', contextPackId: pack.body.record.id,
    repo: { fileCount, symbolCount, edgeCount }, office: officeSaved.body.config.items, tabs: focused.body.tabs,
  };
}

async function checkMore(kernel: Kernel, w: MoreData): Promise<void> {
  const out = kernel.output();
  const session = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: w.sessionId } });
  assert.equal(session.status, 200, out);
  assert.equal(session.body.session.session.title, '跨内核草稿会话');
  const search = await kernel.api<any>('GET /api/sessions/{id}/history/search', { params: { id: w.sessionId }, query: { q: '琥珀色的灯塔', limit: '5' } });
  assert.equal(search.status, 200);
  assert.ok(search.body.results.some((r: { messageId: string }) => r.messageId === w.messageId), 'the full-text index finds the message');

  const download = await kernel.api<any>('GET /api/uploads/{sessionId}/{filename}', { params: { sessionId: w.sessionId, filename: w.attachment.filename } });
  assert.equal(download.status, 200);
  assert.equal(Buffer.from(download.body as ArrayBuffer).toString('utf8'), '跨内核上传的内容\n');
  const draft = await kernel.api<any>('GET /api/sessions/{id}/draft', { params: { id: w.sessionId } });
  assert.equal(draft.status, 200);
  assert.equal(draft.body.revision, w.draftRevision);
  assert.equal(draft.body.text, '跨内核草稿正文');
  assert.deepEqual(draft.body.attachments.map((a: { id: string; originalName: string }) => [a.id, a.originalName]), [[w.attachment.id, w.attachment.originalName]]);
  const next = await kernel.api<any>('PUT /api/sessions/{id}/draft', { params: { id: w.sessionId }, body: { revision: w.draftRevision, text: '续写', attachmentIds: [] } });
  assert.equal(next.status, 200, 'the stored draft revision is the current one');

  const skills = (await kernel.api<any>('GET /api/skills')).body.skills as Array<Record<string, unknown>>;
  const skill = skills.find(s => s.id === w.skillId);
  assert.ok(skill, 'the skill is listed: ' + JSON.stringify(skills.map(s => s.id)));
  assert.deepEqual([skill.name, skill.description, skill.triggers, skill.enabled, skill.isPrerequisite, skill.prerequisiteScope],
    ['cross-kernel-skill', '跨内核技能', ['跨内核'], true, true, 'worker']);
  assert.match(String(skill.content), /先读后写/);
  assert.ok(skills.some(s => s.id === w.importedSkillId), 'the imported skill is listed');
  const plugins = await kernel.api<any>('GET /api/sessions/{id}/plugins', { params: { id: w.sessionId } });
  assert.equal(plugins.body.items.find((i: { id: string }) => i.id === w.pluginId)?.enabled, true, 'the project still grants the skill');
  const enabled = await kernel.api<any>('GET /api/sessions/{id}/enabled-skills', { params: { id: w.sessionId } });
  assert.ok(enabled.body.skills.some((s: { id: string }) => s.id === w.skillId), 'the granted skill is enabled for the session');

  const agents = (await kernel.api<any>('GET /api/agents')).body.agents as Array<Record<string, unknown>>;
  const agent = agents.find(a => a.name === w.agentName);
  assert.ok(agent, 'the custom agent is listed');
  assert.deepEqual([agent.displayName, agent.kind, agent.modelId, agent.roleTag], ['跨内核成员', 'api', 'm', '审阅']);

  const policy = (await kernel.api<any>('GET /api/routing-policy')).body.policy;
  assert.equal(policy.workerTimeoutSeconds, 777);
  assert.equal(policy.supervisorSystemPrompt, '跨内核主控提示');
  assert.deepEqual(policy.approvedVerificationChecksByWorkspace[kernel.workspace], ['test', 'build']);
  assert.equal(policy.cliReviewByWorkspace[kernel.workspace], true);
  assert.equal((await kernel.api<any>('GET /api/local-relays')).body.cliModelOverrides?.codex, 'cross-kernel-model');
  const office = await kernel.api<any>('GET /api/office3d/diy-config');
  assert.equal(office.body.config.lightingMode, 'off');
  assert.deepEqual(office.body.config.items, w.office);
  const workbench = await kernel.api<any>('GET /api/workbench');
  assert.equal(workbench.body.activeSessionId, w.otherSessionId);
  assert.deepEqual(workbench.body.tabs, w.tabs);

  const memories = await kernel.api<any>('GET /api/memories', { query: { workspacePath: kernel.workspace } });
  assert.ok(memories.body.memories.some((m: { ruleSummary: string }) => m.ruleSummary === '跨内核记忆二'));
  const status = await kernel.api<any>('GET /api/repo/status', { query: { sessionId: w.sessionId } });
  const { fileCount, symbolCount, edgeCount } = status.body.stats;
  assert.deepEqual({ fileCount, symbolCount, edgeCount }, w.repo, 'the code index is read as stored');
  const found = await kernel.api<any>('GET /api/repo/symbols/search', { query: { sessionId: w.sessionId, q: 'addNumbers' } });
  assert.equal(found.status, 200);
  assert.match(JSON.stringify(found.body), /addNumbers/);
  assert.equal((await kernel.api<any>('GET /api/repo/blueprint', { query: { sessionId: w.sessionId } })).status, 200);
  const packs = await kernel.api<any>('GET /api/sessions/{id}/context-packs', { params: { id: w.sessionId } });
  const pack = packs.body.packs.find((p: { id: string }) => p.id === w.contextPackId);
  assert.ok(pack, 'the context pack is listed');
  assert.equal(pack.taskTitle, '跨内核加法');
  assert.deepEqual(pack.targetFiles, ['src/math.ts']);
  for (const key of ['GET /api/sessions/{id}/project-insights', 'GET /api/sessions/{id}/timeline', 'GET /api/sessions/{id}/recoveries']) {
    assert.equal((await kernel.api<any>(key, { params: { id: w.sessionId } })).status, 200, key);
  }
  assert.equal((await kernel.api<any>('GET /api/telemetry/token-efficiency')).status, 200);
  assert.equal((await kernel.api<any>('GET /api/routing-policy/dispatch-logs')).status, 200);
}

/** Tables the fillMore() data lands in; each must hold rows once the first kernel stopped. */
const FILLED_TABLES = ['app_settings', 'attachments', 'context_packs', 'custom_agents', 'external_source_consents', 'messages', 'project_blueprints',
  'project_memories', 'providers', 'repo_edges', 'repo_files', 'repo_symbols', 'repo_symbols_fts', 'messages_fts', 'schema_migrations', 'sessions'];

/**
 * The version 7 (world) tables around a switch. A database the Rust kernel (B) wrote keeps its world
 * tables row for row while the TypeScript kernel has it open; a version 6 database the TypeScript
 * kernel (A) wrote gets them from the Rust kernel's upgrade, holding only the office profile.
 */
function checkWorld(home: string, first: 'A' | 'B', before: Record<string, string[]> | undefined): void {
  assert.equal(userVersion(home), 7);
  const world = rows(home, V7_TABLES);
  if (first === 'B') {
    assert.deepEqual(world, before, 'the world tables are unchanged after the TypeScript kernel');
    return;
  }
  assert.ok(existsSync(dbPath(home) + '.schema-v6.bak'), 'the version 6 database was backed up');
  assert.equal(world.world_profile.length, 1, 'the upgrade writes the office profile');
  for (const table of V7_TABLES.filter(name => name !== 'world_profile')) assert.deepEqual(world[table], [], `${table} starts empty`);
}

describe('switching kernels: drafts, uploads, skills, settings, code index', { skip }, () => {
  for (const [label, first, second] of [['A then B', 'A', 'B'], ['B then A', 'B', 'A']] as const) {
    it(`${label}: everything the first kernel stored is listed and readable by the second`, { timeout: 120_000 }, async t => {
      const pick = (which: 'A' | 'B') => (which === 'A' ? kernelCommand() : b!);
      const one = await startKernel(t, { command: pick(first) });
      const basic = await fill(one);
      const more = await fillMore(one);
      const code = await one.stop();
      if (process.platform !== 'win32') assert.equal(code, 0, one.output());
      const counts = rowCounts(one.home);
      for (const table of FILLED_TABLES) assert.ok(counts[table] > 0, `${table} holds rows: ${JSON.stringify(counts)}`);
      const kinds = settingKinds(one.home);
      assert.equal(userVersion(one.home), first === 'B' ? 7 : 6);
      if (first === 'B') {
        // The world tables exist, with data in them, before the TypeScript kernel opens the database.
        seedWorld(one.home);
        const world = rowCounts(one.home);
        for (const table of ['world_profile', 'world_ledger', 'world_balances', 'world_owned_items', 'member_equipment', 'member_profiles']) {
          assert.ok(world[table] > 0, `${table} holds rows`);
        }
      }
      const world = first === 'B' ? rows(one.home, V7_TABLES) : undefined;
      const two = await startKernel(t, { command: pick(second), reuse: { root: one.root, home: one.home, workspace: one.workspace } });
      await check(two, basic);
      await checkMore(two, more);
      await two.stop();
      for (const kind of kinds) assert.ok(settingKinds(one.home).includes(kind), `the setting kind ${kind} is kept`);
      checkWorld(one.home, first, world);
    });
  }
});

// ---------------------------------------------------------------------------------------------
// Supervised runs stopped in the middle, then opened by the other kernel.
//
// One kernel drives a run per session into a state (through HTTP and the scripted CLI stubs only),
// stops, and the other kernel opens the same data folder: it must list every run, show the same
// recovery choices for the runs that had come to rest, and offer a way on for the ones that were
// interrupted (resume, or end where the work tree holds changes nobody accounted for).
//
// Each scripted CLI here reads its own script file (AF_SCRIPT), so the stubs of different members
// can behave differently at the same time: a member is busy while its task runs, so the runs left
// hanging use different members. `claude` can also leave the batch review hanging (reviewHang).
// ---------------------------------------------------------------------------------------------

const RUN_AGENTS = ['claude', 'codex', 'qwen'] as const;
type RunAgent = typeof RUN_AGENTS[number];
const scriptedStub = path.join(packageDir, 'stubs', 'scripted-cli.mjs');

/** The claude stub: the scripted stub, except that a batch review hangs while its script says reviewHang. */
function reviewHangWrapper(): string {
  return [
    "import { appendFileSync, readFileSync } from 'node:fs';",
    "import { pathToFileURL } from 'node:url';",
    'let script = {};',
    "try { script = JSON.parse(readFileSync(process.env.AF_SCRIPT, 'utf8')); } catch { /* the scripted stub decides */ }",
    'const args = process.argv.slice(2);',
    "if (script.reviewHang && process.env.AGENT_OFFICE_ROLE === 'supervisor' && args.includes('--tools') && args.includes('--system-prompt')) {",
    "  if (process.env.AF_STUB_LOG) appendFileSync(process.env.AF_STUB_LOG, JSON.stringify({ name: 'claude', event: 'review-hang', pid: process.pid }) + '\\n');",
    '  setInterval(() => {}, 60_000);',
    '} else {',
    `  await import(pathToFileURL(${JSON.stringify(scriptedStub)}).href);`,
    '}',
    '',
  ].join('\n');
}

/** Points the stub `name` (as kernel.ts installed it) at `target` with AF_SCRIPT set to its own script file. */
function pointStub(bin: string, name: string, target: string, scriptFile: string): void {
  const env = `process.env.AF_SCRIPT = ${JSON.stringify(scriptFile)};\n`;
  if (process.platform === 'win32') {
    writeFileSync(path.join(bin, 'node_modules', 'af-stubs', name + '.mjs'),
      `import { pathToFileURL } from 'node:url';\n${env}await import(pathToFileURL(${JSON.stringify(target)}).href);\n`);
  } else {
    writeFileSync(path.join(bin, name), `#!${process.execPath}\n${env}import(${JSON.stringify(pathToFileURL(target).href)});\n`);
  }
}

function gitIn(cwd: string, ...args: string[]): string {
  return execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
}

/** A git repository with one commit and a package.json whose `test` script is a trivial Node command (as flow.ts makes it). */
function makeRepo(dir: string): void {
  mkdirSync(dir, { recursive: true });
  writeFileSync(path.join(dir, 'package.json'), JSON.stringify({ name: 'cross-kernel-run', private: true, scripts: { test: TEST_SCRIPT } }, null, 2) + '\n');
  gitIn(dir, 'init', '-q', '-b', 'main');
  gitIn(dir, 'config', 'user.name', 'Fixture');
  gitIn(dir, 'config', 'user.email', 'fixture@example.invalid');
  gitIn(dir, 'config', 'commit.gpgsign', 'false');
  gitIn(dir, 'add', '.');
  gitIn(dir, 'commit', '-q', '-m', 'fixture');
}

interface RunKernel extends Kernel {
  setScript(name: RunAgent, script: Script & { reviewHang?: boolean }): void;
  calls(): StubCall[];
}

const WORKSPACES = ['main', 'gate', 'plan', 'second', 'dirty'] as const;
type WorkspaceName = typeof WORKSPACES[number];
const wsPath = (root: string, name: WorkspaceName) => path.join(root, 'ws-' + name);

async function startRunKernel(t: { after(fn: () => unknown): void }, command: { argv: string[]; cwd?: string }, reuse?: Kernel): Promise<RunKernel> {
  let root = '';
  // On Windows only a kernel that exits when its stdin closes is stopped cleanly (see kernel.ts).
  const stdinStop = process.platform === 'win32' && (process.env.AO_KERNEL_FEATURES ?? '').split(',').map(f => f.trim()).includes('exit-when-stdin-closes');
  const kernel = await startKernel(t, {
    command, scripted: RUN_AGENTS, ...(stdinStop ? { args: ['--exit-when-stdin-closes'], stdinPipe: true } : {}),
    ...(reuse ? { reuse: { root: reuse.root, home: reuse.home, workspace: reuse.workspace } } : {}),
    prepare(folders) {
      root = folders.root;
      if (reuse) return;
      writeFileSync(path.join(root, 'claude-review.mjs'), reviewHangWrapper());
      for (const name of RUN_AGENTS) {
        writeFileSync(path.join(root, `script-${name}.json`), '{}');
        pointStub(folders.bin, name, name === 'claude' ? path.join(root, 'claude-review.mjs') : scriptedStub, path.join(root, `script-${name}.json`));
      }
      for (const name of WORKSPACES) makeRepo(wsPath(root, name));
      // The kernel runs approved checks with npm, found on its PATH (as in flow.ts).
      const npm = [path.dirname(process.execPath), ...(process.env.PATH ?? '').split(path.delimiter)]
        .map(dir => path.join(dir, 'npm')).find(file => existsSync(file));
      if (npm && process.platform !== 'win32' && !existsSync(path.join(folders.bin, 'npm'))) symlinkSync(npm, path.join(folders.bin, 'npm'));
    },
  });
  const log = path.join(root, 'stub-calls.log');
  return Object.assign(kernel, {
    setScript(name: RunAgent, script: Script & { reviewHang?: boolean }) { writeFileSync(path.join(root, `script-${name}.json`), JSON.stringify(script)); },
    calls() { return existsSync(log) ? readFileSync(log, 'utf8').split('\n').filter(Boolean).map(line => JSON.parse(line) as StubCall) : []; },
  });
}

/** Stops stub processes the stopped kernel left behind: hanging workers and a hanging review. */
function killLeftovers(kernel: RunKernel): void {
  killLeftoverStubs(path.join(kernel.root, 'stub-calls.log'), kernel.root);
  for (const call of kernel.calls().filter(c => c.event === 'review-hang')) {
    try { process.kill(call.pid!, 'SIGKILL'); } catch { /* already gone */ }
  }
}

type Preview = { runId: string; phase: string; revision: number; expectedSha: string; actions: string[]; reason?: string; tasks: Array<{ id: string; status: string }> };
type Receipt = { runId: string; reason: string; integration: string; review: string; execution: string; revision: number; candidate?: string; verified: string[] };

async function previews(kernel: Kernel, sessionId: string): Promise<Preview[]> {
  const r = await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId } });
  assert.equal(r.status, 200, kernel.output());
  return r.body as Preview[];
}
async function receipt(kernel: Kernel, sessionId: string, runId: string): Promise<Receipt | undefined> {
  const r = await kernel.api<any>('GET /api/sessions/{id}/recoveries', { params: { id: sessionId }, headers: { 'X-Delivery-View': '1' } });
  assert.equal(r.status, 200, kernel.output());
  return (r.body.deliveries as Receipt[]).find(d => d.runId === runId);
}
const settled = (kernel: Kernel, sessionId: string, runId: string, reason: string, timeoutMs = 90_000) =>
  until(async () => { const d = await receipt(kernel, sessionId, runId); return d?.reason === reason ? d : undefined; },
    `${runId} reaching ${reason}`, timeoutMs).catch(async error => {
    throw new Error(`${(error as Error).message}; last receipt ${JSON.stringify(await receipt(kernel, sessionId, runId))}` + kernelLogTail(kernel));
  });
/** The part of a recovery preview that must not change when another kernel opens the run. */
const shape = (p: Preview) => ({ runId: p.runId, phase: p.phase, actions: [...p.actions].sort(), tasks: p.tasks.map(t => [t.id, t.status]) });

interface RunSession { sessionId: string; runId: string; planId: string; messageId: string }

async function newSession(kernel: Kernel, workspace: WorkspaceName, title: string): Promise<string> {
  const created = await kernel.api<any>('POST /api/sessions', { body: { title, workspacePath: wsPath(kernel.root, workspace), supervisorAgentId: 'claude' } });
  assert.equal(created.status, 201);
  return created.body.session.session.id;
}

async function plan(kernel: RunKernel, events: EventSocket<any>, sessionId: string, tasks: PlanTask[], extra: { reviewHang?: boolean; verdict?: 'PASS' | 'NEEDS_REWORK' } = {}): Promise<RunSession> {
  kernel.setScript('claude', { plan: { tasks }, review: { verdict: extra.verdict ?? 'PASS' }, reviewHang: extra.reviewHang });
  const card = await requestPlan(kernel, events, sessionId);
  const planId = card.message.planPayload.planId;
  assert.deepEqual((card.message.planPayload.proposedTasks as Array<{ id: string }>).map(t => t.id), tasks.map(t => t.id), JSON.stringify(card.message.planPayload.planningDiagnostics));
  return { sessionId, planId, runId: 'run_' + planId, messageId: card.message.id };
}

async function approve(kernel: Kernel, run: RunSession): Promise<void> {
  const approved = await kernel.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: run.sessionId }, body: { planId: run.planId, messageId: run.messageId } });
  assert.equal(approved.status, 200, JSON.stringify(approved.body));
}

async function threadsOf(kernel: Kernel, sessionId: string): Promise<Array<{ id: string; status: string; agentId: string; title: string }>> {
  const detail = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
  assert.equal(detail.status, 200, kernel.output());
  return detail.body.session.threads;
}

/** A worker task for `agent` writing `file` (and hanging afterwards when asked). */
function workTask(id: string, agent: RunAgent, file: string, extra: Partial<PlanTask> = {}): PlanTask {
  return task(id, file, { agentId: agent, ...extra });
}

interface Driven {
  merged: RunSession & { gated: RunSession };
  rework: RunSession;
  gate: RunSession & { request: { id: string; contentHash: string } };
  pending: RunSession;
  reviewing: RunSession;
  second: RunSession;
  dirty: RunSession;
  /** Recovery previews of the runs that had come to rest, as the first kernel showed them. */
  rested: Record<string, ReturnType<typeof shape>[]>;
  threads: Record<string, Array<[string, string]>>;
}

/** Drives one run per session into each state; the first kernel is left running with three members and the review hanging. */
async function drive(kernel: RunKernel): Promise<Driven> {
  const events = await kernel.ws<any>();
  const root = kernel.root;
  const policy = await kernel.api<any>('PUT /api/routing-policy', { body: {
    enabled: false,
    approvedVerificationChecksByWorkspace: Object.fromEntries(WORKSPACES.map(w => [wsPath(root, w), ['test']])),
    cliReviewByWorkspace: Object.fromEntries(WORKSPACES.map(w => [wsPath(root, w), true])),
  } });
  assert.equal(policy.status, 200);

  // Merged: the first run stops at the workspace-command consent gate; once approved, the next one is reviewed and merged.
  const mergedSession = await newSession(kernel, 'main', '跨内核·已合入');
  kernel.setScript('codex', { workers: [{ match: '[执行单] merged ', write: { 'src/merged.ts': 'export const merged = 1;\n' } },
    { match: '[执行单] rework ', write: { 'src/rework.ts': 'export const rework = 1;\n' } },
    { match: '[执行单] gated ', write: { 'src/gated.ts': 'export const gated = 1;\n' } },
    { match: '[执行单] reviewed ', write: { 'src/reviewed.ts': 'export const reviewed = 1;\n' } },
    { match: '[执行单] first ', write: { 'src/first.ts': 'export const first = 1;\n' } },
    { match: '[执行单] later ', hang: true, lines: ['第二项运行到一半'] },
    { match: '[执行单] pending ', write: { 'src/pending.ts': 'export const pending = 1;\n' } }] });
  const gated = await plan(kernel, events, mergedSession, [workTask('merged', 'codex', 'src/merged.ts')]);
  await approve(kernel, gated);
  await settled(kernel, mergedSession, gated.runId, 'CHECK_PERMISSION');
  const commands = await kernel.api<any>('GET /api/workspace-commands', { query: { workspacePath: wsPath(root, 'main') } });
  const consent = commands.body.requests.find((r: { status: string }) => r.status === 'pending');
  assert.ok(consent, 'the consent request of the main workspace');
  assert.equal((await kernel.api<any>('POST /api/workspace-commands/{id}/decision', { params: { id: consent.id }, body: { decision: 'approve', contentHash: consent.contentHash } })).status, 200);
  const merged = await plan(kernel, events, mergedSession, [workTask('merged', 'codex', 'src/merged.ts')]);
  await approve(kernel, merged);
  await settled(kernel, mergedSession, merged.runId, 'MERGED', 150_000);

  // Reviewed as needing rework.
  const reworkSession = await newSession(kernel, 'main', '跨内核·需返工');
  const rework = await plan(kernel, events, reworkSession, [workTask('rework', 'codex', 'src/rework.ts')], { verdict: 'NEEDS_REWORK' });
  await approve(kernel, rework);
  await until(async () => (await previews(kernel, reworkSession)).find(p => p.runId === rework.runId), 'the rework run offering recovery', 150_000);

  // Stopped at the consent gate of another workspace, the request left pending.
  const gateSession = await newSession(kernel, 'gate', '跨内核·待授权');
  const gate = await plan(kernel, events, gateSession, [workTask('gated', 'codex', 'src/gated.ts')]);
  await approve(kernel, gate);
  await settled(kernel, gateSession, gate.runId, 'CHECK_PERMISSION');
  const gateRequests = await kernel.api<any>('GET /api/workspace-commands', { query: { workspacePath: wsPath(root, 'gate') } });
  const request = gateRequests.body.requests.find((r: { status: string }) => r.status === 'pending');
  assert.ok(request, 'the gate workspace has a pending consent request');

  // A plan waiting for the user's approval.
  const pendingSession = await newSession(kernel, 'plan', '跨内核·待审批');
  const pending = await plan(kernel, events, pendingSession, [workTask('pending', 'codex', 'src/pending.ts')]);

  // In the batch review (the review CLI hangs).
  const reviewSession = await newSession(kernel, 'main', '跨内核·验收中');
  const reviewing = await plan(kernel, events, reviewSession, [workTask('reviewed', 'codex', 'src/reviewed.ts')], { reviewHang: true });
  await approve(kernel, reviewing);
  await until(() => kernel.calls().some(c => c.event === 'review-hang'), 'the batch review hanging', 120_000);
  kernel.setScript('claude', {});

  // The first task merged into the run's candidate, the second one running.
  const secondSession = await newSession(kernel, 'second', '跨内核·第二项执行中');
  const second = await plan(kernel, events, secondSession, [workTask('first', 'codex', 'src/first.ts'),
    workTask('later', 'codex', 'src/later.ts', { dependsOn: ['first'] })]);
  await approve(kernel, second);
  await until(() => kernel.calls().some(c => c.name === 'codex' && c.event === 'hang'), 'the second task running', 120_000);

  // Running, with a change in the work tree nobody accounted for yet.
  kernel.setScript('qwen', { workers: [{ write: { 'src/dirty.ts': 'export const dirty = 1;\n' }, hang: true, lines: ['写了一半'] }] });
  const dirtySession = await newSession(kernel, 'dirty', '跨内核·现场有改动');
  const dirty = await plan(kernel, events, dirtySession, [workTask('dirty', 'qwen', 'src/dirty.ts')]);
  await approve(kernel, dirty);
  await until(() => kernel.calls().some(c => c.name === 'qwen' && c.event === 'hang'), 'the qwen worker running', 120_000).catch(async e => { throw new Error(e.message + JSON.stringify(await threadsOf(kernel, dirtySession)) + JSON.stringify(await receipt(kernel, dirtySession, dirty.runId))); });

  const rested: Driven['rested'] = {};
  const threads: Driven['threads'] = {};
  for (const id of [mergedSession, reworkSession, gateSession, pendingSession, reviewSession, secondSession, dirtySession]) {
    rested[id] = (await previews(kernel, id)).map(shape);
    threads[id] = (await threadsOf(kernel, id)).map(t => [t.id, t.status]);
  }
  assert.deepEqual(events.invalid.map(e => e.message), []);
  return { merged: { ...merged, gated }, rework, gate: { ...gate, request: { id: request.id, contentHash: request.contentHash } }, pending, reviewing, second, dirty, rested, threads };
}

/** One line of the state matrix for the report: how the second kernel showed an interrupted run, and what came of it. */
type Outcome = { state: string; phase: string; actions: string[]; tasks: string; result: string };

/**
 * An interrupted run must be listed with its tasks and at least a safe end. When the second kernel
 * offers resume, resuming must carry the run on (`carriedOn` waits for that); otherwise end must close it.
 */
async function carryOn(kernel: RunKernel, state: string, run: RunSession, taskIds: string[], beforeResume: () => void,
  carriedOn: () => Promise<unknown>): Promise<Outcome> {
  const preview = await until(async () => (await previews(kernel, run.sessionId)).find(p => p.runId === run.runId),
    `${state}: a recovery entry`, 30_000).catch(async error => { throw new Error((error as Error).message + kernelLogTail(kernel)); });
  assert.equal(preview.phase, 'INTERRUPTED', `${state}: ${JSON.stringify(preview)}`);
  assert.deepEqual(preview.tasks.map(t => t.id), taskIds, state);
  assert.ok(preview.actions.includes('end'), `${state}: an interrupted run can always be ended; ${JSON.stringify(preview)}`);
  assert.match(preview.expectedSha, /^[0-9a-f]{40}$/);
  const outcome: Outcome = { state, phase: preview.phase, actions: [...preview.actions].sort(), tasks: preview.tasks.map(t => `${t.id}=${t.status}`).join(' '), result: '' };
  const action = preview.actions.includes('resume') ? 'resume' : 'end';
  if (action === 'resume') beforeResume();
  const body = { action, revision: preview.revision, expectedSha: preview.expectedSha, idempotencyKey: `cross-${action}-${run.runId}` };
  const done = await kernel.api<any>('POST /api/sessions/{id}/recoveries/{runId}', { params: { id: run.sessionId, runId: run.runId }, body });
  assert.equal(done.status, 200, `${state}: ${action} ${JSON.stringify(done.body)}` + kernelLogTail(kernel));
  assert.deepEqual(done.body, { ok: true, duplicate: false });
  if (action === 'resume') {
    await carriedOn();
    outcome.result = 'resumed and carried on';
  } else {
    await until(async () => !(await previews(kernel, run.sessionId)).some(p => p.runId === run.runId && p.actions.includes('end')), `${state}: the ended run closed`);
    outcome.result = 'ended';
  }
  return outcome;
}

const doneThread = (kernel: Kernel, sessionId: string, title: string) =>
  until(async () => (await threadsOf(kernel, sessionId)).find(th => th.title === title && th.status === 'DONE'), `thread ${title} DONE`, 120_000)
    .catch(async error => { throw new Error((error as Error).message + JSON.stringify(await threadsOf(kernel, sessionId)) + kernelLogTail(kernel)); });

// The TypeScript kernel of this line cannot start an npm-installed CLI (an npm cmd-shim) on Windows:
// its planner spawns the .cmd file without a shell, which Node refuses (fixed on main by 14e542e, not
// merged into the rust line). So with the TypeScript kernel as A these cases are not registered on
// Windows; they run on Linux and macOS, and on Windows when AO_KERNEL_CMD names another kernel.
const runsHere = process.platform !== 'win32' || !!process.env.AO_KERNEL_CMD;

if (runsHere) describe('switching kernels in the middle of supervised runs', { skip }, () => {
  for (const [label, first, second] of [['A then B', 'A', 'B'], ['B then A', 'B', 'A']] as const) {
    it(`${label}: the second kernel lists every run and carries the interrupted ones on`, { timeout: 600_000 }, async t => {
      const pick = (which: 'A' | 'B') => (which === 'A' ? kernelCommand() : b!);
      const one = await startRunKernel(t, pick(first));
      const d = await drive(one);
      await one.stop();
      killLeftovers(one);
      const world = first === 'B' ? rows(one.home, V7_TABLES) : undefined;
      const two = await startRunKernel(t, pick(second), one);
      t.after(() => killLeftovers(two));
      const events = await two.ws<any>();

      // Every session and thread is still there; threads that had finished keep their status.
      for (const [sessionId, before] of Object.entries(d.threads)) {
        const after = new Map((await threadsOf(two, sessionId)).map(th => [th.id, th.status]));
        for (const [id, status] of before) {
          assert.ok(after.has(id), `thread ${id} is listed`);
          if (status === 'DONE') assert.equal(after.get(id), 'DONE', `thread ${id}`);
        }
      }
      // Runs that had come to rest show the same recovery choices.
      for (const [sessionId, before] of Object.entries(d.rested)) {
        const rested = before.filter(p => p.phase !== 'RUNNING');
        const after = (await previews(two, sessionId)).map(shape).filter(p => rested.some(r => r.runId === p.runId));
        assert.deepEqual(after, rested, `recovery choices of session ${sessionId}`);
      }
      assert.ok(d.rested[d.rework.sessionId].some(p => p.runId === d.rework.runId), 'the reworked run offered a recovery choice before the switch');

      // Merged: the receipt, the idempotent delivery check, the merged file.
      const merged = await receipt(two, d.merged.sessionId, d.merged.runId);
      assert.deepEqual([merged?.reason, merged?.integration, merged?.review, merged?.verified], ['MERGED', 'merged', 'passed', ['test']]);
      const check = await two.api<any>('POST /api/sessions/{id}/deliveries/{runId}/check', {
        params: { id: d.merged.sessionId, runId: d.merged.runId }, body: { revision: merged!.revision, candidate: merged!.candidate } });
      assert.equal(check.status, 200, JSON.stringify(check.body));
      assert.deepEqual(check.body, { ok: true, duplicate: true });
      assert.equal(gitIn(wsPath(two.root, 'main'), 'show', 'HEAD:src/merged.ts'), 'export const merged = 1;');
      assert.equal((await receipt(two, d.merged.sessionId, d.merged.gated.runId))?.reason, 'CHECK_PERMISSION');

      // Stopped at the consent gate: the request is still pending and can be decided.
      assert.equal((await receipt(two, d.gate.sessionId, d.gate.runId))?.reason, 'CHECK_PERMISSION');
      const requests = await two.api<any>('GET /api/workspace-commands', { query: { workspacePath: wsPath(two.root, 'gate') } });
      const request = requests.body.requests.find((r: { id: string }) => r.id === d.gate.request.id);
      assert.deepEqual([request?.status, request?.contentHash], ['pending', d.gate.request.contentHash]);
      const decided = await two.api<any>('POST /api/workspace-commands/{id}/decision', { params: { id: request.id }, body: { decision: 'approve', contentHash: request.contentHash } });
      assert.equal(decided.status, 200);
      assert.equal(decided.body.request?.status, 'approved');

      // Waiting for approval: the card is still pending, and approving it dispatches the task.
      const pendingSession = (await two.api<any>('GET /api/sessions/{id}', { params: { id: d.pending.sessionId } })).body.session;
      assert.equal(pendingSession.session.planStatus, 'AWAITING_PLAN_APPROVAL');
      const card = pendingSession.messages.find((m: { id: string }) => m.id === d.pending.messageId);
      assert.deepEqual([card?.type, card?.planPayload?.planId, card?.planPayload?.status], ['PLAN_APPROVAL_CARD', d.pending.planId, 'PENDING']);
      await approve(two, d.pending);
      await doneThread(two, d.pending.sessionId, '写入 src/pending.ts');

      // Interrupted runs: in the batch review, with the second task running, with an unaccounted change.
      const outcomes: Outcome[] = [];
      const reviews = () => two.calls().filter(c => c.event === 'review').length;
      const reviewsBefore = reviews();
      outcomes.push(await carryOn(two, 'reviewing', d.reviewing, ['reviewed'], () => two.setScript('claude', { review: { verdict: 'PASS' } }), async () => {
        await until(async () => (await receipt(two, d.reviewing.sessionId, d.reviewing.runId))?.review === 'passed', 'the resumed review passing', 120_000);
        assert.ok(reviews() > reviewsBefore, 'the review ran again');
      }));
      outcomes.push(await carryOn(two, 'second task running', d.second, ['first', 'later'],
        () => two.setScript('codex', { workers: [{ match: '[执行单] later ', write: { 'src/later.ts': 'export const later = 1;\n' } }] }),
        () => doneThread(two, d.second.sessionId, '写入 src/later.ts')));
      outcomes.push(await carryOn(two, 'running with a change in the work tree', d.dirty, ['dirty'],
        () => two.setScript('qwen', { workers: [{ write: { 'src/dirty.ts': 'export const dirty = 1;\n' } }] }),
        () => doneThread(two, d.dirty.sessionId, '写入 src/dirty.ts')));
      for (const o of outcomes) t.diagnostic(`${label} · ${o.state}: phase ${o.phase}, actions [${o.actions.join(', ')}], tasks ${o.tasks} → ${o.result}`);

      await two.stop();
      killLeftovers(two);
      assert.deepEqual(events.invalid.map(e => e.message), []);
      checkWorld(one.home, first, world);
    });
  }
});

// ---------------------------------------------------------------------------------------------
// A v1.2.0 database (schema v4) upgraded by each kernel on its own: the results must match table by table.
// ---------------------------------------------------------------------------------------------

const V120 = path.join(repoRoot, 'packages', 'desktop', 'test', 'history-v1.2.0.sql');

/** Writes the v1.2.0 schema with a little history into `<home>/.agenthub/history.db`. */
const V120_WORKSPACE = '/fixture/v1.2.0';

function writeV120(home: string): void {
  const workspace = V120_WORKSPACE;
  mkdirSync(path.join(home, '.agenthub'), { recursive: true });
  const db = new DatabaseSync(path.join(home, '.agenthub', 'history.db'));
  try {
    db.exec(readFileSync(V120, 'utf8'));
    db.prepare(`INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at, rolling_summary, summarized_count)
      VALUES ('old', '旧版会话', ?, 'claude', 1, 2, '旧摘要', 1)`).run(workspace);
    db.exec(`INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, timestamp) VALUES
        ('m1', 'old', 'user', '我', 'USER_TEXT', '旧版历史消息：青铜色的风铃', 10),
        ('m2', 'old', 'system', '系统', 'SYSTEM_EVENT', '旧版系统消息', 11);
      INSERT INTO thread_nodes (id, session_id, agent_id, agent_name, title, status, progress, created_at, updated_at)
        VALUES ('th1', 'old', 'codex', 'Codex', '旧版任务', 'DONE', 100, 12, 13);`);
    db.prepare(`INSERT INTO project_memories (id, workspace_path, rule_summary, updated_at, category, pinned) VALUES ('mem1', ?, '旧版记忆', 14, 'experience', 1)`).run(workspace);
    db.exec(`INSERT INTO app_settings (key, value_json, updated_at) VALUES ('office3d_diy_config', '{"lightingMode":"on","items":[]}', 15)`);
  } finally { db.close(); }
}

/** Every row of every table (FTS shadow tables and the planner's statistics left out), ordered, with migration times dropped. */
function contents(home: string): Record<string, unknown[]> {
  const db = new DatabaseSync(path.join(home, '.agenthub', 'history.db'), { readOnly: true });
  try {
    const tables = (db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT GLOB 'sqlite_*' AND name NOT GLOB '*_fts_*' ORDER BY name").all() as { name: string }[]).map(r => r.name);
    return Object.fromEntries(tables.map(name => {
      const rows = db.prepare(`SELECT * FROM "${name}"`).all() as Record<string, unknown>[];
      const cleaned = rows.map(row => name === 'schema_migrations' ? { ...row, applied_at: undefined } : row).map(row => JSON.stringify(row));
      return [name, cleaned.sort()];
    }));
  } finally { db.close(); }
}

describe('a v1.2.0 database upgraded by either kernel', { skip }, () => {
  it('both kernels upgrade it to the same version 6 schema and rows (the Rust kernel adds version 7), and keep its history readable', { timeout: 120_000 }, async t => {
    const upgraded: Array<{ home: string; kernel: Kernel }> = [];
    for (const command of [kernelCommand(), b!]) {
      const kernel = await startKernel(t, { command, prepare: ({ home }) => writeV120(home) });
      const old = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: 'old' } });
      assert.equal(old.status, 200, kernel.output());
      assert.deepEqual(old.body.session.messages.filter((m: { id: string }) => ['m1', 'm2'].includes(m.id)).map((m: { content: string }) => m.content),
        ['旧版历史消息：青铜色的风铃', '旧版系统消息']);
      const found = await kernel.api<any>('GET /api/sessions/{id}/history/search', { params: { id: 'old' }, query: { q: '青铜色的风铃' } });
      assert.ok(found.body.results.some((r: { messageId: string }) => r.messageId === 'm1'), 'the upgraded full-text index finds the old message');
      const memories = await kernel.api<any>('GET /api/memories', { query: { workspacePath: V120_WORKSPACE } });
      assert.ok(memories.body.memories.some((m: { id: string }) => m.id === 'mem1'), JSON.stringify(memories.body));
      await kernel.stop();
      upgraded.push({ home: kernel.home, kernel });
    }
    // A is the TypeScript kernel (stops at version 6), B the Rust kernel (goes on to 7).
    const [a, other] = upgraded;
    assert.equal(userVersion(a.home), 6);
    assert.equal(userVersion(other.home), 7);
    assert.deepEqual(splitV7(schema(a.home)).added, []);
    assert.deepEqual(splitV7(schema(other.home)).base, schema(a.home), 'the same schema apart from version 7');
    assert.deepEqual(splitV7(schema(other.home)).added, V7_OBJECTS, 'exactly the version 7 objects are extra');
    assert.ok(existsSync(dbPath(other.home) + '.schema-v4.bak'), 'the Rust kernel backed up the version 4 database');
    const ca = contents(a.home);
    const cb = contents(other.home);
    const world = V7_TABLES.filter(name => !name.startsWith('sqlite_'));
    assert.deepEqual(Object.keys(cb).filter(name => !(name in ca)).sort(), [...world].sort(), 'the only extra tables are the world tables');
    // Every version 6 table holds the same rows; the only extra row is the record of step 7.
    const step7 = cb.schema_migrations.filter(row => !ca.schema_migrations.includes(row)).map(row => JSON.parse(String(row)));
    assert.deepEqual(step7, [{ version: 7, name: 'world_profiles_and_ledger' }]);
    for (const table of Object.keys(ca)) {
      const expected: unknown[] = table === 'schema_migrations' ? [...ca[table], JSON.stringify(step7[0])].sort() : ca[table];
      assert.deepEqual(cb[table], expected, `rows of ${table}`);
    }
    // The world starts with the office profile only: an empty ledger, so no balances, items or profiles.
    const profile = cb.world_profile.map(row => JSON.parse(String(row)));
    assert.equal(profile.length, 1);
    assert.deepEqual([profile[0].id, profile[0].display_name, profile[0].revision], [1, '我的办公室', 1]);
    assert.ok(profile[0].economy_started_at > 0 && profile[0].economy_started_at === profile[0].updated_at);
    for (const table of world.filter(name => name !== 'world_profile')) assert.deepEqual(cb[table], [], `${table} starts empty`);
  });
});

// ---------------------------------------------------------------------------------------------
// Usage written by one kernel and read by the other: the token telemetry rows, the dispatch
// transcripts and quota-usage.json of a supervised run (stage 1 gaps B12, N2).
// ---------------------------------------------------------------------------------------------

if (runsHere) describe('switching kernels: usage recorded by the first kernel', { skip }, () => {
  for (const [label, first, second] of [['A then B', 'A', 'B'], ['B then A', 'B', 'A']] as const) {
    it(`${label}: telemetry, dispatch transcripts and quota usage are read by the second`, { timeout: 240_000 }, async t => {
      const pick = (which: 'A' | 'B') => (which === 'A' ? kernelCommand() : b!);
      const one = await startFlowKernel(t, { command: pick(first) });
      const events = await one.ws<any>();
      const sessionId = (await one.api<any>('GET /api/bootstrap')).body.activeSession.session.id;
      assert.equal((await one.api<any>('PUT /api/routing-policy', { body: policyFor(one.workspace) })).status, 200);
      one.setScript({ plan: { tasks: [task('usage', 'src/usage.ts')] }, review: { verdict: 'PASS' },
        workers: [{ write: { 'src/usage.ts': 'export const usage = 1;\n' }, lines: ['model: stub-codex-7', 'tokens used: 2468'] }] });
      const card = await requestPlan(one, events, sessionId);
      const approved = await one.api<any>('POST /api/sessions/{id}/plan/approve', { params: { id: sessionId }, body: { planId: card.message.planPayload.planId, messageId: card.message.id } });
      assert.equal(approved.status, 200, JSON.stringify(approved.body));
      const written = await until(async () => {
        const s = (await one.api<any>('GET /api/telemetry/token-efficiency', { query: { sessionId } })).body;
        return (s.recent as Array<{ phase: string }>).some(r => r.phase === 'worker') ? s : undefined;
      }, 'the worker telemetry row' + kernelLogTail(one), 120_000);
      const logs = (await one.api<any>('GET /api/routing-policy/dispatch-logs', { query: { sessionId } })).body.logs as Array<{ id: string }>;
      const transcript = logs.find(l => !l.id.startsWith('legacy_'));
      assert.ok(transcript, JSON.stringify(logs));
      const codex = await until(async () => {
        const q = (await one.api<any>('GET /api/agents')).body.agents.find((a: { id: string }) => a.id === 'codex')?.quota;
        return q?.usedTokens >= 2468 ? q : undefined;
      }, 'codex usage from its terminal');
      // The TypeScript kernel writes streamed usage 300 ms later and does not write it when it stops:
      // wait until the file holds the figures before stopping, so the second kernel reads them.
      const usageFile = path.join(one.home, '.agenthub', 'quota-usage.json');
      await until(() => existsSync(usageFile) && JSON.parse(readFileSync(usageFile, 'utf8')).codex?.usedTokens >= codex.usedTokens, 'codex usage in quota-usage.json');
      await one.stop();
      killLeftoverStubs(one.stubLog, one.root);

      const two = await startKernel(t, { command: pick(second), reuse: { root: one.root, home: one.home, workspace: one.workspace } });
      const read = (await two.api<any>('GET /api/telemetry/token-efficiency', { query: { sessionId } })).body;
      const ids = (rows: Array<{ id: string }>) => rows.map(r => r.id).sort();
      for (const row of written.recent as Array<{ id: string }>) {
        assert.ok(ids(read.recent).includes(row.id), `telemetry row ${row.id} is read`);
      }
      const byId = new Map((read.recent as Array<Record<string, unknown>>).map(r => [r.id, r]));
      for (const row of written.recent as Array<Record<string, unknown>>) assert.deepEqual(byId.get(row.id), row, 'the row reads the same');
      assert.ok(read.workerTokens >= written.workerTokens && read.planningTokens >= written.planningTokens);
      const readLogs = (await two.api<any>('GET /api/routing-policy/dispatch-logs', { query: { sessionId } })).body.logs as Array<{ id: string }>;
      assert.deepEqual(readLogs.find(l => l.id === transcript.id), transcript, 'the dispatch transcript reads the same');
      const quota = (await two.api<any>('GET /api/agents')).body.agents.find((a: { id: string }) => a.id === 'codex')?.quota;
      const stored = JSON.parse(readFileSync(usageFile, 'utf8')).codex;
      assert.ok(codex.usedTokens >= 2468 && stored.usedTokens >= codex.usedTokens, JSON.stringify(stored));
      assert.equal(quota?.usedTokens, stored.usedTokens, 'quota-usage.json is read as written');
      assert.equal(quota?.modelId, 'stub-codex-7');
      assert.equal(quota?.source, 'pty-parsed');
      await two.stop();
    });
  }
});
