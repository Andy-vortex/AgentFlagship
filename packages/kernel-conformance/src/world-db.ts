import { mkdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { repoRoot } from './contract.js';

// Reading a kernel's history.db from the outside (node:sqlite, read-only) for the database tests:
// cross-kernel-db.test.ts, world-migration.test.ts, world-profile.test.ts. Open the file only while
// no kernel runs on it.

/** `<home>/.agenthub/history.db`. */
export function dbPath(home: string): string {
  return path.join(home, '.agenthub', 'history.db');
}

/** PRAGMA user_version of a database file. */
export function userVersionOf(file: string): number {
  const db = new DatabaseSync(file, { readOnly: true });
  try { return Number((db.prepare('PRAGMA user_version').get() as { user_version: number }).user_version); } finally { db.close(); }
}

/** PRAGMA user_version of the database in `home`. */
export function userVersion(home: string): number {
  return userVersionOf(dbPath(home));
}

/**
 * The schema as sqlite_master lists it (`type | name | tbl_name | sql`), with whitespace runs in the
 * SQL folded. The planner's statistics tables (sqlite_stat1/2/3/4, written by PRAGMA optimize) are
 * left out: which of them exist depends on how SQLite was compiled, and builds without one ignore it.
 */
export function schemaOf(file: string): string[] {
  const db = new DatabaseSync(file, { readOnly: true });
  try {
    return (db.prepare("SELECT type, name, tbl_name, sql FROM sqlite_master WHERE name NOT GLOB 'sqlite_stat*' ORDER BY type, name").all() as { type: string; name: string; tbl_name: string; sql: string | null }[])
      .map(r => [r.type, r.name, r.tbl_name, (r.sql ?? '').replace(/\s+/g, ' ').trim()].join(' | '));
  } finally { db.close(); }
}

/** schemaOf() of the database in `home`. */
export function schema(home: string): string[] {
  return schemaOf(dbPath(home));
}

/** `type | name` of a schema() row. */
export const objectName = (row: string) => row.split(' | ').slice(0, 2).join(' | ');

/** crates/kernel/src/db.rs LATEST_SCHEMA_VERSION. */
export const LATEST_SCHEMA_VERSION = 12;
/** The schema_migrations steps only the Rust kernel has (after the TypeScript kernel's six), as (version, name). */
export const RUST_ONLY_STEPS = [
  { version: 7, name: 'world_profiles_and_ledger' },
  { version: 8, name: 'local_folder_projects' },
  { version: 9, name: 'world_layout_and_ledger_rebuild' },
  { version: 10, name: 'organization' },
  { version: 11, name: 'local_folder_turns' },
  { version: 12, name: 'scheduled_tasks' },
];
/** Schema versions 8 and 11 (local folder projects, Rust kernel only): the objects they add, as `type | name` in schema() order. */
export const LOCAL_OBJECTS = [
  'index | sqlite_autoindex_local_projects_1',
  'index | sqlite_autoindex_local_projects_2',
  'index | sqlite_autoindex_local_size_consents_1',
  'index | sqlite_autoindex_local_sync_commits_1',
  'table | local_projects',
  'table | local_size_consents',
  'table | local_sync_commits',
];
/** The tables of LOCAL_OBJECTS. */
export const LOCAL_TABLES = LOCAL_OBJECTS.filter(o => o.startsWith('table | ')).map(o => o.slice('table | '.length));
/** Schema version 9 (world layout, milestones and quarantine, Rust kernel only): the objects it adds, as `type | name` in schema() order. */
export const WORLD_V9_OBJECTS = [
  'index | sqlite_autoindex_world_decor_choice_1',
  'index | sqlite_autoindex_world_decor_choice_2',
  'index | sqlite_autoindex_world_milestones_1',
  'index | sqlite_autoindex_world_placements_1',
  'table | world_decor_choice',
  'table | world_layout_meta',
  'table | world_milestones',
  'table | world_placements',
  'table | world_quarantine',
];
/** Schema version 10 (the organization, Rust kernel only): the objects it adds, as `type | name` in schema() order. */
export const ORG_OBJECTS = [
  'index | sqlite_autoindex_org_departments_1',
  'index | sqlite_autoindex_org_members_1',
  'index | sqlite_autoindex_org_positions_1',
  'table | org_departments',
  'table | org_members',
  'table | org_positions',
  'table | org_settings',
];
/** The organization's tables, in an order that drops a table before the one it refers to. */
export const ORG_TABLES = ['org_members', 'org_positions', 'org_departments', 'org_settings'];
/** What schema version 12 adds to the columns of the `messages` table, as sqlite_master shows it. */
const MESSAGE_COLUMNS = ', source_json TEXT, planning_open INTEGER NOT NULL DEFAULT 0';
/** Schema version 12 (scheduled tasks, Rust kernel only): what it adds, as `type | name` in schema() order, the two columns first. */
export const SCHEDULE_OBJECTS = [
  'columns | messages.source_json, messages.planning_open',
  'index | messages_planning_open',
  'index | schedule_runs_posted_slot',
  'index | schedules_session',
  'index | sqlite_autoindex_schedule_runs_1',
  'index | sqlite_autoindex_schedule_runs_2',
  'index | sqlite_autoindex_schedules_1',
  'table | schedule_runs',
  'table | schedules',
];
/** The tables of SCHEDULE_OBJECTS, in an order that drops a table before the one it refers to. */
export const SCHEDULE_TABLES = ['schedule_runs', 'schedules'];
/** The tables of WORLD_V9_OBJECTS. */
export const WORLD_V9_TABLES = WORLD_V9_OBJECTS.filter(o => o.startsWith('table | ')).map(o => o.slice('table | '.length));

/**
 * Schema versions 7 (the small world) and 8 (local folder projects) exist only in the Rust kernel;
 * the TypeScript kernel stayed at 6 before it was removed. V7_OBJECTS lists exactly the objects
 * version 7 adds, as `type | name` in the order schema() lists them.
 */
export const V7_OBJECTS = [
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
/** The tables of V7_OBJECTS, sqlite_sequence included. */
export const V7_TABLES = V7_OBJECTS.filter(o => o.startsWith('table | ')).map(o => o.slice('table | '.length));
/** The world tables, in an order that drops a table before the one it refers to. */
export const WORLD_TABLES = [
  'member_equipment',
  'member_profiles',
  'world_placements',
  'world_decor_choice',
  'world_owned_items',
  'world_balances',
  'world_ledger',
  'world_profile',
  'world_milestones',
  'world_layout_meta',
  'world_quarantine',
];

/**
 * schema() split into the TypeScript version 6 base objects (`base`), the version 7 objects (`v7`
 * and `added`), the version 8 and 11 local-folder object names (`local`), the version 9 world object
 * names (`world9`), the version 10 organization object names (`org`), and the version 12 scheduled
 * task object names (`schedule`). `messages` is in `base` without the two columns version 12 adds.
 */
export function splitV7(rows: string[]): { base: string[]; v7: string[]; added: string[]; local: string[]; world9: string[]; org: string[]; schedule: string[] } {
  const v7 = rows.filter(row => V7_OBJECTS.includes(objectName(row)));
  const local = rows.filter(row => LOCAL_OBJECTS.includes(objectName(row))).map(objectName);
  const world9 = rows.filter(row => WORLD_V9_OBJECTS.includes(objectName(row))).map(objectName);
  const org = rows.filter(row => ORG_OBJECTS.includes(objectName(row))).map(objectName);
  const schedule = rows.filter(row => SCHEDULE_OBJECTS.includes(objectName(row))).map(objectName);
  const grown = (row: string) => objectName(row) === 'table | messages' && row.includes(MESSAGE_COLUMNS);
  if (rows.some(grown)) schedule.unshift(SCHEDULE_OBJECTS[0]);
  const base = rows.map(row => grown(row) ? row.replace(MESSAGE_COLUMNS, '') : row).filter(
    row => !V7_OBJECTS.includes(objectName(row)) && !LOCAL_OBJECTS.includes(objectName(row)) && !WORLD_V9_OBJECTS.includes(objectName(row)) && !ORG_OBJECTS.includes(objectName(row)) && !SCHEDULE_OBJECTS.includes(objectName(row)),
  );
  return { base, v7, added: v7.map(objectName), local, world9, org, schedule };
}

/**
 * A database of version 4, the schema of release 1.2.0 (packages/desktop/test/history-v1.2.0.sql),
 * with one session `old` in `workspace` and its message `old-message`, put where a kernel started
 * with this home looks for its data. Call it before the kernel starts (StartOptions.prepare).
 */
export function seedVersion4(home: string, workspace: string): void {
  mkdirSync(path.join(home, '.agenthub'), { recursive: true });
  const db = new DatabaseSync(dbPath(home));
  try {
    db.exec(readFileSync(path.join(repoRoot, 'packages', 'desktop', 'test', 'history-v1.2.0.sql'), 'utf8'));
    db.prepare(`INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) VALUES ('old', '旧版会话', ?, 'claude', 1, 1)`).run(workspace);
    db.exec(`INSERT INTO messages (id, session_id, sender_id, type, content, timestamp) VALUES ('old-message', 'old', 'user', 'USER_TEXT', '旧版历史消息', 2)`);
  } finally { db.close(); }
}
