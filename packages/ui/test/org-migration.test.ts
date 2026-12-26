// The organization the kernel's version 10 step creates (crates/kernel/sql/010_org*.sql) against
// the shared types and the UI's fixture: the same five positions, limits and names on both sides.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { DatabaseSync } from 'node:sqlite';
import test from 'node:test';
import { ORG_BADGES, ORG_DIAGNOSTIC_SEVERITY, ORG_LIMITS, ORG_MCP_TOOLS, ORG_NEW_POSITION_GRANTS, ORG_PRESET_POSITION_IDS, ORG_USER_NODE } from '@agent-office/shared/org';
import { ORG_ENFORCEABLE } from '../src/org/api.ts';
import { FIXTURE_ORG_PRESETS, createFixtureOrgSnapshot } from '../src/org/fixture.ts';

const kernel = (file: string) => readFileSync(new URL(`../../../crates/kernel/${file}`, import.meta.url), 'utf8');
const NOW = 1_700_000_000_000;

function presetRows(): Record<string, unknown>[] {
  const db = new DatabaseSync(':memory:');
  try {
    db.exec(kernel('sql/010_org.sql'));
    db.prepare(kernel('sql/010_org_presets.sql')).run(NOW);
    return db.prepare('SELECT * FROM org_positions ORDER BY sort_order').all() as Record<string, unknown>[];
  } finally {
    db.close();
  }
}

test('the migration adds the positions the fixture shows after an upgrade', () => {
  const rows = presetRows().map((r, i) => ({
    id: r.id,
    name: r.name,
    rank: r.rank,
    badge: r.badge,
    grants: JSON.parse(String(r.grants_json)),
    duties: JSON.parse(String(r.duties_json)),
    payMultiplierPct: r.pay_multiplier_pct,
    sortOrder: r.sort_order,
    isPreset: r.is_preset === 1,
    badgeShape: i,
    createdAt: r.created_at,
    updatedAt: r.updated_at,
  }));
  assert.deepEqual(rows, createFixtureOrgSnapshot({ now: NOW }).positions);
  assert.deepEqual(rows.map((r) => r.id), [...ORG_PRESET_POSITION_IDS]);
  assert.deepEqual(rows.at(-1)?.grants, ORG_NEW_POSITION_GRANTS, 'a new position starts like the preset staff');
});

test('the kernel checks the shared limits', () => {
  const model = kernel('src/org/model.rs');
  const range = (name: string) => {
    const found = new RegExp(`^pub const ${name}: \\((?:i64, i64|usize, usize)\\) = \\((\\d+), (\\d+)\\);$`, 'm').exec(model);
    assert.ok(found, name);
    return { min: Number(found[1]), max: Number(found[2]) };
  };
  const max = (name: string) => {
    const found = new RegExp(`^pub const ${name}: usize = ([\\d_]+);$`, 'm').exec(model);
    assert.ok(found, name);
    return Number(found[1].replaceAll('_', ''));
  };
  const L = ORG_LIMITS;
  const bounds = ({ min, max }: { min: number; max: number }) => ({ min, max });
  assert.deepEqual(range('POSITION_NAME'), bounds(L.positionName));
  assert.deepEqual(range('DEPARTMENT_NAME'), bounds(L.departmentName));
  assert.deepEqual(range('RANK'), bounds(L.rank));
  assert.deepEqual(range('PAY_MULTIPLIER_PCT'), bounds(L.payMultiplierPct));
  assert.deepEqual(range('DUTY_SUMMARY'), bounds(L.dutySummary));
  assert.deepEqual(range('DUTY_ITEM'), bounds(L.dutyItems));
  assert.deepEqual(range('DUTY_TAG'), bounds(L.dutyTags));
  assert.deepEqual(range('PERSONAL_DUTY'), bounds(L.personalDuty));
  assert.deepEqual(range('WRITE_SCOPE'), bounds(L.writeScope));
  assert.deepEqual(range('TIME_LIMIT_SECS'), bounds(L.timeLimitSecs));
  assert.deepEqual(range('MAX_TASKS_PER_RUN'), bounds(L.maxTasksPerRun));
  assert.deepEqual(range('MAX_ATTEMPTS'), bounds(L.maxAttempts));
  assert.deepEqual(range('POSITIONS'), bounds(L.positions));
  assert.equal(max('DEPARTMENTS_MAX'), L.departments.max);
  assert.equal(max('MEMBERS_MAX'), L.members.max);
  assert.equal(max('DUTY_ITEMS_MAX'), L.dutyItems.maxCount);
  assert.equal(max('DUTY_TAGS_MAX'), L.dutyTags.maxCount);
  assert.equal(max('WRITE_SCOPES_MAX'), L.writeScope.maxCount);
  assert.deepEqual(range('SKILL_KEY'), bounds(L.skills));
  assert.deepEqual(range('MCP_TOOL'), bounds(L.mcpTools));
  assert.equal(max('SKILLS_MAX'), L.skills.maxCount);
  assert.equal(max('MCP_TOOLS_MAX'), L.mcpTools.maxCount);
  assert.equal(max('EXPORT_BYTES'), L.exportBytes);
  const strings = (name: string) => {
    const found = new RegExp(`^pub const ${name}: [^=]+ = \\[?([^\\]]*?)\\]?;$`, 'ms').exec(model);
    assert.ok(found, name);
    return [...found[1].matchAll(/"([^"]+)"/g)].map((m) => m[1]);
  };
  assert.deepEqual(strings('BADGES'), [...ORG_BADGES]);
  assert.deepEqual(strings('PRESET_IDS'), [...ORG_PRESET_POSITION_IDS]);
  assert.deepEqual(strings('USER_NODE'), [ORG_USER_NODE]);
});

test('the kernel serves the templates of the fixture', () => {
  assert.deepEqual(JSON.parse(kernel('assets/org-presets.json')), FIXTURE_ORG_PRESETS);
});

test('the tools a position can name are the tools the kernel has', () => {
  const list = /const ACTIONS: [^=]+ = \[([\s\S]*?)\n\];/.exec(kernel('src/orchestrator/plugins.rs'));
  assert.ok(list);
  assert.deepEqual([...list[1].matchAll(/\("([a-z_]+)", /g)].map((m) => m[1]), [...ORG_MCP_TOOLS]);
  assert.match(kernel('src/orchestrator/plugins.rs'), /format!\("skill:\{\}:\{\}", skill\.source, skill\.id\)/, 'orgSkillKey');
});

test('the kernel knows the shared findings, in their order and with their severity', () => {
  const list = /^pub const SEVERITY: [^=]+ = \[([^\]]*)\];$/m.exec(kernel('src/org/diagnose.rs'));
  assert.ok(list);
  assert.deepEqual([...list[1].matchAll(/\("([A-Z_]+)", "([a-z]+)"\)/g)].map((m) => [m[1], m[2]]), Object.entries(ORG_DIAGNOSTIC_SEVERITY));
});

test('the page offers the switch exactly when the kernel applies positions', () => {
  const found = /^pub const ENFORCEABLE: bool = (true|false);$/m.exec(kernel('src/org/routes.rs'));
  assert.ok(found);
  assert.equal(ORG_ENFORCEABLE, found[1] === 'true');
});
