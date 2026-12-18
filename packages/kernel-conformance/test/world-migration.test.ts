import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { describe, it } from 'node:test';
import { repoRoot } from '../src/contract.js';
import { startKernel, type Kernel } from '../src/kernel.js';

// Database version 7 (stage 2), as docs/kernel-contract/process.md ("SQLite database") and the
// design's section 2 describe it: a new database is at version 7 with every world table and one
// world_profile row whose economy_started_at is the moment of creation; an older database is
// backed up as history.db.schema-v<N>.bak, upgraded step by step to 7 with its data and its other
// tables kept, economy_started_at set to the moment of the upgrade; a restart runs no step again;
// a database above version 7 is refused and left byte for byte as it was. Read from the database
// file with node:sqlite once the kernel has stopped.
//
// The world routes exist in the Rust kernel only; a kernel that has them is announced by listing
// `world` in AO_KERNEL_FEATURES, otherwise the file is skipped.
const features = (process.env.AO_KERNEL_FEATURES ?? '').split(',').map(f => f.trim());
const skip = features.includes('world') ? false : 'AO_KERNEL_FEATURES does not list world';

/** In an order that drops a table before the one it refers to. */
const WORLD_TABLES = ['member_equipment', 'member_profiles', 'world_owned_items', 'world_balances', 'world_ledger', 'world_profile'];
/** The objects version 7 adds, as `type | name` (as in cross-kernel-db.test.ts). */
const V7_OBJECTS = [
  'index | sqlite_autoindex_member_equipment_1', 'index | sqlite_autoindex_member_equipment_2', 'index | sqlite_autoindex_member_profiles_1',
  'index | sqlite_autoindex_world_balances_1', 'index | sqlite_autoindex_world_ledger_1', 'index | sqlite_autoindex_world_owned_items_1',
  'index | sqlite_autoindex_world_owned_items_2', 'index | world_ledger_agent', 'index | world_ledger_run', 'index | world_owned_owner',
  'table | member_equipment', 'table | member_profiles', 'table | sqlite_sequence', 'table | world_balances', 'table | world_ledger',
  'table | world_owned_items', 'table | world_profile',
  'trigger | world_ledger_no_delete', 'trigger | world_ledger_no_overwrite', 'trigger | world_ledger_no_update', 'trigger | world_ledger_post',
];
const STEPS = [
  [1, 'baseline_v1_core_and_fts'], [2, 'v2_repo_code_index'], [3, 'v3_blueprints_and_context_packs'], [4, 'v4_token_efficiency_telemetry'],
  [5, 'delivery_ledger_and_stage_claims'], [6, 'consent_gates'], [7, 'world_profiles_and_ledger'],
] as const;

const dataDir = (home: string) => path.join(home, '.agenthub');
const dbFile = (home: string) => path.join(dataDir(home), 'history.db');

function read<T>(file: string, query: (db: DatabaseSync) => T): T {
  const db = new DatabaseSync(file, { readOnly: true });
  try { return query(db); } finally { db.close(); }
}

const plain = (rows: unknown[]) => rows.map(row => JSON.parse(JSON.stringify(row, (_, v) => (typeof v === 'bigint' ? Number(v) : v))));
const userVersion = (file: string) => read(file, db => Number((db.prepare('PRAGMA user_version').get() as { user_version: number }).user_version));
const migrations = (file: string) => read(file, db => plain(db.prepare('SELECT version, name, applied_at FROM schema_migrations ORDER BY version').all()));
const worldProfile = (file: string) => read(file, db => plain(db.prepare('SELECT * FROM world_profile').all()));

/** sqlite_master as `type | name | sql` (whitespace folded), without the planner's statistics tables. */
function schema(file: string): string[] {
  return read(file, db => (db.prepare("SELECT type, name, sql FROM sqlite_master WHERE name NOT GLOB 'sqlite_stat*' ORDER BY type, name").all() as { type: string; name: string; sql: string | null }[])
    .map(r => [r.type, r.name, (r.sql ?? '').replace(/\s+/g, ' ').trim()].join(' | ')));
}
const names = (rows: string[]) => rows.map(row => row.split(' | ').slice(0, 2).join(' | '));

/** The upgrade backups in the data folder. */
const backups = (home: string) => readdirSync(dataDir(home)).filter(f => /^history\.db\.schema-v\d+\.bak$/.test(f)).sort();

const sha256 = (file: string) => createHash('sha256').update(readFileSync(file)).digest('hex');

async function stopped(kernel: Kernel): Promise<void> {
  const code = await kernel.stop();
  if (process.platform !== 'win32') assert.equal(code, 0, kernel.output());
}

const restart = (t: Parameters<typeof startKernel>[0], kernel: Kernel) =>
  startKernel(t, { reuse: { root: kernel.root, home: kernel.home, workspace: kernel.workspace } });

