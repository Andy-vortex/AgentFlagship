// Block WU6: coming in, leaving and handing a folder over come only from real changes between two snapshots.
import assert from 'node:assert/strict';
import test from 'node:test';
import {
  ENTER_DOOR_MS, HANDOVER_MS, LEAVE_MS, MAX_HANDOFFS, PICK_MS, doorSpot, episodeEnd, episodeViews, episodesBetween, handoffArrival,
  episodeOverride, handoffSpot, nextEpisodeChange, walkMs, type Episode,
} from '../../src/office3d/logic/handoff.ts';
import { deriveMembers, zoneFor, type OfficeMember } from '../../src/office3d/logic/members.ts';
import { planOffice } from '../../src/office3d/logic/officePlan.ts';
import type { Spot } from '../../src/office3d/logic/layout.ts';

type Snap = Pick<OfficeMember, 'id' | 'activity' | 'isSupervisor' | 'waitingForId'>;
const m = (id: string, activity: OfficeMember['activity'], extra: Partial<Snap> = {}): Snap => ({ id, activity, isSupervisor: false, ...extra });

test('H1: coming in and leaving: only absent <-> in the room, never on the first snapshot or around offline', () => {
  assert.deepEqual(episodesBetween(null, [m('a', 'resting')], 5), []);
  assert.deepEqual(episodesBetween([m('a', 'absent')], [m('a', 'resting')], 5), [{ kind: 'enter', id: 'a', start: 5 }]);
  assert.deepEqual(episodesBetween([m('a', 'working')], [m('a', 'absent')], 7), [{ kind: 'leave', id: 'a', start: 7 }]);
  assert.deepEqual(episodesBetween([m('a', 'absent'), m('b', 'offline')], [m('a', 'resting'), m('b', 'offline')], 5), []);
  assert.deepEqual(episodesBetween([m('a', 'resting')], [m('a', 'working')], 5), [], 'no episode for a change inside the room');
  assert.deepEqual(episodesBetween([m('a', 'absent')], [m('a', 'resting')], 5, new Set(['a'])), [], 'busy members get no new episode');
});

test('H2: a hand-over only when B waited for exactly A, B now works, and A just stopped working in the room', () => {
  const before = [m('a', 'working'), m('b', 'waitingColleague', { waitingForId: 'a' })];
  assert.deepEqual(episodesBetween(before, [m('a', 'resting'), m('b', 'working')], 9), [{ kind: 'handoff', id: 'a', to: 'b', start: 9 }]);
  assert.deepEqual(episodesBetween(before, [m('a', 'working'), m('b', 'working')], 9), [], 'A still works: nothing to bring');
  assert.deepEqual(episodesBetween(before, [m('a', 'waitingUser'), m('b', 'working')], 9), [], 'A failed or waits for the user: nothing to bring');
  assert.deepEqual(episodesBetween(before, [m('a', 'absent'), m('b', 'working')], 9), [{ kind: 'leave', id: 'a', start: 9 }], 'A left: no hand-over');
  assert.deepEqual(episodesBetween([m('a', 'working'), m('b', 'waitingColleague')], [m('a', 'resting'), m('b', 'working')], 9), [], 'no named colleague');
  assert.deepEqual(episodesBetween([m('a', 'working', { isSupervisor: true }), m('b', 'waitingColleague', { waitingForId: 'a' })],
    [m('a', 'resting', { isSupervisor: true }), m('b', 'working')], 9), [], 'the supervisor does not carry folders');
  assert.deepEqual(episodesBetween([m('a', 'resting'), m('b', 'waitingColleague', { waitingForId: 'a' })], [m('a', 'resting'), m('b', 'working')], 9), [],
    'A was not working: no thread of A just ended');
  assert.deepEqual(episodesBetween(before, [m('a', 'resting'), m('b', 'waitingColleague', { waitingForId: 'a' })], 9), [],
    'B still waits (for A or anyone): nobody to hand it to yet (WU6b)');
  // At most MAX_HANDOFFS at once.
  const many = ['b', 'c', 'd', 'e'];
  const b4 = [...many.map(id => m('g' + id, 'working')), ...many.map(id => m(id, 'waitingColleague', { waitingForId: 'g' + id }))];
  const a4 = [...many.map(id => m('g' + id, 'resting')), ...many.map(id => m(id, 'working'))];
  assert.equal(episodesBetween(b4, a4, 1).length, MAX_HANDOFFS);
  assert.equal(episodesBetween(b4, a4, 1, new Set(), MAX_HANDOFFS).length, 0);
});

