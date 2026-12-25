import assert from 'node:assert/strict';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { describe, it } from 'node:test';
import { repoRoot } from '../src/contract.js';
import { kernelFeatures, startKernel, type Kernel } from '../src/kernel.js';
import { dbPath, LATEST_SCHEMA_VERSION, objectName, ORG_TABLES, SCHEDULE_TABLES, schemaOf, userVersionOf, V7_OBJECTS, WORLD_V9_OBJECTS } from '../src/world-db.js';

// Schema version 9 (the world layout tables, quarantine, and ledger/equipment rebuild): checks
// that a fresh database lands on version 9 with all new objects and columns, that a realistic
// version 8 user database upgrades cleanly through the running kernel keeping every coin, item,
// equipment slot, profile, ledger rule, and sequence counter, and that restarting runs nothing again.
const features = kernelFeatures();
const skip = features.includes('world') ? false : 'AO_KERNEL_FEATURES does not list world';

const dataDir = (home: string) => path.join(home, '.agenthub');
const dbFile = dbPath;

function read<T>(file: string, query: (db: DatabaseSync) => T): T {
  const db = new DatabaseSync(file, { readOnly: true });
  try { return query(db); } finally { db.close(); }
}

const plain = <T = Record<string, unknown>>(rows: unknown[]): T[] =>
  rows.map(row => JSON.parse(JSON.stringify(row, (_, v) => (typeof v === 'bigint' ? Number(v) : v)))) as T[];

const backups = (home: string) => readdirSync(dataDir(home)).filter(f => /^history\.db\.schema-v\d+\.bak$/.test(f)).sort();

async function stopped(kernel: Kernel): Promise<void> {
  const code = await kernel.stop();
  if (process.platform !== 'win32') assert.equal(code, 0, kernel.output());
}

const restart = (t: Parameters<typeof startKernel>[0], kernel: Kernel) =>
  startKernel(t, { reuse: { root: kernel.root, home: kernel.home, workspace: kernel.workspace } });

const BASE_TS = 1_700_000_000_000;

const SAMPLE_SALARIES = [
  { id: 1, agent: 'codex', runId: 'run_a', taskId: 't1', sessionId: 's1', taskTitle: '登录页', baseTier: 3, reworkCount: 0, finalTier: 3 },
  { id: 2, agent: 'codex', runId: 'run_a', taskId: 't2', sessionId: 's1', taskTitle: '注册页', baseTier: 3, reworkCount: 1, finalTier: 2 },
  { id: 3, agent: 'claude', runId: 'run_a', taskId: 't3', sessionId: 's1', taskTitle: '文档', baseTier: 1, reworkCount: 0, finalTier: 1 },
  { id: 4, agent: 'codex', runId: 'run_b', taskId: 't1', sessionId: 's2', taskTitle: '接口', baseTier: 3, reworkCount: 0, finalTier: 3 },
  { id: 5, agent: 'claude', runId: 'run_b', taskId: 't2', sessionId: 's2', taskTitle: '测试', baseTier: 2, reworkCount: 0, finalTier: 2 },
  { id: 6, agent: 'gemini', runId: 'run_b', taskId: 't3', sessionId: 's2', taskTitle: '样式', baseTier: 3, reworkCount: 2, finalTier: 1 },
  { id: 7, agent: 'codex', runId: 'run_c', taskId: 't1', sessionId: 's3', taskTitle: '缓存', baseTier: 3, reworkCount: 0, finalTier: 3 },
  { id: 8, agent: 'claude', runId: 'run_c', taskId: 't2', sessionId: 's3', taskTitle: '日志', baseTier: 3, reworkCount: 0, finalTier: 3 },
  { id: 9, agent: 'agent.x:y@z-1', runId: 'run_c', taskId: 't3', sessionId: null, taskTitle: null, baseTier: 2, reworkCount: 0, finalTier: 2 },
  { id: 10, agent: 'codex', runId: 'run_d', taskId: 't1', sessionId: 's4', taskTitle: `改 'A' 与 "B"`, baseTier: 3, reworkCount: 0, finalTier: 3 },
  { id: 11, agent: 'gemini', runId: 'run_d', taskId: 't2', sessionId: 's4', taskTitle: '迁移', baseTier: 3, reworkCount: 0, finalTier: 3 },
  { id: 12, agent: 'claude', runId: 'run_d', taskId: 't3', sessionId: 's4', taskTitle: '复核', baseTier: 3, reworkCount: 1, finalTier: 2 },
] as const;

