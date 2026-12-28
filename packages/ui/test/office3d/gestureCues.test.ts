import assert from 'node:assert/strict';
import test from 'node:test';
import type { AgentInfo, LedgerEntry, ThreadNode } from '@agent-office/shared';
import { factsBetween, persistentMoods } from '../../src/office3d/logic/bubbles.ts';
import {
  AUDIENCE, AUDIENCE_REACH, CHAIR_AFTER_MS, DONE_DELAY_MS, DONE_HOLD_MS, DONE_STEP_MS, MAX_DONE, MAX_SLEEVES, MAX_SWEATING, SLEEVES_DELAY_MS, SLEEVES_HOLD_MS, SLEEVES_STEP_MS,
  audienceOf, chairsBack, cleanPaydays, cuesOverride, doneBetween, doneGesture, doneHolds, holdsAt, nextHoldChange, placesKept, reworkHolds, standingAtDesk, startedBetween, sweatingOf, worriedOf,
} from '../../src/office3d/logic/gestureCues.ts';
import { deriveMembers, type OfficeMember } from '../../src/office3d/logic/members.ts';
import { deskSeat, pointAlong, walkPath, type Spot } from '../../src/office3d/logic/layout.ts';
import { CHAIR_AT } from '../../src/office3d/scene/instancing.ts';
import { GESTURE_SECONDS } from '../../src/office3d/scene/gestures.ts';

const agents = ['claude', 'codex', 'gemini'].map(id => ({ id, name: id, displayName: id, installed: true, status: 'IDLE' }) as unknown as AgentInfo);
const thread = (id: string, agentId: string, status: ThreadNode['status'], updatedAt = 1) =>
  ({ id, sessionId: 's', runId: 'r', agentId, agentName: agentId, title: `任务 ${id}`, status, updatedAt, progress: 0, latestLine: '' }) as unknown as ThreadNode;
const team = (threads: ThreadNode[], connected = true): OfficeMember[] =>
  deriveMembers({ agents, threads, supervisorAgentId: 'claude', planStatus: 'EXECUTING', signals: { actions: [], byThread: new Map(), accepting: new Set<string>() }, connected });

test('done: the very task a member was on turned DONE; not an old one, not on opening, not around a dropped connection', () => {
  const working = team([thread('t1', 'codex', 'RUNNING'), thread('old', 'gemini', 'DONE')]);
  const finished = team([thread('t1', 'codex', 'DONE'), thread('old', 'gemini', 'DONE')]);
  assert.deepEqual(doneBetween(working, finished), [{ id: 'codex', title: '任务 t1' }]);
  assert.deepEqual(doneBetween(null, finished), []);
  assert.deepEqual(doneBetween(finished, finished), []);
  assert.deepEqual(doneBetween(working, team([thread('t1', 'codex', 'DONE')], false)), []);
  assert.deepEqual(doneBetween(working, team([thread('t1', 'codex', 'FAILED')])), []);
  // Another run comes into view, finished long ago.
  assert.deepEqual(doneBetween(working, team([thread('t9', 'codex', 'DONE')])), []);
  // From review, and straight on with the next task.
  assert.equal(doneBetween(team([thread('t1', 'codex', 'REVIEWING')]), finished).length, 1);
  const next = team([thread('t1', 'codex', 'DONE'), thread('t2', 'codex', 'RUNNING', 2)]);
  assert.equal(next.find(m => m.id === 'codex')!.activity, 'working');
  assert.deepEqual(doneBetween(working, next), [{ id: 'codex', title: '任务 t1' }]);
  // The bubble says it with the task's own title.
  assert.deepEqual(factsBetween(working, finished), [{ memberId: 'codex', fact: { kind: 'done', title: '任务 t1' } }]);
  assert.deepEqual(factsBetween(working, next), [{ memberId: 'codex', fact: { kind: 'done', title: '任务 t1' } }]);
});

test('done: one after the other, at most three, and a held place outlasts the gesture', () => {
  const holds = doneHolds(['a', 'b', 'c', 'd']);
  assert.deepEqual([...holds], [['a', DONE_HOLD_MS], ['b', DONE_HOLD_MS + DONE_STEP_MS], ['c', DONE_HOLD_MS + 2 * DONE_STEP_MS]]);
  assert.equal(holds.size, MAX_DONE);
  assert.ok(DONE_HOLD_MS >= DONE_DELAY_MS + Math.max(GESTURE_SECONDS.pump, GESTURE_SECONDS.cheer) * 1000 + 50);
  const seen = new Set(Array.from({ length: 40 }, (_, i) => doneGesture('codex', 't' + i)));
  assert.deepEqual([...seen].sort(), ['cheer', 'pump']);
});