const spot = (x: number, z: number, way: Spot['way'] = [{ x, z: z + 0.5 }, { x: 1.2, z: z + 0.5 }]): Spot => ({ x, z, rotationY: 0, pose: 'sit', kind: 'desk', way });

test('H3: the steps of a hand-over: pick up at home, walk over and stand beside B facing B, hand over, walk back', () => {
  const home = spot(2, 1);
  const target = spot(4, 2);
  const places = new Map([['a', home], ['b', target]]);
  const plan = { door: { x: 0.5, z: 0 }, waiting: [] };
  const e: Episode = { kind: 'handoff', id: 'a', to: 'b', start: 1000 };
  const there = handoffSpot(target);
  assert.deepEqual([there.x, there.z], [4, 2.5]);
  assert.ok(Math.abs(there.rotationY - Math.PI) < 1e-9, 'faces B');
  const arrive = handoffArrival(e, places)!;
  assert.equal(arrive, 1000 + PICK_MS + walkMs(home, there));
  assert.equal(episodeEnd(e, places), arrive + HANDOVER_MS + walkMs(there, home));
  assert.deepEqual(episodeViews([e], 1000, places, plan).get('a'), { spot: home, carrying: true });
  assert.deepEqual(episodeViews([e], 1000 + PICK_MS, places, plan).get('a'), { spot: there, carrying: true });
  assert.equal(episodeViews([e], arrive + HANDOVER_MS / 2, places, plan).get('a')!.carrying, false, 'handed over');
  assert.deepEqual(episodeViews([e], arrive + HANDOVER_MS, places, plan).get('a'), { spot: home, carrying: false });
  assert.equal(episodeViews([e], episodeEnd(e, places), places, plan).size, 0, 'over');
  assert.equal(nextEpisodeChange([e], 1000, places), 1000 + PICK_MS);
  assert.equal(nextEpisodeChange([e], arrive, places), arrive + HANDOVER_MS / 2, 'wakes up to hand it over (WU6b)');
  assert.equal(nextEpisodeChange([e], arrive + HANDOVER_MS / 2, places), arrive + HANDOVER_MS, 'wakes up to walk back (WU6b)');
  assert.equal(nextEpisodeChange([e], episodeEnd(e, places), places), null);
});

test('H4: coming in stands at the door first, leaving walks to the door; the door spot leaves by the board way', () => {
  const plan = { door: { x: 0.5, z: 0 }, waiting: [spot(1, 0.6, [{ x: 1.2, z: 0.6 }])] };
  const door = doorSpot(plan);
  assert.deepEqual([door.x, door.z, door.pose, door.way], [0.5, 0.3, 'stand', [{ x: 1.2, z: 0.6 }]]);
  const places = new Map([['a', spot(3, 3)]]);
  const enter: Episode = { kind: 'enter', id: 'a', start: 0 };
  assert.deepEqual(episodeViews([enter], ENTER_DOOR_MS - 1, places, plan).get('a')!.spot, door);
  assert.equal(episodeViews([enter], ENTER_DOOR_MS, places, plan).size, 0, 'then the layout place');
  const leave: Episode = { kind: 'leave', id: 'a', start: 0 };
  assert.deepEqual(episodeViews([leave], LEAVE_MS - 1, places, plan).get('a')!.spot, door);
  assert.equal(episodeViews([leave], LEAVE_MS, places, plan).size, 0, 'then gone');
});