const SAMPLE_PURCHASES = [
  { id: 13, requestId: 'req-old-0001', agent: 'codex', itemId: 'apparel.top.hoodie-blue', gross: 200, ownedId: 'own_0000000000000001', owner: 'member:codex' },
  { id: 14, requestId: 'req-old-0002', agent: 'codex', itemId: 'apparel.head.cap-blue', gross: 120, ownedId: 'own_0000000000000002', owner: 'member:codex' },
  { id: 15, requestId: 'req-old-0003', agent: 'claude', itemId: 'apparel.face.glasses-round', gross: 220, ownedId: 'own_0000000000000003', owner: 'member:claude' },
  { id: 16, requestId: 'req-old-0004', agent: null, itemId: 'furniture.books', gross: 100, ownedId: 'own_0000000000000004', owner: 'treasury' },
  { id: 17, requestId: 'req-old-0005', agent: null, itemId: 'furniture.books', gross: 100, ownedId: 'own_0000000000000005', owner: 'treasury' },
  { id: 18, requestId: 'req-old-0006', agent: 'gemini', itemId: 'apparel.desk.duck-yellow', gross: 70, ownedId: 'own_0000000000000006', owner: 'member:gemini' },
  { id: 19, requestId: 'req-old-0007', agent: 'agent.x:y@z-1', itemId: 'apparel.top.shirt-red', gross: 120, ownedId: 'own_0000000000000007', owner: 'member:agent.x:y@z-1' },
] as const;

const SAMPLE_EQUIPMENT = [
  { agentId: 'codex', slot: 'top', ownedId: 'own_0000000000000001', idx: 1 },
  { agentId: 'codex', slot: 'head', ownedId: 'own_0000000000000002', idx: 2 },
  { agentId: 'claude', slot: 'face', ownedId: 'own_0000000000000003', idx: 3 },
  { agentId: 'gemini', slot: 'desk', ownedId: 'own_0000000000000006', idx: 4 },
] as const;

