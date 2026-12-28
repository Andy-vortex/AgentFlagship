import assert from 'node:assert/strict';
import test from 'node:test';
import {
  ORG_DEPARTMENT_ID_PATTERN,
  ORG_DIAGNOSTIC_CODES,
  ORG_DIAGNOSTIC_SEVERITY,
  ORG_GRANT_INFO,
  ORG_LIMITS,
  ORG_POSITION_ID_PATTERN,
  ORG_PRESET_POSITION_IDS,
  ORG_ROUTES,
  ORG_TASK_ROLES,
  ORG_UNRESTRICTED_GRANTS,
  ORG_USER_NODE,
  orgEnforcementState,
  seatHint,
} from '../src/index.js';

test('S1: seatHint maps ranks 1-2 to exec, 3-4 to lead, and all other inputs to staff', () => {
  assert.equal(seatHint(1), 'exec');
  assert.equal(seatHint(2), 'exec');
  assert.equal(seatHint(3), 'lead');
  assert.equal(seatHint(4), 'lead');
  assert.equal(seatHint(5), 'staff');
  assert.equal(seatHint(9), 'staff');
  assert.equal(seatHint(null), 'staff');
  assert.equal(seatHint(undefined), 'staff');
  assert.equal(seatHint(0), 'staff');
  assert.equal(seatHint(10), 'staff');
  assert.equal(seatHint(2.5), 'staff');
  assert.equal(seatHint(Number.NaN), 'staff');
});

test('S2: ORG_GRANT_INFO lists P1..P15 in the exact key order of ORG_UNRESTRICTED_GRANTS, then the two lists absent there', () => {
  const keys = ORG_GRANT_INFO.map((item) => item.key);
  const codes = ORG_GRANT_INFO.map((item) => item.code);
  assert.deepEqual(keys, [...Object.keys(ORG_UNRESTRICTED_GRANTS), 'skills', 'mcpTools']);
  assert.deepEqual(codes, ['P1', 'P2', 'P3', 'P4', 'P5', 'P6', 'P7', 'P8', 'P9', 'P10', 'P11', 'P12', 'P13', 'P14', 'P15']);
  assert.equal(ORG_GRANT_INFO.length, 15);
  assert.equal(new Set(keys).size, 15);
  assert.equal(new Set(codes).size, 15);
});

test('S3: ORG_UNRESTRICTED_GRANTS enables every boolean, allows all roles, and sets no numeric/scope caps', () => {
  assert.equal(ORG_UNRESTRICTED_GRANTS.canSupervise, true);
  assert.equal(ORG_UNRESTRICTED_GRANTS.canReview, true);
  assert.equal(ORG_UNRESTRICTED_GRANTS.canWrite, true);
  assert.equal(ORG_UNRESTRICTED_GRANTS.autoDispatch, true);
  assert.equal(ORG_UNRESTRICTED_GRANTS.advisable, true);
  assert.equal(ORG_UNRESTRICTED_GRANTS.mentionable, true);
  assert.equal(ORG_UNRESTRICTED_GRANTS.mcpDispatchable, true);
  assert.equal(ORG_UNRESTRICTED_GRANTS.recoveryPickable, true);
  assert.deepEqual(ORG_UNRESTRICTED_GRANTS.roles, ORG_TASK_ROLES);
  assert.deepEqual(ORG_UNRESTRICTED_GRANTS.writeScope, []);
  assert.equal(ORG_UNRESTRICTED_GRANTS.timeLimitSecs, null);
  assert.equal(ORG_UNRESTRICTED_GRANTS.maxTasksPerRun, null);
  assert.equal(ORG_UNRESTRICTED_GRANTS.maxAttempts, null);
});

