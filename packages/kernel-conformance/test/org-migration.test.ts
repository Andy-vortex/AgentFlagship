import assert from 'node:assert/strict';
import { existsSync, readdirSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { describe, it } from 'node:test';
import { kernelFeatures, startKernel, type Kernel } from '../src/kernel.js';
import { dbPath, objectName, ORG_OBJECTS, ORG_TABLES, SCHEDULE_TABLES, schemaOf, userVersionOf } from '../src/world-db.js';

// Schema version 10 (the organization): a new database and one upgraded from version 9 both get
// the five preset positions, nobody holds one, and nothing is enforced; the version 9 file is
// backed up and its data kept; later starts change nothing, whatever the user made of the presets.
// Read from the database file with node:sqlite once the kernel has stopped. Rust kernel only, so
// skipped with a kernel that does not list `world` in AO_KERNEL_FEATURES, as world-migration.test.ts.
const skip = kernelFeatures().includes('world') ? false : 'AO_KERNEL_FEATURES does not list world';

const PRESETS = [
  ['pos.chairman', '董事长', 1, 1, 100],
  ['pos.gm', '总经理', 2, 1, 100],
  ['pos.director', '总监', 3, 1, 100],
  ['pos.manager', '部门经理', 4, 1, 100],
  ['pos.staff', '员工', 5, 1, 100],
];

function read<T>(file: string, query: (db: DatabaseSync) => T): T {
  const db = new DatabaseSync(file, { readOnly: true });
  try { return query(db); } finally { db.close(); }
}

function write(file: string, ...sql: string[]): void {
  const db = new DatabaseSync(file);
  try {
    db.exec('PRAGMA foreign_keys = ON');
    for (const statement of sql) db.exec(statement);
  } finally { db.close(); }
}

const table = (file: string, name: string) => read(file, db => JSON.stringify(db.prepare(`SELECT * FROM ${name} ORDER BY 1`).all()));
const organization = (file: string) => ORG_TABLES.map(name => table(file, name));
const backups = (home: string) => readdirSync(path.dirname(dbPath(home))).filter(f => f.endsWith('.bak')).sort();

async function stopped(kernel: Kernel): Promise<void> {
  const code = await kernel.stop();
  if (process.platform !== 'win32') assert.equal(code, 0, kernel.output());
}

const restart = (t: Parameters<typeof startKernel>[0], kernel: Kernel) =>
  startKernel(t, { reuse: { root: kernel.root, home: kernel.home, workspace: kernel.workspace } });

function assertJustUpgraded(file: string, from: number, to: number): void {
  const objects = schemaOf(file).map(objectName);
  assert.deepEqual(objects.filter(name => ORG_OBJECTS.includes(name)), ORG_OBJECTS);
  const step = read(file, db => db.prepare('SELECT name FROM schema_migrations WHERE version = 10').get()) as { name: string };
  assert.equal(step.name, 'organization');
  const settings = read(file, db => db.prepare('SELECT * FROM org_settings').all()) as Record<string, number>[];
  assert.equal(settings.length, 1);
  const { updated_at: at, ...rest } = settings[0];
  assert.deepEqual(rest, { id: 1, enforced: 0, rule_subtree_dispatch: 0, rule_reviewer_outranks: 0, revision: 1 });
  assert.ok(at >= from && at <= to, `${at} is the moment of the upgrade (${from}..${to})`);
  const positions = read(file, db => db.prepare('SELECT id, name, rank, is_preset, pay_multiplier_pct FROM org_positions ORDER BY sort_order').all());
  assert.deepEqual(positions.map(row => Object.values(row as object)), PRESETS);
  assert.equal(table(file, 'org_members'), '[]', 'nobody is given a position');
  assert.equal(table(file, 'org_departments'), '[]');
}

describe('database version 10 (the organization)', { skip }, () => {
  it('a new database has the five preset positions, nobody assigned and nothing enforced', async t => {
    const from = Date.now();
    const kernel = await startKernel(t);
    const to = Date.now();
    await stopped(kernel);
    assertJustUpgraded(dbPath(kernel.home), from, to);
    assert.deepEqual(backups(kernel.home), []);
  });

  it('a version 9 database is backed up and upgraded with its data; the user\'s edits survive every later start', async t => {
    const first = await startKernel(t);
    const created = await first.api<any>('POST /api/sessions', { body: { title: '九版会话', workspacePath: first.workspace } });
    assert.equal(created.status, 201);
    await stopped(first);
    const file = dbPath(first.home);
    const latest = userVersionOf(file);
    write(file, ...[...ORG_TABLES, ...SCHEDULE_TABLES].map(name => `DROP TABLE ${name}`), 'DELETE FROM schema_migrations WHERE version >= 10', 'PRAGMA user_version = 9');
    const kept = ['sessions', 'messages', 'world_profile', 'world_ledger', 'member_profiles', 'local_projects'];
    const before = kept.map(name => table(file, name));
    assert.ok(before[0].includes('九版会话'));

    const from = Date.now();
    const second = await restart(t, first);
    const to = Date.now();
    await stopped(second);
    assert.equal(userVersionOf(file), latest);
    assertJustUpgraded(file, from, to);
    assert.deepEqual(kept.map(name => table(file, name)), before, 'older rows unchanged');
    assert.deepEqual(backups(first.home), ['history.db.schema-v9.bak']);
    const backup = `${file}.schema-v9.bak`;
    assert.ok(existsSync(backup));
    assert.equal(userVersionOf(backup), 9);
    assert.ok(!schemaOf(backup).some(row => row.includes('org_')), 'the backup is the version 9 file');
    assert.deepEqual(kept.map(name => table(backup, name)), before);

    write(
      file,
      "DELETE FROM org_positions WHERE id = 'pos.director'",
      "UPDATE org_positions SET name = '组长' WHERE id = 'pos.manager'",
      "INSERT INTO org_members (agent_id, position_id, created_at, updated_at) VALUES ('codex', 'pos.staff', 1, 1)",
      'UPDATE org_settings SET revision = 2',
    );
    const edited = organization(file);
    const third = await restart(t, first);
    await stopped(third);
    assert.deepEqual(organization(file), edited, 'a start with nothing to upgrade changes nothing');
    // Even with the step run again on top of the user's data.
    write(file, 'DELETE FROM schema_migrations WHERE version >= 10', 'PRAGMA user_version = 9');
    const fourth = await restart(t, first);
    await stopped(fourth);
    assert.equal(userVersionOf(file), latest);
    assert.deepEqual(organization(file), edited, 'the step is re-entrant and brings no deleted preset back');
  });
});