function downgradeToV8AndSeed(file: string): void {
  const db = new DatabaseSync(file);
  try {
    db.exec('PRAGMA foreign_keys = OFF;');
    for (const table of [
      'world_placements',
      'world_decor_choice',
      'world_milestones',
      'world_layout_meta',
      'world_quarantine',
      'member_equipment',
      'world_owned_items',
      'world_ledger',
      'member_profiles',
      ...ORG_TABLES,
      ...SCHEDULE_TABLES,
    ]) {
      db.exec(`DROP TABLE ${table};`);
    }
    db.exec("DELETE FROM sqlite_sequence WHERE name = 'world_ledger';");
    db.exec(readFileSync(path.join(repoRoot, 'crates', 'kernel', 'sql', '007_world.sql'), 'utf8'));
    db.exec('DELETE FROM schema_migrations WHERE version >= 9;');
    db.exec('PRAGMA user_version = 8;');

    const ledgerSql = (db.prepare("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'world_ledger'").get() as { sql: string }).sql;
    assert.ok(ledgerSql.includes("kind IN ('salary', 'purchase')"), ledgerSql);
    assert.ok(!ledgerSql.includes('pay_multiplier_pct'), ledgerSql);

    db.exec('PRAGMA foreign_keys = ON;');
    const insSalary = db.prepare(
      `INSERT INTO world_ledger (id, entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, session_id, task_title, base_tier, rework_count, final_tier, created_at)
       VALUES (?, ?, 'salary', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
    );
    for (const s of SAMPLE_SALARIES) {
      const gross = 100 * s.finalTier;
      const treasury = Math.floor((gross * 10) / 100);
      const member = gross - treasury;
      insSalary.run(s.id, `salary:${s.runId}:${s.taskId}`, s.agent, gross, member, treasury, s.runId, s.taskId, s.sessionId, s.taskTitle, s.baseTier, s.reworkCount, s.finalTier, BASE_TS + s.id);
    }

    const insPurchase = db.prepare(
      `INSERT INTO world_ledger (id, entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at)
       VALUES (?, ?, 'purchase', ?, ?, ?, ?, ?, ?, ?)`,
    );
    const insOwned = db.prepare(
      'INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at) VALUES (?, ?, ?, ?, ?)',
    );
    for (const p of SAMPLE_PURCHASES) {
      const memberDelta = p.agent ? -p.gross : 0;
      const treasuryDelta = p.agent ? 0 : -p.gross;
      const reqJson = p.agent
        ? `{"itemId":"${p.itemId}","payer":{"kind":"member","agentId":"${p.agent}"}}`
        : `{"itemId":"${p.itemId}","payer":{"kind":"treasury"}}`;
      insPurchase.run(p.id, `purchase:${p.requestId}`, p.agent, p.gross, memberDelta, treasuryDelta, p.itemId, reqJson, BASE_TS + p.id);
      insOwned.run(p.ownedId, p.itemId, p.owner, p.id, BASE_TS + p.id);
    }

    const insEquip = db.prepare('INSERT INTO member_equipment (agent_id, slot, owned_id, equipped_at) VALUES (?, ?, ?, ?)');
    for (const e of SAMPLE_EQUIPMENT) {
      insEquip.run(e.agentId, e.slot, e.ownedId, BASE_TS + e.idx);
    }

    db.prepare(
      `INSERT INTO member_profiles (agent_id, display_name, tone_preset, catchphrase, revision, created_at, updated_at)
       VALUES ('codex', '老码', 'warm', '收到👌', 1, ?, ?)`,
    ).run(BASE_TS + 1, BASE_TS + 1);
    db.prepare(
      `INSERT INTO member_profiles (agent_id, character_key, revision, created_at, updated_at)
       VALUES ('claude', 'character.female-b', 1, ?, ?)`,
    ).run(BASE_TS + 2, BASE_TS + 2);
    db.exec("UPDATE world_profile SET display_name = '星星办公室' WHERE id = 1;");
    db.exec("UPDATE sqlite_sequence SET seq = 1000 WHERE name = 'world_ledger';");
  } finally {
    db.close();
  }
}

describe('database version 9 (world layout and ledger rebuild)', { skip }, () => {
  it('B1: a fresh database lands on version 9 with all new objects, columns and empty meta/quarantine tables', async t => {
    const kernel = await startKernel(t);
    await stopped(kernel);
    const file = dbFile(kernel.home);
    const latest = userVersionOf(file);
    assert.ok(latest >= LATEST_SCHEMA_VERSION, `user_version ${latest} >= ${LATEST_SCHEMA_VERSION}`);
    const steps = read(file, db => plain<{ version: number; name: string }>(db.prepare('SELECT version, name FROM schema_migrations ORDER BY version').all()));
    assert.equal(steps.length, latest, 'schema_migrations records every version from 1 to latest');
    steps.forEach((step, idx) => {
      assert.equal(step.version, idx + 1, `migration version at index ${idx} is contiguous`);
    });
    const step9 = steps.find(s => s.version === 9);
    assert.deepEqual([step9?.version, step9?.name], [9, 'world_layout_and_ledger_rebuild']);
    const objects = schemaOf(file).map(objectName);
    for (const obj of WORLD_V9_OBJECTS) assert.ok(objects.includes(obj), obj);

    const ledgerSql = read(file, db => (db.prepare("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'world_ledger'").get() as { sql: string }).sql);
    for (const token of ["'bonus'", "'reward'", 'pay_multiplier_pct', 'milestone_id']) assert.ok(ledgerSql.includes(token), token);
    const equipSql = read(file, db => (db.prepare("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'member_equipment'").get() as { sql: string }).sql);
    assert.ok(equipSql.includes("'deskset'"), equipSql);

    const profileCols = read(file, db => plain<{ name: string }>(db.prepare('PRAGMA table_info(member_profiles)').all()).map(c => c.name));
    assert.ok(profileCols.includes('habit'), 'habit column');
    assert.ok(profileCols.includes('pinned_badge'), 'pinned_badge column');

    const metaCount = read(file, db => (db.prepare('SELECT count(*) AS n FROM world_layout_meta').get() as { n: number }).n);
    const quarantineCount = read(file, db => (db.prepare('SELECT count(*) AS n FROM world_quarantine').get() as { n: number }).n);
    assert.equal(metaCount, 0);
    assert.equal(quarantineCount, 0);
    assert.deepEqual(backups(kernel.home), []);
  });

  it('B2 & B3: a version 8 user database upgrades through the kernel preserving all data, rules and sequence, and restarting is a no-op', async t => {
    const first = await startKernel(t);
    await stopped(first);
    const file = dbFile(first.home);
    downgradeToV8AndSeed(file);

    const second = await restart(t, first);
    // The start-up check finds the milestones of the twelve old deliveries and pays them once.
    const backfilled = [['delivery-1', 200], ['delivery-10', 400], ['tier3-clean-1', 300]] as const;
    const expectedBalances = { treasury: 80 + 900, members: { codex: 940, claude: 500, gemini: 290, 'agent.x:y@z-1': 60 } };

    const world = await second.api<any>('GET /api/world');
    assert.equal(world.status, 200, JSON.stringify(world.body));
    assert.deepEqual(world.body.balances, expectedBalances);
    assert.deepEqual(
      world.body.inventory.map((i: any) => ({ id: i.id, itemId: i.itemId, owner: i.owner, ledgerId: i.ledgerId, acquiredAt: i.acquiredAt })),
      SAMPLE_PURCHASES.map(p => ({ id: p.ownedId, itemId: p.itemId, owner: p.owner, ledgerId: p.id, acquiredAt: BASE_TS + p.id })),
    );
    const memberById = new Map<string, any>(world.body.members.map((m: any) => [m.agentId, m]));
    assert.deepEqual(
      Object.fromEntries(Object.entries(memberById.get('codex').equipment).map(([k, v]: [string, any]) => [k, v.ownedId])),
      { top: 'own_0000000000000001', head: 'own_0000000000000002' },
    );
    assert.deepEqual(
      Object.fromEntries(Object.entries(memberById.get('claude').equipment).map(([k, v]: [string, any]) => [k, v.ownedId])),
      { face: 'own_0000000000000003' },
    );
    assert.deepEqual(
      Object.fromEntries(Object.entries(memberById.get('gemini').equipment).map(([k, v]: [string, any]) => [k, v.ownedId])),
      { desk: 'own_0000000000000006' },
    );

    const ledgerRes = await second.api<any>('GET /api/world/ledger', { query: { limit: '200' } });
    assert.equal(ledgerRes.status, 200, JSON.stringify(ledgerRes.body));
    const bonuses = (ledgerRes.body.entries as any[]).filter(e => e.kind === 'bonus').reverse();
    assert.deepEqual(bonuses.map(e => [e.id, e.bonus.milestoneId, e.gross]), backfilled.map(([id, coins], i) => [1001 + i, id, coins]));
    const company = world.body.milestones.filter((m: any) => m.agentId === null && !m.id.startsWith('team-'));
    assert.deepEqual(company.map((m: any) => [m.id, m.backfilled, m.bonus]).sort(), [...backfilled.map(([id, coins]) => [id, true, coins]), ['first-purchase', true, 0]].sort());
    assert.equal(world.body.memberStats.codex.deliveries, SAMPLE_SALARIES.filter(s => s.agent === 'codex').length);
    const entries = (ledgerRes.body.entries as any[]).filter(e => e.kind !== 'bonus');
    assert.equal(entries.length, 19);
    assert.deepEqual(entries.map(e => e.id), Array.from({ length: 19 }, (_, i) => 19 - i));
    const byId = new Map<number, any>(entries.map(e => [e.id, e]));
    for (const s of SAMPLE_SALARIES) {
      const gross = 100 * s.finalTier;
      const treasury = Math.floor((gross * 10) / 100);
      const e = byId.get(s.id);
      assert.deepEqual(
        { kind: e.kind, agentId: e.agentId, gross: e.gross, memberDelta: e.memberDelta, treasuryDelta: e.treasuryDelta, salary: { runId: e.salary.runId, taskId: e.salary.taskId, baseTier: e.salary.baseTier, reworkCount: e.salary.reworkCount, finalTier: e.salary.finalTier } },
        { kind: 'salary', agentId: s.agent, gross, memberDelta: gross - treasury, treasuryDelta: treasury, salary: { runId: s.runId, taskId: s.taskId, baseTier: s.baseTier, reworkCount: s.reworkCount, finalTier: s.finalTier } },
        `salary ${s.id}`,
      );
    }
    for (const p of SAMPLE_PURCHASES) {
      const e = byId.get(p.id);
      assert.deepEqual(
        { kind: e.kind, agentId: e.agentId, gross: e.gross, memberDelta: e.memberDelta, treasuryDelta: e.treasuryDelta, purchase: { itemId: e.purchase.itemId, ownedId: e.purchase.ownedId, requestId: e.purchase.requestId } },
        { kind: 'purchase', agentId: p.agent, gross: p.gross, memberDelta: p.agent ? -p.gross : 0, treasuryDelta: p.agent ? 0 : -p.gross, purchase: { itemId: p.itemId, ownedId: p.ownedId, requestId: p.requestId } },
        `purchase ${p.id}`,
      );
    }

    // 4. Exactly-once purchase retry
    const dup = await second.api<any>('POST /api/world/purchases', {
      body: { itemId: 'apparel.top.hoodie-blue', payer: { kind: 'member', agentId: 'codex' }, requestId: 'req-old-0001' },
    });
    assert.equal(dup.status, 200, JSON.stringify(dup.body));
    assert.equal(dup.body.duplicate, true);
    assert.equal(dup.body.entry.id, 13);
    assert.deepEqual((await second.api<any>('GET /api/world')).body.balances, expectedBalances);

    // 5. Overdraft refused
    const over = await second.api<any>('POST /api/world/purchases', {
      body: { itemId: 'apparel.head.cap-blue', payer: { kind: 'member', agentId: 'agent.x:y@z-1' }, requestId: 'req-over-0001' },
    });
    assert.equal(over.status, 409, JSON.stringify(over.body));
    assert.equal(over.body.code, 'INSUFFICIENT_FUNDS');
    assert.deepEqual((await second.api<any>('GET /api/world')).body.balances, expectedBalances);

    // 6. Sequence preserved: after the three bonuses (1001 to 1003) a new purchase gets id 1004
    const freshBuy = await second.api<any>('POST /api/world/purchases', {
      body: { itemId: 'apparel.desk.duck-yellow', payer: { kind: 'member', agentId: 'codex' }, requestId: 'req-new-0001' },
    });
    assert.equal(freshBuy.status, 200, JSON.stringify(freshBuy.body));
    assert.equal(freshBuy.body.entry.id, 1004);

    // 7. Stop and verify raw SQLite state
    await stopped(second);
    const oldLedgerRows = read(file, db => plain<any>(db.prepare('SELECT * FROM world_ledger WHERE id <= 19 ORDER BY id').all()));
    assert.equal(oldLedgerRows.length, 19);
    for (const s of SAMPLE_SALARIES) {
      const gross = 100 * s.finalTier;
      const treasury = Math.floor((gross * 10) / 100);
      const r = oldLedgerRows[s.id - 1];
      assert.deepEqual(r, {
        id: s.id,
        entry_key: `salary:${s.runId}:${s.taskId}`,
        kind: 'salary',
        agent_id: s.agent,
        gross,
        member_delta: gross - treasury,
        treasury_delta: treasury,
        run_id: s.runId,
        task_id: s.taskId,
        session_id: s.sessionId,
        task_title: s.taskTitle,
        base_tier: s.baseTier,
        rework_count: s.reworkCount,
        final_tier: s.finalTier,
        item_id: null,
        request_json: null,
        created_at: BASE_TS + s.id,
        pay_multiplier_pct: 100,
        treasury_pct: 10,
        milestone_id: null,
      });
    }
    for (const p of SAMPLE_PURCHASES) {
      const r = oldLedgerRows[p.id - 1];
      const reqJson = p.agent
        ? `{"itemId":"${p.itemId}","payer":{"kind":"member","agentId":"${p.agent}"}}`
        : `{"itemId":"${p.itemId}","payer":{"kind":"treasury"}}`;
      assert.deepEqual(r, {
        id: p.id,
        entry_key: `purchase:${p.requestId}`,
        kind: 'purchase',
        agent_id: p.agent,
        gross: p.gross,
        member_delta: p.agent ? -p.gross : 0,
        treasury_delta: p.agent ? 0 : -p.gross,
        run_id: null,
        task_id: null,
        session_id: null,
        task_title: null,
        base_tier: null,
        rework_count: null,
        final_tier: null,
        item_id: p.itemId,
        request_json: reqJson,
        created_at: BASE_TS + p.id,
        pay_multiplier_pct: 100,
        treasury_pct: null,
        milestone_id: null,
      });
    }

    assert.equal(read(file, db => (db.prepare('SELECT count(*) AS n FROM world_quarantine').get() as { n: number }).n), 0);
    assert.deepEqual(
      read(file, db => plain(db.prepare('SELECT id, item_id, owner, ledger_id, acquired_at FROM world_owned_items WHERE ledger_id <= 19 ORDER BY ledger_id').all())),
      SAMPLE_PURCHASES.map(p => ({ id: p.ownedId, item_id: p.itemId, owner: p.owner, ledger_id: p.id, acquired_at: BASE_TS + p.id })),
    );
    assert.deepEqual(
      read(file, db => plain(db.prepare('SELECT agent_id, slot, owned_id, equipped_at FROM member_equipment ORDER BY agent_id, slot').all())),
      [...SAMPLE_EQUIPMENT]
        .sort((a, b) => (a.agentId === b.agentId ? a.slot.localeCompare(b.slot) : a.agentId.localeCompare(b.agentId)))
        .map(e => ({ agent_id: e.agentId, slot: e.slot, owned_id: e.ownedId, equipped_at: BASE_TS + e.idx })),
    );
    assert.deepEqual(
      read(file, db => plain(db.prepare('SELECT agent_id, display_name, character_key, tone_preset, tone_text, catchphrase, revision, created_at, updated_at, habit, pinned_badge FROM member_profiles ORDER BY agent_id').all())),
      [
        { agent_id: 'claude', display_name: null, character_key: 'character.female-b', tone_preset: 'default', tone_text: '', catchphrase: '', revision: 1, created_at: BASE_TS + 2, updated_at: BASE_TS + 2, habit: '', pinned_badge: null },
        { agent_id: 'codex', display_name: '老码', character_key: null, tone_preset: 'warm', tone_text: '', catchphrase: '收到👌', revision: 1, created_at: BASE_TS + 1, updated_at: BASE_TS + 1, habit: '', pinned_badge: null },
      ],
    );

    const bak = path.join(dataDir(first.home), 'history.db.schema-v8.bak');
    assert.ok(existsSync(bak), 'history.db.schema-v8.bak exists');
    assert.equal(userVersionOf(bak), 8);
    assert.equal(read(bak, db => (db.prepare('SELECT count(*) AS n FROM world_ledger').get() as { n: number }).n), 19);

    const fresh = await startKernel(t);
    await stopped(fresh);
    const worldObjectSet = new Set([...V7_OBJECTS, ...WORLD_V9_OBJECTS]);
    const worldSchema = (f: string) => schemaOf(f).filter(row => worldObjectSet.has(objectName(row)));
    assert.deepEqual(worldSchema(file), worldSchema(dbFile(fresh.home)));

    // B3: restarting runs no migration step again
    const beforeB3 = {
      steps: read(file, db => plain(db.prepare('SELECT version, name, applied_at FROM schema_migrations ORDER BY version').all())),
      schema: schemaOf(file),
      backups: backups(first.home),
    };
    const third = await restart(t, first);
    await stopped(third);
    assert.deepEqual(
      {
        steps: read(file, db => plain(db.prepare('SELECT version, name, applied_at FROM schema_migrations ORDER BY version').all())),
        schema: schemaOf(file),
        backups: backups(first.home),
      },
      beforeB3,
    );
  });
});