test('S4: ORG_ROUTES defines the eight organization endpoints with unique method+path under /api/org', () => {
  const entries = Object.values(ORG_ROUTES);
  assert.equal(entries.length, 8);
  assert.deepEqual(entries, [
    { method: 'GET', path: '/api/org' },
    { method: 'PUT', path: '/api/org' },
    { method: 'POST', path: '/api/org/check' },
    { method: 'GET', path: '/api/org/presets' },
    { method: 'GET', path: '/api/org/export' },
    { method: 'POST', path: '/api/org/import' },
    { method: 'POST', path: '/api/org/switch-off' },
    { method: 'GET', path: '/api/org/effective/{agentId}' },
  ]);
  const signatures = entries.map((r) => `${r.method} ${r.path}`);
  assert.equal(new Set(signatures).size, entries.length);
  for (const r of entries) {
    assert.ok(r.path.startsWith('/api/org'), `route path must start with /api/org: ${r.path}`);
  }
});

test('S5: ORG_DIAGNOSTIC_SEVERITY covers every ORG_DIAGNOSTIC_CODES entry with expected severity', () => {
  assert.deepEqual(Object.keys(ORG_DIAGNOSTIC_SEVERITY).sort(), [...ORG_DIAGNOSTIC_CODES].sort());
  const warnCodes = new Set(['NO_EXECUTOR_FOR_ROLE', 'SUBTREE_EMPTY', 'UNKNOWN_MEMBER', 'UNKNOWN_MCP_TOOL', 'MEMBER_OLD_ROWS']);
  for (const code of ORG_DIAGNOSTIC_CODES) {
    assert.equal(ORG_DIAGNOSTIC_SEVERITY[code], warnCodes.has(code) ? 'warn' : 'error');
  }
});

test('S6: ORG_USER_NODE cannot collide with valid member ids while "user" can', () => {
  // Member id validation rule from crates/kernel/src/world/validate.rs:142-146.
  const memberIdPattern = /^[A-Za-z0-9._:@-]{1,128}$/;
  assert.equal(memberIdPattern.test(ORG_USER_NODE), false);
  assert.equal(memberIdPattern.test('user'), true);
});

test('S7: ORG_LIMITS matches the exact contract limits', () => {
  assert.deepEqual(ORG_LIMITS, {
    positionName: { min: 1, max: 12 },
    departmentName: { min: 1, max: 16 },
    rank: { min: 1, max: 9 },
    payMultiplierPct: { min: 50, max: 300, default: 100 },
    dutySummary: { min: 1, max: 40 },
    dutyItems: { maxCount: 5, min: 1, max: 60 },
    dutyTags: { maxCount: 8, min: 1, max: 12 },
    personalDuty: { min: 0, max: 60 },
    promptDutyMax: 300,
    writeScope: { maxCount: 20, min: 1, max: 120 },
    timeLimitSecs: { min: 30, max: 7200 },
    maxTasksPerRun: { min: 1, max: 12 },
    maxAttempts: { min: 1, max: 6 },
    skills: { maxCount: 100, min: 1, max: 120 },
    mcpTools: { maxCount: 32, min: 1, max: 64 },
    positions: { min: 1, max: 32 },
    departments: { max: 32 },
    members: { max: 500 },
    exportBytes: 2097152,
  });
});

test('S8: orgEnforcementState maps boolean enforced to inactive/active', () => {
  assert.equal(orgEnforcementState(false), 'inactive');
  assert.equal(orgEnforcementState(true), 'active');
});

test('S9: preset ids and custom id patterns follow the expected formats', () => {
  assert.deepEqual(ORG_PRESET_POSITION_IDS, [
    'pos.chairman',
    'pos.gm',
    'pos.director',
    'pos.manager',
    'pos.staff',
  ]);
  for (const id of ORG_PRESET_POSITION_IDS) {
    assert.equal(ORG_POSITION_ID_PATTERN.test(id), false, `preset id must not match custom pattern: ${id}`);
  }
  assert.equal(ORG_POSITION_ID_PATTERN.test('pos_0123456789abcdef'), true);
  assert.equal(ORG_POSITION_ID_PATTERN.test('pos_0123456789ABCDEF'), false);
  assert.equal(ORG_POSITION_ID_PATTERN.test('pos_0123'), false);

  assert.equal(ORG_DEPARTMENT_ID_PATTERN.test('dept_0123456789abcdef'), true);
  assert.equal(ORG_DEPARTMENT_ID_PATTERN.test('dept_0123456789ABCDEF'), false);
  assert.equal(ORG_DEPARTMENT_ID_PATTERN.test('dept_0123'), false);
});
