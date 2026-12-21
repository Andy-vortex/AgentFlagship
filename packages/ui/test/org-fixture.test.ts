import assert from 'node:assert/strict';
import test from 'node:test';
import type { OrgPosition, OrgPositionInput, OrgTaskRole } from '@agent-office/shared';
import {
  ORG_BADGES,
  ORG_DEPARTMENT_ID_PATTERN,
  ORG_DIAGNOSTIC_SEVERITY,
  ORG_EXPORT_FORMAT,
  ORG_LIMITS,
  ORG_NEW_POSITION_GRANTS,
  ORG_POSITION_ID_PATTERN,
  ORG_PRESET_POSITION_IDS,
  ORG_TASK_ROLES,
  ORG_USER_NODE,
  seatHint,
} from '@agent-office/shared/org';
import { FIXTURE_ORG_DEMO, FIXTURE_ORG_PRESETS, createFixtureOrgSnapshot } from '../src/org/fixture.ts';

function codePoints(s: string): number {
  return [...s.trim()].length;
}

function assertOrderedRoleSubset(roles: readonly OrgTaskRole[], label: string): void {
  let prev = -1;
  for (const role of roles) {
    const idx = ORG_TASK_ROLES.indexOf(role);
    assert.ok(idx >= 0, `${label}: unknown role ${role}`);
    assert.ok(idx > prev, `${label}: roles must be in ORG_TASK_ROLES order with no duplicates`);
    prev = idx;
  }
}

function checkPosition(p: OrgPositionInput | OrgPosition): void {
  const isPresetId = (ORG_PRESET_POSITION_IDS as readonly string[]).includes(p.id);
  assert.ok(
    isPresetId || ORG_POSITION_ID_PATTERN.test(p.id),
    `invalid position id: ${p.id}`,
  );

  const nameLen = codePoints(p.name);
  assert.ok(
    nameLen >= ORG_LIMITS.positionName.min && nameLen <= ORG_LIMITS.positionName.max,
    `position name out of range: ${p.name}`,
  );

  assert.ok(
    Number.isInteger(p.rank) && p.rank >= ORG_LIMITS.rank.min && p.rank <= ORG_LIMITS.rank.max,
    `rank out of range: ${p.rank}`,
  );

  assert.ok(
    Number.isInteger(p.payMultiplierPct)
      && p.payMultiplierPct >= ORG_LIMITS.payMultiplierPct.min
      && p.payMultiplierPct <= ORG_LIMITS.payMultiplierPct.max,
    `payMultiplierPct out of range: ${p.payMultiplierPct}`,
  );

  assert.ok((ORG_BADGES as readonly string[]).includes(p.badge), `unknown badge: ${p.badge}`);

  const summaryLen = codePoints(p.duties.summary);
  assert.ok(
    summaryLen >= ORG_LIMITS.dutySummary.min && summaryLen <= ORG_LIMITS.dutySummary.max,
    `duty summary out of range: ${p.duties.summary}`,
  );

  assert.ok(p.duties.items.length <= ORG_LIMITS.dutyItems.maxCount, 'too many duty items');
  for (const item of p.duties.items) {
    const len = codePoints(item);
    assert.ok(
      len >= ORG_LIMITS.dutyItems.min && len <= ORG_LIMITS.dutyItems.max,
      `duty item out of range: ${item}`,
    );
  }

  assert.ok(p.duties.tags.length <= ORG_LIMITS.dutyTags.maxCount, 'too many duty tags');
  for (const tag of p.duties.tags) {
    const len = codePoints(tag);
    assert.ok(
      len >= ORG_LIMITS.dutyTags.min && len <= ORG_LIMITS.dutyTags.max,
      `duty tag out of range: ${tag}`,
    );
  }

  assertOrderedRoleSubset(p.duties.focusRoles, `${p.id}.duties.focusRoles`);
  assertOrderedRoleSubset(p.grants.roles, `${p.id}.grants.roles`);

  assert.ok(p.grants.writeScope.length <= ORG_LIMITS.writeScope.maxCount, 'too many writeScope prefixes');
  for (const prefix of p.grants.writeScope) {
    const len = codePoints(prefix);
    assert.ok(
      len >= ORG_LIMITS.writeScope.min && len <= ORG_LIMITS.writeScope.max,
      `writeScope prefix length out of range: ${prefix}`,
    );
    assert.ok(!prefix.startsWith('/'), `writeScope must be relative: ${prefix}`);
    assert.ok(prefix.endsWith('/'), `writeScope must end with '/': ${prefix}`);
    assert.ok(!prefix.includes('\\'), `writeScope must not contain backslash: ${prefix}`);
    assert.ok(!prefix.split('/').includes('..'), `writeScope must not contain '..' segment: ${prefix}`);
  }

  if (p.grants.timeLimitSecs !== null) {
    assert.ok(
      Number.isInteger(p.grants.timeLimitSecs)
        && p.grants.timeLimitSecs >= ORG_LIMITS.timeLimitSecs.min
        && p.grants.timeLimitSecs <= ORG_LIMITS.timeLimitSecs.max,
      `timeLimitSecs out of range: ${p.grants.timeLimitSecs}`,
    );
  }
  if (p.grants.maxTasksPerRun !== null) {
    assert.ok(
      Number.isInteger(p.grants.maxTasksPerRun)
        && p.grants.maxTasksPerRun >= ORG_LIMITS.maxTasksPerRun.min
        && p.grants.maxTasksPerRun <= ORG_LIMITS.maxTasksPerRun.max,
      `maxTasksPerRun out of range: ${p.grants.maxTasksPerRun}`,
    );
  }
  if (p.grants.maxAttempts !== null) {
    assert.ok(
      Number.isInteger(p.grants.maxAttempts)
        && p.grants.maxAttempts >= ORG_LIMITS.maxAttempts.min
        && p.grants.maxAttempts <= ORG_LIMITS.maxAttempts.max,
      `maxAttempts out of range: ${p.grants.maxAttempts}`,
    );
  }
}

