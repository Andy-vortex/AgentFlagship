import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { describe, it } from 'node:test';
import { kernelCommand, startKernel, type Kernel } from '../src/kernel.js';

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
