// Member state -> zone in the office and colour of the desk screen, through the real layout
// (logic/officePlan.ts planOffice) and the real screen look (scene/instancing.ts). Block BW.
import assert from 'node:assert/strict';
import test from 'node:test';
import type { AgentInfo, ThreadNode } from '@agent-office/shared';
import { deskSignals } from '../../src/utils/deskSignals.ts';
import {
  deriveMembers, memberZoneOf, screenToneFor, zoneFor,
  type Activity, type MemberInput, type OfficeMember, type OfficeZone, type Phase, type ScreenTone,
} from '../../src/office3d/logic/members.ts';
import {
  ZONE_IDS, createOfficePlanner, planOffice, type OfficeWorld, type ZoneId,
} from '../../src/office3d/logic/officePlan.ts';
import { screenLook } from '../../src/office3d/scene/instancing.ts';

const T0: OfficeWorld = { level: 0 };
const HALL: OfficeWorld = { level: 1 };

type State = { activity: Activity; phase?: Phase };
const STATES: ReadonlyArray<[string, State]> = [
  ['在做', { activity: 'working' }],
  ['验收中', { activity: 'working', phase: 'reviewing' }],
  ['返工中', { activity: 'working', phase: 'reworking' }],
  ['等你', { activity: 'waitingUser' }],
  ['出错了', { activity: 'waitingUser', phase: 'failed' }],
  ['等同事', { activity: 'waitingColleague' }],
  ['歇着', { activity: 'resting' }],
  ['离线', { activity: 'offline' }],
  ['不在', { activity: 'absent' }],
];

let n = 0;
function member(state: State, id = `m${String(n++).padStart(3, '0')}`): OfficeMember {
  return { id, mentionName: id, toolName: id, isSupervisor: false, line: null, doing: '', detail: null, ...state };
}

const S = 'session-1';
function agent(id: string): AgentInfo {
  return { id, name: id, displayName: id.toUpperCase() + ' CLI', kind: 'cli', installed: true, status: 'IDLE',
    isSupervisor: false, progress: 0 } as AgentInfo;
}
function thread(id: string, agentId: string, status: ThreadNode['status']): ThreadNode {
  return { id, sessionId: S, runId: 'run-1', agentId, agentName: agentId, title: '任务 ' + id, status,
    progress: 0, executionSpec: '', targetFiles: [], attachments: [], latestLine: '', logSnapshot: '', attempt: 1, maxAttempts: 3,
    createdAt: 1, updatedAt: 1 } as ThreadNode;
}
function input(agents: AgentInfo[], threads: ThreadNode[]): MemberInput {
  return { agents, threads, planStatus: 'IDLE', connected: true, signals: deskSignals(S, [], threads, [], true) };
}

test('zoneFor speaks the layout\'s zone names: one per state, `none` only for 不在, never the shop', () => {
  const want: Record<string, OfficeZone> = {
    在做: 'desks', 验收中: 'meeting', 返工中: 'desks', 等你: 'board', 出错了: 'board', 等同事: 'desks', 歇着: 'lounge', 离线: 'desks', 不在: 'none',
  };
  for (const [name, state] of STATES) {
    const zone = zoneFor(state);
    assert.equal(zone, want[name], name);
    if (zone !== 'none') {
      assert.ok((ZONE_IDS as readonly string[]).includes(zone), `${name}: ${zone} is a layout zone`);
      assert.equal(memberZoneOf(state), zone, `${name}: memberZoneOf passes the zone through unchanged`);
    }
    assert.notEqual(zone, 'shop', name);
  }
});

test('every state ends in its zone in the hall, where the meeting table is unlocked', () => {
  const people = STATES.map(([, s]) => member(s));
  const layout = planOffice(HALL, people, { zoneOf: memberZoneOf });
  const want: Record<string, ZoneId | undefined> = {
    在做: 'desks', 验收中: 'meeting', 返工中: 'desks', 等你: 'board', 出错了: 'board', 等同事: 'desks', 歇着: 'lounge', 离线: 'desks', 不在: undefined,
  };
  STATES.forEach(([name], i) => {
    const m = people[i];
    assert.equal(layout.zoneOf.get(m.id), want[name], name);
    const spot = layout.spots.get(m.id);
    const kind = { desks: 'desk', board: 'waiting', meeting: 'meeting', lounge: undefined, shop: undefined, terrace: undefined, lobby: undefined, executive: undefined }[want[name] ?? 'shop'];
    if (kind) assert.equal(spot?.kind, kind, `${name} stands or sits at a ${kind} place`);
  });
  const resting = layout.spots.get(people[6].id);
  assert.ok(resting && ['lounge', 'coffee'].includes(resting.kind), 'resting people are in the lounge');
});

