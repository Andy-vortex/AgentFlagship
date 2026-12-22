// Seats, titles and badge colours from the organization (block R15): logic/positions.ts, and the level 0
// rule in logic/officePlan.ts.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import type { OrgMemberView } from '@agent-office/shared';
import { officePositionsOf, NO_POSITIONS } from '../../src/office3d/logic/positions.ts';
import { createOfficePlanner, planOffice, type OfficeLevel, type PlanMember } from '../../src/office3d/logic/officePlan.ts';
import { ORG_BADGE_COLOR } from '../../src/org/badges.ts';
import { FIXTURE_ORG_DEMO } from '../../src/org/fixture.ts';

const view = (agentId: string, rank: number | null, patch: Partial<OrgMemberView> = {}): OrgMemberView => ({
  agentId, positionId: rank === null ? null : 'pos.x', positionName: rank === null ? null : '职位', rank, badge: rank === null ? null : 'blue',
  departmentName: null, reportsTo: null, ...patch,
});
const people = (ids: readonly string[]): PlanMember[] => ids.map((id, i) => ({ id, activity: 'working', isSupervisor: i === 0 }));

test('positions: seats by rank, titles with the department, the badge\'s own colour', () => {
  const { seats, positions } = officePositionsOf(FIXTURE_ORG_DEMO.members);
  assert.deepEqual(seats.get('claude'), { hint: 'exec', rank: 2 });
  assert.deepEqual(seats.get('codex'), { hint: 'lead', rank: 4 });
  assert.deepEqual(seats.get('gemini'), { hint: 'staff', rank: 5 });
  assert.deepEqual(positions.get('claude'), { title: '总经理', badgeColor: ORG_BADGE_COLOR.purple });
  assert.deepEqual(positions.get('codex'), { title: '部门经理 · 前端部', badgeColor: ORG_BADGE_COLOR.teal });
});

test('positions: no data, nobody assigned, or only a department: the office is exactly as before', () => {
  for (const members of [undefined, null, [], [view('a', null, { departmentName: '前端部' })]]) {
    assert.equal(officePositionsOf(members), NO_POSITIONS);
  }
  const mixed = officePositionsOf([view('a', 2), view('b', null)]);
  assert.equal(mixed.seats.has('b'), false);
  assert.equal(mixed.positions.has('b'), false);
});

test('seats at level 0: a head never makes the room deeper than its people need', () => {
  for (let n = 1; n <= 20; n++) {
    const ids = Array.from({ length: n }, (_, i) => `m${String(i).padStart(2, '0')}`);
    const plain = planOffice({ level: 0 }, people(ids));
    for (const heads of [1, 3, n]) {
      const { seats } = officePositionsOf(ids.slice(-heads).map((id) => view(id, 3)));
      const l = planOffice({ level: 0 }, people(ids), { seats });
      assert.equal(l.plan.halfD, plain.plan.halfD, `${n} people, ${heads} heads`);
      assert.equal(l.desks.length, n);
      assert.equal(new Set([...l.seating.values()].map((s) => s.desk)).size, n);
    }
  }
});

test('seats at level 0: heads still take the front of the rows there are', () => {
  const { seats } = officePositionsOf(['b', 'c', 'd'].map((id) => view(id, 3)));
  const desk = (level: OfficeLevel) => {
    const l = planOffice({ level }, people(['a', 'b', 'c', 'd', 'e', 'f']), { seats });
    return ['a', 'b', 'c', 'd'].map((id) => l.seating.get(id)!.desk);
  };
  assert.deepEqual(desk(0), [0, 5, 1, 2]);
  assert.deepEqual(desk(1), [0, 5, 10, 15]);
});

test('seats: assigning one position moves that person only; taking it away puts them back', () => {
  const planner = createOfficePlanner();
  const team = people(['a', 'b', 'c', 'd']);
  const desks = (members: OrgMemberView[]) =>
    Object.fromEntries([...planner({ level: 0 }, team, officePositionsOf(members).seats).seating].map(([id, s]) => [id, s.desk]));
  assert.deepEqual(desks([]), { a: 0, b: 1, c: 2, d: 3 });
  assert.deepEqual(desks([view('b', 4)]), { a: 0, b: 5, c: 2, d: 3 });
  assert.deepEqual(desks([]), { a: 0, b: 1, c: 2, d: 3 });
});

test('positions: the view seats people by them; the name tag stays without a title', () => {
  const read = (rel: string) => readFileSync(new URL('../../src/office3d/' + rel, import.meta.url), 'utf8');
  assert.match(read('Office3DView.tsx'), /planner\(officeWorld, members, seats\)/);
  assert.doesNotMatch(read('ui/TagLayer.tsx'), /MemberPosition|positions/);
});