/** The one world_profile row was written between `from` and `to` (the upgrade's own clock, ms). */
function startedWithin(file: string, from: number, to: number): number {
  const rows = worldProfile(file);
  assert.equal(rows.length, 1, 'world_profile has exactly one row');
  assert.equal(rows[0].id, 1);
  const at = Number(rows[0].economy_started_at);
  assert.ok(at >= from && at <= to, `economy_started_at ${at} is the moment of the upgrade (${from}..${to})`);
  return at;
}

/** Rows of one old session and its message, by the columns version 4 already had. */
function oldRows(file: string): unknown[] {
  return read(file, db => plain([
    ...db.prepare("SELECT id, title, workspace_path, supervisor_agent_id, created_at, updated_at FROM sessions WHERE id = 'old'").all(),
    ...db.prepare("SELECT id, session_id, sender_id, type, content, timestamp FROM messages WHERE id = 'old-message'").all(),
  ]));
}

/** The schema of release 1.2.0 (version 4, packages/desktop/test/history-v1.2.0.sql) with one session and its message. */
function seedVersion4(home: string, workspace: string): void {
  mkdirSync(dataDir(home), { recursive: true });
  const db = new DatabaseSync(dbFile(home));
  try {
    db.exec(readFileSync(path.join(repoRoot, 'packages', 'desktop', 'test', 'history-v1.2.0.sql'), 'utf8'));
    db.prepare(`INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) VALUES ('old', '旧版会话', ?, 'claude', 1, 1)`).run(workspace);
    db.exec(`INSERT INTO messages (id, session_id, sender_id, type, content, timestamp) VALUES ('old-message', 'old', 'user', 'USER_TEXT', '旧版历史消息', 2)`);
  } finally { db.close(); }
}

