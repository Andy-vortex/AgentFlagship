import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { describe, it } from 'node:test';
import { kernelFeatures, startKernel, type Kernel } from '../src/kernel.js';
import { dbPath, LATEST_SCHEMA_VERSION, LOCAL_OBJECTS, LOCAL_TABLES, objectName, ORG_TABLES, SCHEDULE_TABLES, schemaOf, seedVersion4, userVersionOf, V7_OBJECTS, WORLD_TABLES, WORLD_V9_OBJECTS } from '../src/world-db.js';

// Database migrations to the latest version (7 for the world, 8 for local folder projects), as
// docs/kernel-contract/process.md ("SQLite database") and the design's section 2 describe it: a
// new database is at the latest version with every world table, the local folder table, and one
// world_profile row whose economy_started_at is the moment of creation; an older database is
// backed up as history.db.schema-v<N>.bak, upgraded step by step to the latest version with its
// data and its other tables kept, economy_started_at set to the moment of the upgrade; a restart
// runs no step again; a database above the latest version is refused (exit 1) and left byte for
// byte as it was. Read from the database file with node:sqlite once the kernel has stopped.
//
// The world routes exist in the Rust kernel only; a kernel that has them is announced by listing
// `world` in AO_KERNEL_FEATURES, otherwise the file is skipped.
const features = kernelFeatures();
const skip = features.includes('world') ? false : 'AO_KERNEL_FEATURES does not list world';

const STEPS_THROUGH_9 = [
  [1, 'baseline_v1_core_and_fts'], [2, 'v2_repo_code_index'], [3, 'v3_blueprints_and_context_packs'], [4, 'v4_token_efficiency_telemetry'],
  [5, 'delivery_ledger_and_stage_claims'], [6, 'consent_gates'], [7, 'world_profiles_and_ledger'], [8, 'local_folder_projects'],
  [9, 'world_layout_and_ledger_rebuild'],
] as const;

function assertMigrationsThrough9(steps: Array<{ version: number; name: string }>, latestVersion: number): void {
  assert.ok(latestVersion >= 9, `user_version ${latestVersion} must be >= 9`);
  assert.equal(steps.length, latestVersion, 'one migration record per contiguous version from 1 to latest');
  steps.forEach((step, idx) => {
    assert.equal(step.version, idx + 1, `migration version at index ${idx} is contiguous`);
  });
  assert.deepEqual(
    steps.slice(0, STEPS_THROUGH_9.length).map(m => [m.version, m.name]),
    STEPS_THROUGH_9,
  );
  const step9 = steps.find(m => m.version === 9);
  assert.ok(step9, 'step 9 is recorded');
  assert.equal(step9.name, 'world_layout_and_ledger_rebuild');
}

const dataDir = (home: string) => path.join(home, '.agenthub');
const dbFile = dbPath;

function read<T>(file: string, query: (db: DatabaseSync) => T): T {
  const db = new DatabaseSync(file, { readOnly: true });
  try { return query(db); } finally { db.close(); }
}

const plain = (rows: unknown[]) => rows.map(row => JSON.parse(JSON.stringify(row, (_, v) => (typeof v === 'bigint' ? Number(v) : v))));
const userVersion = userVersionOf;
const migrations = (file: string) => read(file, db => plain(db.prepare('SELECT version, name, applied_at FROM schema_migrations ORDER BY version').all()));
const worldProfile = (file: string) => read(file, db => plain(db.prepare('SELECT * FROM world_profile').all()));

const schema = schemaOf;
const names = (rows: string[]) => rows.map(objectName);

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