test('once more: the first three roll up their sleeves in their place, after the head shake', () => {
  assert.deepEqual([...reworkHolds(['a', 'b', 'c', 'd'])], [['a', SLEEVES_HOLD_MS], ['b', SLEEVES_HOLD_MS + SLEEVES_STEP_MS], ['c', SLEEVES_HOLD_MS + 2 * SLEEVES_STEP_MS]]);
  assert.equal(reworkHolds(['a', 'b', 'c', 'd']).size, MAX_SLEEVES);
  assert.ok(SLEEVES_HOLD_MS >= SLEEVES_DELAY_MS + GESTURE_SECONDS.sleeves * 1000 + 50);
});

const room = { corridorX: -1 };
const desks = [{ x: 0, z: 0 }, { x: 0.8, z: 0 }];

test('getting up at the desk: on the spot, facing the room, and off sideways past the chair; only at a desk whose chair rolls', () => {
  const seat = deskSeat(desks[1], room);
  const up = standingAtDesk(seat, desks)!;
  assert.deepEqual([up.x, up.z, up.pose, up.rotationY], [seat.x, seat.z, 'stand', 0], 'no step, so nobody walks');
  const chair = { front: desks[1].z + CHAIR_AT.back - 0.075, side: 0.16 };
  const path = walkPath(up, { x: -1.5, z: 3, kind: 'lounge', rotationY: 0, pose: 'sit', way: [{ x: -1, z: 3 }] });
  const next = deskSeat(desks[0], room);
  for (let d = 0; d < 1.2; d += 0.02) {
    const p = pointAlong(path, d);
    // Two heads are 0.23 wide to each side of the neck; from the aisle on it is everybody's way.
    assert.ok(p.x < up.way[0].x - 1e-3 || Math.hypot(p.x - next.x, p.z - next.z) >= 0.46, `into the neighbour at ${p.x.toFixed(2)}, ${p.z.toFixed(2)}`);
    assert.ok(p.z < chair.front || Math.abs(p.x - seat.x) > chair.side + 0.1, `through the chair at ${p.x.toFixed(2)}, ${p.z.toFixed(2)}`);
  }
  assert.equal(standingAtDesk({ ...seat, x: 5 }, desks), null, 'an office of its own');
  assert.equal(standingAtDesk({ ...seat, pose: 'stand' }, desks), null);
  assert.equal(standingAtDesk({ ...seat, kind: 'lounge' }, desks), null);
});

test('the chair stays back until its owner has left it, or sits down again', () => {
  const seat = deskSeat(desks[0], room);
  const board: Spot = { x: -3, z: 0, kind: 'waiting', rotationY: 0, pose: 'stand', way: [] };
  const holds = placesKept(new Map([['a', 1000], ['b', 1000], ['gone', 1000]]), new Map([['a', seat], ['b', board]]), desks, 5000);
  assert.deepEqual([...holds.keys()], ['a', 'b']);
  assert.equal(holds.get('a')!.spot.pose, 'stand');
  assert.equal(holds.get('b')!.spot, board, 'who stands already stays there');
  const away = new Map([['a', board]]);
  const back = new Map([['a', seat]]);
  assert.deepEqual(chairsBack(holds, away, 5500), ['a']);
  assert.deepEqual(chairsBack(holds, back, 5500), ['a'], 'standing in front of it');
  assert.deepEqual(chairsBack(holds, away, 6000 + CHAIR_AFTER_MS / 2), ['a'], 'leaving');
  assert.deepEqual(chairsBack(holds, back, 6001), [], 'sits down again');
  assert.deepEqual(chairsBack(holds, away, 6000 + CHAIR_AFTER_MS), []);
  assert.equal(nextHoldChange(holds, 5000), 6000);
  assert.equal(nextHoldChange(holds, 6000), 6000 + CHAIR_AFTER_MS);
  assert.equal(nextHoldChange(holds, 9000), null);
  assert.equal(holdsAt(holds, 5500), holds);
  assert.deepEqual([...holdsAt(holds, 6000).keys()], ['a']);
});

test('a seat that stays where it is: its owner keeps it for the gesture, sits on, and no chair rolls', () => {
  const seat = deskSeat(desks[0], room);
  const other = deskSeat(desks[1], room);
  const holds = placesKept(new Map([['a', 1000], ['b', 1000]]), new Map([['a', seat], ['b', other]]), desks, 5000, new Set(['a']));
  assert.deepEqual(holds.get('a'), { spot: seat, until: 6000, chairUntil: null });
  assert.equal(holds.get('b')!.spot.pose, 'stand', 'everybody else gets up');
  assert.deepEqual(chairsBack(holds, new Map(), 5500), ['b']);
});