test('F1: FIXTURE_ORG_PRESETS has small/standard/strict templates with valid format, positions and departments', () => {
  assert.deepEqual(
    FIXTURE_ORG_PRESETS.presets.map((p) => p.key),
    ['small', 'standard', 'strict'],
  );
  for (const preset of FIXTURE_ORG_PRESETS.presets) {
    assert.equal(preset.document.format, ORG_EXPORT_FORMAT);
    assert.equal('members' in preset.document, false);
    const ids = preset.document.positions.map((pos) => pos.id);
    assert.equal(new Set(ids).size, ids.length, `duplicate position id in ${preset.key}`);
    for (const pos of preset.document.positions) {
      checkPosition(pos);
    }
    for (const dept of preset.document.departments) {
      assert.ok(ORG_DEPARTMENT_ID_PATTERN.test(dept.id), `invalid department id: ${dept.id}`);
    }
  }
});

test('F2: preset grants and rules match design section 3.2 and ORG_NEW_POSITION_GRANTS', () => {
  const byKey = new Map(FIXTURE_ORG_PRESETS.presets.map((p) => [p.key, p]));
  const posOf = (key: 'small' | 'standard' | 'strict', id: string) => {
    const preset = byKey.get(key);
    assert.ok(preset, `missing preset ${key}`);
    const pos = preset.document.positions.find((p) => p.id === id);
    assert.ok(pos, `missing position ${id} in ${key}`);
    return pos;
  };

  const smallStaff = posOf('small', 'pos.staff');
  const smallGm = posOf('small', 'pos.gm');
  assert.equal(smallStaff.grants.canSupervise, false);
  assert.equal(smallStaff.grants.canReview, false);
  assert.equal(smallGm.grants.canSupervise, true);
  assert.equal(smallGm.grants.canReview, true);

  const standardPreset = byKey.get('standard');
  assert.ok(standardPreset);
  assert.equal(posOf('standard', 'pos.gm').grants.canWrite, false);
  assert.equal(posOf('standard', 'pos.manager').grants.maxTasksPerRun, 4);
  const standardStaff = posOf('standard', 'pos.staff');
  assert.deepEqual(standardStaff.grants.roles, ['implement', 'docs']);
  assert.equal(standardStaff.grants.maxAttempts, 4);
  assert.deepEqual(standardPreset.document.rules, { subtreeDispatch: true, reviewerOutranks: false });

  const strictPreset = byKey.get('strict');
  assert.ok(strictPreset);
  const strictStaff = posOf('strict', 'pos.staff');
  assert.deepEqual(strictStaff.grants.writeScope, ['src/', 'docs/', 'tests/']);
  assert.equal(strictStaff.grants.mentionable, false);
  assert.equal(strictStaff.grants.maxAttempts, 3);
  assert.equal(strictStaff.grants.timeLimitSecs, 900);
  assert.deepEqual(posOf('strict', 'pos.director').grants.roles, ['verify']);
  assert.deepEqual(strictPreset.document.rules, { subtreeDispatch: true, reviewerOutranks: true });

  assert.deepEqual(standardStaff.grants, ORG_NEW_POSITION_GRANTS);
  const freshSnap = createFixtureOrgSnapshot();
  const snapStaff = freshSnap.positions.find((p) => p.id === 'pos.staff');
  assert.ok(snapStaff);
  assert.deepEqual(snapStaff.grants, ORG_NEW_POSITION_GRANTS);
});