describe('database version 7', { skip }, () => {
  it('a new database is created at version 7 with every step recorded, every world table and one world_profile row from the moment of creation; no backup', async t => {
    const from = Date.now();
    const kernel = await startKernel(t);
    const to = Date.now();
    await stopped(kernel);
    const file = dbFile(kernel.home);
    assert.equal(userVersion(file), 7);
    assert.deepEqual(migrations(file).map(m => [m.version, m.name]), STEPS);
    const objects = names(schema(file));
    for (const object of V7_OBJECTS) assert.ok(objects.includes(object), object);
    startedWithin(file, from, to);
    assert.deepEqual(backups(kernel.home), [], 'a fresh database gets no backup');
  });

  it('a version 4 database (release 1.2.0) is backed up, upgraded to 7 with its data, the same schema as a new one, payroll starting at the upgrade', async t => {
    const from = Date.now();
    const kernel = await startKernel(t, { prepare: folders => seedVersion4(folders.home, folders.workspace) });
    const to = Date.now();
    const old = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: 'old' } });
    assert.equal(old.status, 200, JSON.stringify(old.body));
    assert.equal(old.body.session.session.title, '旧版会话');
    assert.ok(old.body.session.messages.some((m: { content: string }) => m.content === '旧版历史消息'));
    await stopped(kernel);
    const file = dbFile(kernel.home);
    assert.equal(userVersion(file), 7);
    const steps = migrations(file);
    assert.deepEqual(steps.map(m => [m.version, m.name]), STEPS);
    assert.deepEqual(steps.slice(0, 4).map(m => m.applied_at), [0, 0, 0, 0], 'the records of the old steps are kept');
    for (const m of steps.slice(4)) assert.ok(m.applied_at >= from && m.applied_at <= to, `step ${m.version} applied now`);
    assert.deepEqual(oldRows(file), [
      { id: 'old', title: '旧版会话', workspace_path: kernel.workspace, supervisor_agent_id: 'claude', created_at: 1, updated_at: 1 },
      { id: 'old-message', session_id: 'old', sender_id: 'user', type: 'USER_TEXT', content: '旧版历史消息', timestamp: 2 },
    ], 'old rows unchanged');
    startedWithin(file, from, to);
    assert.deepEqual(backups(kernel.home), ['history.db.schema-v4.bak']);
    const backup = path.join(dataDir(kernel.home), 'history.db.schema-v4.bak');
    assert.equal(userVersion(backup), 4, 'the backup is the database as it was');
    assert.equal(oldRows(backup).length, 2);
    assert.ok(!names(schema(backup)).some(n => WORLD_TABLES.some(table => n === 'table | ' + table)), 'no world table in the backup');
    // Same objects as a database the kernel creates; the version 7 objects with the same SQL.
    const fresh = await startKernel(t);
    await stopped(fresh);
    const upgraded = schema(file);
    const created = schema(dbFile(fresh.home));
    assert.deepEqual(names(upgraded), names(created), 'the same tables, indexes and triggers as a new database');
    const v7 = (rows: string[]) => rows.filter(row => V7_OBJECTS.includes(names([row])[0]));
    assert.deepEqual(v7(upgraded), v7(created), 'the version 7 objects are the same');
  });

  it('a version 6 database is backed up as schema-v6.bak and upgraded to 7; its schema and data end up as before, payroll starting at the upgrade', async t => {
    // A version 6 database as the Rust kernel's own steps 1..6 leave it: a new database with the
    // version 7 objects and the record of step 7 taken out again.
    const first = await startKernel(t);
    const created = await first.api<any>('POST /api/sessions', { body: { title: '六版会话', workspacePath: first.workspace } });
    assert.equal(created.status, 201);
    const sessionId = created.body.session.session.id;
    await stopped(first);
    const file = dbFile(first.home);
    const full = schema(file);
    const sessions = read(file, db => plain(db.prepare('SELECT * FROM sessions ORDER BY id').all()));
    const steps = migrations(file);
    const db = new DatabaseSync(file);
    try {
      for (const table of WORLD_TABLES) db.exec(`DROP TABLE ${table}`);
      db.exec(`DELETE FROM sqlite_sequence WHERE name IN (${WORLD_TABLES.map(n => `'${n}'`).join(', ')})`);
      db.exec('DELETE FROM schema_migrations WHERE version = 7');
      db.exec('PRAGMA user_version = 6');
    } finally { db.close(); }
    assert.ok(!names(schema(file)).some(n => n.startsWith('table | world_') || n.startsWith('table | member_')), 'the world tables are gone');
    const from = Date.now();
    const second = await restart(t, first);
    const to = Date.now();
    const found = await second.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
    assert.equal(found.status, 200);
    assert.equal(found.body.session.session.title, '六版会话');
    await stopped(second);
    assert.equal(userVersion(file), 7);
    assert.deepEqual(schema(file), full, 'the schema is exactly the one of a new database');
    const after = migrations(file);
    assert.deepEqual(after.slice(0, 6), steps.slice(0, 6), 'steps 1..6 not run again');
    assert.deepEqual([after[6].version, after[6].name], [7, 'world_profiles_and_ledger']);
    assert.deepEqual(read(file, d => plain(d.prepare('SELECT * FROM sessions ORDER BY id').all())), sessions, 'sessions unchanged');
    startedWithin(file, from, to);
    assert.deepEqual(backups(first.home), ['history.db.schema-v6.bak']);
    const backup = path.join(dataDir(first.home), 'history.db.schema-v6.bak');
    assert.equal(userVersion(backup), 6);
    assert.deepEqual(read(backup, d => plain(d.prepare('SELECT * FROM sessions ORDER BY id').all())), sessions);
  });

  it('a restart runs no step again: schema, step records and the world_profile row stay as they are, no backup is written', async t => {
    const first = await startKernel(t);
    await stopped(first);
    const file = dbFile(first.home);
    const before = { schema: schema(file), steps: migrations(file), world: worldProfile(file) };
    for (let round = 0; round < 2; round++) {
      const again = await restart(t, first);
      await stopped(again);
      assert.deepEqual({ schema: schema(file), steps: migrations(file), world: worldProfile(file) }, before, `restart ${round + 1}`);
      assert.equal(userVersion(file), 7);
      assert.deepEqual(backups(first.home), []);
    }
  });

  it('a database above version 7 is refused: the kernel does not start and leaves every database file byte for byte as it was', async t => {
    const first = await startKernel(t);
    await stopped(first);
    const db = new DatabaseSync(dbFile(first.home));
    try { db.exec('PRAGMA user_version = 8'); } finally { db.close(); }
    assert.ok(!existsSync(dbFile(first.home) + '-wal'), 'no write-ahead log left before the start');
    const before = sha256(dbFile(first.home));
    await assert.rejects(restart(t, first), (error: Error) => {
      assert.match(error.message, /kernel exited before it was ready/);
      assert.match(error.message, /数据库版本 8/, 'the refusal names the version found');
      return true;
    });
    assert.equal(sha256(dbFile(first.home)), before, 'history.db is byte for byte as it was');
    // Opening a WAL database read-only may leave an empty -wal and a -shm index behind; neither
    // holds data. A -wal with content would be a write.
    const wal = dbFile(first.home) + '-wal';
    if (existsSync(wal)) assert.equal(readFileSync(wal).length, 0, 'nothing was written to the write-ahead log');
    assert.equal(userVersion(dbFile(first.home)), 8);
    assert.deepEqual(backups(first.home), [], 'no backup of a database it does not upgrade');
    assert.ok(!existsSync(dbFile(first.home) + '.schema-v8.bak'));
  });
});