test('news: rework, failure and arrival once each, nothing on opening', () => {
  const a = team([thread('t1', 'codex', 'REVIEWING')]);
  const b = team([thread('t1', 'codex', 'REWORKING')]);
  assert.deepEqual(startedBetween(a, b), { rework: ['codex'], failed: [], arrived: [] });
  assert.deepEqual(startedBetween(b, b), { rework: [], failed: [], arrived: [] });
  assert.deepEqual(startedBetween(null, b), { rework: [], failed: [], arrived: [] });
  const failed = b.map(m => (m.id === 'codex' ? { ...m, activity: 'waitingUser' as const, phase: 'failed' as const } : m));
  assert.deepEqual(startedBetween(b, failed).failed, ['codex']);
  assert.deepEqual(startedBetween(failed, failed.map(m => ({ ...m }))).failed, [], 'only when it happens, not on every snapshot after');
  const gone = b.map(m => (m.id === 'gemini' ? { ...m, activity: 'absent' as const } : m));
  assert.deepEqual(startedBetween(gone, b).arrived, ['gemini']);
  // Around a dropped connection nothing is news, whichever side of it a snapshot is on.
  const off = team([thread('t1', 'codex', 'REVIEWING')], false);
  const nothing = { rework: [], failed: [], arrived: [] };
  assert.deepEqual(startedBetween(off, failed), nothing);
  assert.deepEqual(startedBetween(a, off.map(m => ({ ...m, phase: 'failed' as const }))), nothing);
});

test('sweat: whoever failed, never more than six drops at once', () => {
  const failed = team([thread('t2', 'gemini', 'RUNNING')]).map(m => (m.id === 'codex' ? { ...m, activity: 'waitingUser' as const, phase: 'failed' as const } : m));
  assert.deepEqual([...sweatingOf(failed, new Set())], ['codex']);
  const crowd = Array.from({ length: 9 }, (_, i) => ({ ...failed.find(m => m.id === 'codex')!, id: 'm' + i }));
  assert.equal(sweatingOf(crowd, new Set()).size, MAX_SWEATING);
  assert.equal(worriedOf(crowd, new Set()).size, 9, 'but all of them look worried');
  assert.deepEqual([...worriedOf(failed, new Set())], ['codex']);
});

test('payday: a hop only for difficulty 3 without a rework', () => {
  const pay = (agentId: string, baseTier: 1 | 2 | 3, reworkCount: number) =>
    ({ id: 1, kind: 'salary', createdAt: 1, agentId, gross: 300, memberDelta: 240, treasuryDelta: 60, salary: { runId: 'r', taskId: 't', sessionId: 's', taskTitle: 'x', baseTier, reworkCount, finalTier: 3 } }) as LedgerEntry;
  assert.deepEqual(cleanPaydays([pay('a', 3, 0), pay('b', 3, 1), pay('c', 2, 0), pay('a', 3, 0)]), ['a']);
  assert.deepEqual(cleanPaydays([{ id: 2, kind: 'purchase', createdAt: 1, agentId: 'a', gross: 0, memberDelta: -10, treasuryDelta: 0 } as LedgerEntry]), []);
});

test('audience: the nearest few, never the one it is about, nobody who is busy or far away', () => {
  const places = new Map([['me', { x: 0, z: 0 }], ['a', { x: 1, z: 0 }], ['b', { x: 0, z: 2 }], ['c', { x: 3, z: 0 }], ['d', { x: 0, z: 3.5 }], ['far', { x: AUDIENCE_REACH + 1, z: 0 }]]);
  assert.deepEqual(audienceOf('me', places), ['a', 'b', 'c']);
  assert.deepEqual(audienceOf('me', places, new Set(['a'])), ['b', 'c', 'd']);
  assert.equal(audienceOf('me', places).length, AUDIENCE);
  assert.deepEqual(audienceOf('nobody', places), []);
});

test('offline: a 「…」 on everybody in the room and no other chip', () => {
  const off = team([thread('t1', 'codex', 'RUNNING')], false);
  assert.deepEqual(persistentMoods(off, 730, [], new Set(), new Set()), ['claude', 'codex', 'gemini'].map(memberId => ({ memberId, mood: 'offline' })));
  assert.ok(persistentMoods(team([thread('t1', 'codex', 'RUNNING')]), 600, [], new Set(), new Set()).every(c => c.mood !== 'offline'));
});

test('test switch: only well-formed entries, at most twenty', () => {
  const ok = { id: 'codex', cue: 'glance', to: 'qwen', afterMs: 4000 };
  assert.deepEqual(cuesOverride(undefined), []);
  assert.deepEqual(cuesOverride({ __AO_OFFICE3D_CUES__: [ok, { id: 'a', cue: 'sweat', afterMs: 0 }] }), [ok, { id: 'a', cue: 'sweat', afterMs: 0 }]);
  for (const bad of [null, { ...ok, id: '' }, { ...ok, cue: 'dance' }, { ...ok, afterMs: 1.5 }, { ...ok, afterMs: -1 }, { ...ok, afterMs: 60_001 }]) {
    assert.deepEqual(cuesOverride({ __AO_OFFICE3D_CUES__: [bad] }), [], JSON.stringify(bad));
  }
  assert.equal(cuesOverride({ __AO_OFFICE3D_CUES__: Array(30).fill(ok) }).length, 20);
});