test('F3: createFixtureOrgSnapshot defaults to freshly migrated state and honors options', () => {
  const snap = createFixtureOrgSnapshot();
  assert.equal(snap.enforced, false);
  assert.equal(snap.revision, 1);
  assert.deepEqual(snap.positions.map((p) => p.id), [...ORG_PRESET_POSITION_IDS]);
  for (const pos of snap.positions) {
    assert.equal(pos.isPreset, true);
  }
  assert.deepEqual(snap.members, []);
  assert.deepEqual(snap.diagnostics, []);

  const custom = createFixtureOrgSnapshot({ enforced: true, now: 5 });
  assert.equal(custom.enforced, true);
  assert.equal(custom.updatedAt, 5);
  for (const pos of custom.positions) {
    assert.equal(pos.createdAt, 5);
    assert.equal(pos.updatedAt, 5);
  }
});

test('F4: FIXTURE_ORG_DEMO references are consistent, reporting tree is acyclic, and all seat hints appear', () => {
  const positions = new Map(FIXTURE_ORG_DEMO.positions.map((p) => [p.id, p]));
  const departments = new Map(FIXTURE_ORG_DEMO.departments.map((d) => [d.id, d]));
  const members = new Map(FIXTURE_ORG_DEMO.members.map((m) => [m.agentId, m]));

  const seats = new Set<string>();
  for (const m of FIXTURE_ORG_DEMO.members) {
    if (m.positionId !== null) {
      const pos = positions.get(m.positionId);
      assert.ok(pos, `member ${m.agentId} references unknown position ${m.positionId}`);
      assert.equal(m.positionName, pos.name);
      assert.equal(m.rank, pos.rank);
      assert.equal(m.badge, pos.badge);
    } else {
      assert.equal(m.positionName, null);
      assert.equal(m.rank, null);
      assert.equal(m.badge, null);
    }

    if (m.departmentId !== null) {
      const dept = departments.get(m.departmentId);
      assert.ok(dept, `member ${m.agentId} references unknown department ${m.departmentId}`);
      assert.equal(m.departmentName, dept.name);
    } else {
      assert.equal(m.departmentName, null);
    }

    if (m.reportsTo !== null) {
      assert.ok(
        m.reportsTo === ORG_USER_NODE || members.has(m.reportsTo),
        `member ${m.agentId} reportsTo invalid target: ${m.reportsTo}`,
      );
    }

    const visited = new Set<string>([m.agentId]);
    let cur = m.reportsTo;
    while (cur !== null && cur !== ORG_USER_NODE) {
      assert.equal(visited.has(cur), false, `reporting cycle detected involving ${m.agentId} -> ${cur}`);
      visited.add(cur);
      const parent = members.get(cur);
      assert.ok(parent, `broken reporting chain at ${cur}`);
      cur = parent.reportsTo;
    }

    seats.add(seatHint(m.rank));
  }

  assert.ok(seats.has('exec'), 'demo should include an exec seat');
  assert.ok(seats.has('lead'), 'demo should include a lead seat');
  assert.ok(seats.has('staff'), 'demo should include a staff seat');
});

test('F5: both snapshots pass checkPosition and demo diagnostic severity matches ORG_DIAGNOSTIC_SEVERITY', () => {
  for (const snap of [createFixtureOrgSnapshot(), FIXTURE_ORG_DEMO]) {
    for (const pos of snap.positions) {
      checkPosition(pos);
    }
  }
  assert.ok(FIXTURE_ORG_DEMO.diagnostics.length > 0);
  const first = FIXTURE_ORG_DEMO.diagnostics[0];
  assert.equal(first.severity, ORG_DIAGNOSTIC_SEVERITY[first.code]);
});