test('H5: the supervisor sits in on a review only when it has nothing of its own; it then goes to the meeting zone', () => {
  const base = { id: 'sup', mentionName: 's', toolName: 's', isSupervisor: true, line: null, doing: '', detail: null } as const;
  assert.equal(zoneFor({ ...base, activity: 'resting', joinsReview: true }), 'meeting');
  assert.equal(zoneFor({ ...base, activity: 'resting' }), 'lounge');
  const agents = [
    { id: 'sup', name: 'sup', displayName: 'Sup', installed: true, isSupervisor: true, status: 'IDLE' },
    { id: 'x', name: 'x', displayName: 'X', installed: true, status: 'RUNNING' },
  ] as never;
  const signals = { actions: [], byThread: new Map(), accepting: new Set<string>() };
  const reviewing = [{ id: 't1', agentId: 'x', agentName: 'X', status: 'REVIEWING', title: '登录页', runId: 'r' }] as never;
  const with_ = deriveMembers({ agents, threads: reviewing, supervisorAgentId: 'sup', planStatus: 'EXECUTING' as never, signals, connected: true });
  assert.equal(with_.find(x => x.id === 'sup')!.joinsReview, true);
  const working = [{ id: 't1', agentId: 'x', agentName: 'X', status: 'RUNNING', title: '登录页', runId: 'r' }] as never;
  const without = deriveMembers({ agents, threads: working, supervisorAgentId: 'sup', planStatus: 'EXECUTING' as never, signals, connected: true });
  assert.equal(without.find(x => x.id === 'sup')!.joinsReview, undefined);
  const supBusy = [...(reviewing as unknown as object[]), { id: 't2', agentId: 'sup', agentName: 'Sup', status: 'RUNNING', title: '另一件', runId: 'r' }] as never;
  const busy = deriveMembers({ agents, threads: supBusy, supervisorAgentId: 'sup', planStatus: 'EXECUTING' as never, signals, connected: true });
  assert.equal(busy.find(x => x.id === 'sup')!.joinsReview, undefined, 'working on its own thread');
  // Thinking up a plan (planStatus PLANNING) is the supervisor's own work: it stays at its desk (WU6b). Today the
  // `!planning` clause of the rule is a second guard (planning always comes as activity 'working'); both are pinned.
  const thinking = deriveMembers({ agents, threads: reviewing, supervisorAgentId: 'sup', planStatus: 'PLANNING' as never, signals, connected: true });
  const supThinking = thinking.find(x => x.id === 'sup')!;
  assert.deepEqual([supThinking.activity, supThinking.planning, supThinking.joinsReview], ['working', true, undefined], 'planning: not sitting in');
  assert.equal(zoneFor(supThinking), 'desks');
  const layout = planOffice({ level: 1 }, with_.map(x => ({ ...x })), { zoneOf: x => (zoneFor(x) === 'none' ? 'desks' : zoneFor(x) as never) });
  assert.equal(layout.spots.get('sup')!.kind, 'meeting');
  assert.equal(layout.spots.get('x')!.kind, 'meeting');
});

test('H6: waitingForId names the one agent a queued thread waits for', () => {
  const agents = [
    { id: 'a', name: 'a', displayName: 'A', installed: true, status: 'RUNNING' },
    { id: 'b', name: 'b', displayName: 'B', installed: true, status: 'IDLE' },
  ] as never;
  const threads = [
    { id: 't1', agentId: 'a', agentName: 'A', status: 'RUNNING', title: '一', runId: 'r' },
    { id: 't2', agentId: 'b', agentName: 'B', status: 'PENDING', title: '二', runId: 'r' },
  ] as never;
  const out = deriveMembers({ agents, threads, planStatus: 'EXECUTING' as never, signals: { actions: [], byThread: new Map(), accepting: new Set<string>() }, connected: true });
  const b = out.find(x => x.id === 'b')!;
  assert.equal(b.activity, 'waitingColleague');
  assert.equal(b.waitingFor, 'A');
  assert.equal(b.waitingForId, 'a');
});

test('H7: the test switch only takes well-formed hand-overs, at most MAX_HANDOFFS', () => {
  assert.deepEqual(episodeOverride(undefined), []);
  assert.deepEqual(episodeOverride({}), []);
  assert.deepEqual(episodeOverride({ __AO_OFFICE3D_EPISODES__: 'x' }), []);
  const ok = { kind: 'handoff', id: 'codex', to: 'qwen', afterMs: 4000 };
  assert.deepEqual(episodeOverride({ __AO_OFFICE3D_EPISODES__: [ok] }), [{ id: 'codex', to: 'qwen', afterMs: 4000 }]);
  for (const bad of [{ ...ok, kind: 'enter' }, { ...ok, id: '' }, { ...ok, to: 'codex', id: 'codex' }, { ...ok, afterMs: 1.5 }, { ...ok, afterMs: -1 }, { ...ok, afterMs: 60_001 }, null]) {
    assert.deepEqual(episodeOverride({ __AO_OFFICE3D_EPISODES__: [bad] }), [], JSON.stringify(bad));
  }
  assert.equal(episodeOverride({ __AO_OFFICE3D_EPISODES__: [ok, ok, ok] }).length, MAX_HANDOFFS);
});