test('without the hall the meeting table is locked: 验收中 stays at their own desk, everyone else as in the hall', () => {
  const people = STATES.map(([, s]) => member(s));
  const t0 = planOffice(T0, people, { zoneOf: memberZoneOf });
  const hall = planOffice(HALL, people, { zoneOf: memberZoneOf });
  STATES.forEach(([name], i) => {
    const id = people[i].id;
    const expected = name === '验收中' ? 'desks' : hall.zoneOf.get(id);
    assert.equal(t0.zoneOf.get(id), expected, name);
  });
  const reviewer = people[1].id;
  assert.equal(t0.spots.get(reviewer)?.kind, 'desk');
  assert.equal(t0.seating.get(reviewer)?.desk, hall.seating.get(reviewer)?.desk, 'the same desk in both rooms');
  assert.ok(t0.desks.find(d => d.memberId === reviewer)?.occupied, 'and sits at it');
});

test('不在 never comes into the room: no desk, no place, not in the corridor list either', () => {
  const people = [member({ activity: 'absent' }, 'gone'), member({ activity: 'working' }, 'here')];
  for (const world of [T0, HALL]) {
    const layout = planOffice(world, people, { zoneOf: memberZoneOf });
    assert.ok(!layout.spots.has('gone'));
    assert.ok(!layout.zoneOf.has('gone'));
    assert.ok(!layout.seating.has('gone'));
    assert.ok(!layout.desks.some(d => d.memberId === 'gone'));
    assert.ok(!layout.offscreen.includes('gone'));
    assert.equal(layout.zoneOf.get('here'), 'desks');
  }
});

test('a full zone sends the rest back to their desks: 6 at the board, 6 at the meeting table, 8 in the lounge', () => {
  const failed = Array.from({ length: 7 }, (_, i) => member({ activity: 'waitingUser', phase: 'failed' }, `f${i}`));
  const reviewing = Array.from({ length: 7 }, (_, i) => member({ activity: 'working', phase: 'reviewing' }, `r${i}`));
  const layout = planOffice(HALL, [...failed, ...reviewing], { zoneOf: memberZoneOf });
  const count = (ids: OfficeMember[], zone: ZoneId) => ids.filter(m => layout.zoneOf.get(m.id) === zone).length;
  assert.equal(count(failed, 'board'), 6);
  assert.equal(count(failed, 'desks'), 1);
  assert.equal(count(reviewing, 'meeting'), 6);
  assert.equal(count(reviewing, 'desks'), 1);
  for (const m of [...failed, ...reviewing]) {
    if (layout.zoneOf.get(m.id) === 'desks') assert.equal(layout.spots.get(m.id)?.kind, 'desk', m.id);
  }
  const resting = Array.from({ length: 9 }, (_, i) => member({ activity: 'resting' }, `z${i}`));
  const lounge = planOffice(T0, resting, { zoneOf: memberZoneOf });
  assert.equal(resting.filter(m => lounge.zoneOf.get(m.id) === 'lounge').length, 8);
  assert.equal(resting.filter(m => lounge.zoneOf.get(m.id) === 'desks').length, 1);
});

test('from real threads: a review goes to the meeting table only with the hall, a failure to the board, a rework stays', () => {
  const agents = [agent('codex'), agent('gemini'), agent('qwen')];
  const threads = [thread('r', 'codex', 'REVIEWING'), thread('f', 'gemini', 'FAILED'), thread('w', 'qwen', 'REWORKING')];
  const members = deriveMembers(input(agents, threads));
  const plan = createOfficePlanner<OfficeMember>(memberZoneOf);
  const t0 = plan(T0, members);
  assert.deepEqual(['codex', 'gemini', 'qwen'].map(id => t0.zoneOf.get(id)), ['desks', 'board', 'desks']);
  const hall = plan(HALL, members);
  assert.deepEqual(['codex', 'gemini', 'qwen'].map(id => hall.zoneOf.get(id)), ['meeting', 'board', 'desks']);
  assert.equal(hall.seating.get('codex')?.desk, t0.seating.get('codex')?.desk, 'going to the meeting keeps the desk');
});

test('every state has its screen colour on the instanced screens', () => {
  const want: Record<string, ScreenTone> = {
    在做: 'brand', 验收中: 'blue', 返工中: 'amber', 等你: 'dim', 出错了: 'red', 等同事: 'dim', 歇着: 'off', 离线: 'off', 不在: 'off',
  };
  const brand = '#22aa66';
  for (const [name, state] of STATES) {
    const tone = screenToneFor(state);
    assert.equal(tone, want[name], name);
    const look = screenLook(tone, brand);
    assert.match(look.color, /^#[0-9a-f]{6}$/, name);
    assert.equal(look.intensity > 0, tone !== 'off', `${name}: lit unless off`);
  }
  assert.notEqual(screenLook('brand', brand).color, screenLook('brand', '#aa2266').color, 'in-work screens carry the member colour');
});