describe('database version 7', { skip }, () => {
  it('a new database is created at the latest version with every step recorded, every world table and one world_profile row from the moment of creation; no backup', async t => {
    const from = Date.now();
    const kernel = await startKernel(t);
    const to = Date.now();
    await stopped(kernel);
    const file = dbFile(kernel.home);
    const latest = userVersion(file);
    assert.ok(latest >= LATEST_SCHEMA_VERSION, `user_version ${latest} >= ${LATEST_SCHEMA_VERSION}`);
    assertMigrationsThrough9(migrations(file), latest);
    const objects = names(schema(file));
    for (const object of V7_OBJECTS) assert.ok(objects.includes(object), object);
    for (const object of LOCAL_OBJECTS) assert.ok(objects.includes(object), object);
    for (const object of WORLD_V9_OBJECTS) assert.ok(objects.includes(object), object);
    startedWithin(file, from, to);
    assert.deepEqual(backups(kernel.home), [], 'a fresh database gets no backup');
  });

  it('a version 4 database (release 1.2.0) is backed up, upgraded to the latest version with its data, the same schema as a new one, payroll starting at the upgrade', async t => {
    const from = Date.now();
    const kernel = await startKernel(t, { prepare: folders => seedVersion4(folders.home, folders.workspace) });
    const to = Date.now();
    const old = await kernel.api<any>('GET /api/sessions/{id}', { params: { id: 'old' } });
    assert.equal(old.status, 200, JSON.stringify(old.body));
    assert.equal(old.body.session.session.title, '旧版会话');
    assert.ok(old.body.session.messages.some((m: { content: string }) => m.content === '旧版历史消息'));
    await stopped(kernel);
    const file = dbFile(kernel.home);
    const latest = userVersion(file);
    assert.ok(latest >= LATEST_SCHEMA_VERSION, `user_version ${latest} >= ${LATEST_SCHEMA_VERSION}`);
    const steps = migrations(file);
    assertMigrationsThrough9(steps, latest);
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
    assert.equal(latest, userVersion(dbFile(fresh.home)), 'upgraded database reaches the same version as a new one');
    const upgraded = schema(file);
    const created = schema(dbFile(fresh.home));
    assert.deepEqual(names(upgraded), names(created), 'the same tables, indexes and triggers as a new database');
    const v7 = (rows: string[]) => rows.filter(row => V7_OBJECTS.includes(names([row])[0]));
    assert.deepEqual(v7(upgraded), v7(created), 'the version 7 objects are the same');
  });

  it('a version 6 database is backed up as schema-v6.bak and upgraded to the latest version; its schema and data end up as before, payroll starting at the upgrade', async t => {
    // A version 6 database as the Rust kernel's own steps 1..6 leave it: a new database with the
    // version 7 objects, the local folder table, the organization, the scheduled tasks, and the records of steps 7..latest taken out again.
    const first = await startKernel(t);
    const created = await first.api<any>('POST /api/sessions', { body: { title: '六版会话', workspacePath: first.workspace } });
    assert.equal(created.status, 201);
    const sessionId = created.body.session.session.id;
    await stopped(first);
    const file = dbFile(first.home);
    const latest = userVersion(file);
    const full = schema(file);
    const sessions = read(file, db => plain(db.prepare('SELECT * FROM sessions ORDER BY id').all()));
    const steps = migrations(file);
    const db = new DatabaseSync(file);
    try {
      for (const table of WORLD_TABLES) db.exec(`DROP TABLE ${table}`);
      for (const table of LOCAL_TABLES) db.exec(`DROP TABLE ${table}`);
      for (const table of ORG_TABLES) db.exec(`DROP TABLE ${table}`);
      for (const table of SCHEDULE_TABLES) db.exec(`DROP TABLE ${table}`);
      db.exec(`DELETE FROM sqlite_sequence WHERE name IN (${WORLD_TABLES.map(n => `'${n}'`).join(', ')})`);
      db.exec('DELETE FROM schema_migrations WHERE version >= 7');
      db.exec('PRAGMA user_version = 6');
    } finally { db.close(); }
    assert.ok(!names(schema(file)).some(n => n.startsWith('table | world_') || n.startsWith('table | member_')), 'the world tables are gone');
    assert.ok(!names(schema(file)).some(n => LOCAL_OBJECTS.includes(n)), 'the local folder tables are gone');
    const from = Date.now();
    const second = await restart(t, first);
    const to = Date.now();
    const found = await second.api<any>('GET /api/sessions/{id}', { params: { id: sessionId } });
    assert.equal(found.status, 200);
    assert.equal(found.body.session.session.title, '六版会话');
    await stopped(second);
    assert.equal(userVersion(file), latest);
    assert.deepEqual(schema(file), full, 'the schema is exactly the one of a new database');
    const after = migrations(file);
    assertMigrationsThrough9(after, latest);
    assert.deepEqual(after.slice(0, 6), steps.slice(0, 6), 'steps 1..6 not run again');
    const byVersion = (v: number) => after.find(m => m.version === v);
    assert.deepEqual([byVersion(7)?.version, byVersion(7)?.name], [7, 'world_profiles_and_ledger']);
    assert.deepEqual([byVersion(8)?.version, byVersion(8)?.name], [8, 'local_folder_projects']);
    assert.deepEqual([byVersion(9)?.version, byVersion(9)?.name], [9, 'world_layout_and_ledger_rebuild']);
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
    const latest = userVersion(file);
    assert.ok(latest >= LATEST_SCHEMA_VERSION);
    const before = { schema: schema(file), steps: migrations(file), world: worldProfile(file) };
    for (let round = 0; round < 2; round++) {
      const again = await restart(t, first);
      await stopped(again);
      assert.deepEqual({ schema: schema(file), steps: migrations(file), world: worldProfile(file) }, before, `restart ${round + 1}`);
      assert.equal(userVersion(file), latest);
      assert.deepEqual(backups(first.home), []);
    }
  });

  it('a database above the latest version is refused: exit code 1, a message naming the version, history.db byte for byte as it was, no backup', async t => {
    const first = await startKernel(t);
    await stopped(first);
    const futureVersion = userVersion(dbFile(first.home)) + 1;
    const db = new DatabaseSync(dbFile(first.home));
    try { db.exec(`PRAGMA user_version = ${futureVersion}`); } finally { db.close(); }
    assert.ok(!existsSync(dbFile(first.home) + '-wal'), 'no write-ahead log left before the start');
    const before = sha256(dbFile(first.home));
    await assert.rejects(restart(t, first), (error: Error & { exitCode?: number | null }) => {
      assert.match(error.message, /kernel exited before it was ready/);
      assert.equal(error.exitCode, 1, 'exit code 1 (process.md)');
      assert.match(error.message, new RegExp(`数据库版本 ${futureVersion}`), 'the refusal names the version found');
      return true;
    });
    assert.equal(sha256(dbFile(first.home)), before, 'history.db is byte for byte as it was');
    // That no other file appears either (no -wal, no -shm) is the next case (ruling 11).
    assert.equal(userVersion(dbFile(first.home)), futureVersion);
    assert.deepEqual(backups(first.home), [], 'no backup of a database it does not upgrade');
    assert.ok(!existsSync(dbFile(first.home) + `.schema-v${futureVersion}.bak`));
  });

  it('a database above the latest version is refused without opening it for writing: no file appears in the data folder (ruling 11)', async t => {
    const first = await startKernel(t);
    await first.stop();
    const futureVersion = userVersion(dbPath(first.home)) + 1;
    const db = new DatabaseSync(dbPath(first.home));
    try { db.exec(`PRAGMA user_version = ${futureVersion}`); } finally { db.close(); }
    const folder = path.dirname(dbPath(first.home));
    const before = readdirSync(folder).sort();
    await assert.rejects(startKernel(t, { reuse: { root: first.root, home: first.home, workspace: first.workspace } }), /kernel exited before it was ready/);
    const after = readdirSync(folder).sort();
    // The log folder exists from the first start; its files may grow, but no new entry may appear.
    assert.deepEqual(after.filter(f => !before.includes(f)), [], 'no new file next to history.db');
  });
});
