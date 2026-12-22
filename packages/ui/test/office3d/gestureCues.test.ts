import assert from 'node:assert/strict';
import test from 'node:test';
import type { AgentInfo, LedgerEntry, ThreadNode } from '@agent-office/shared';
import { factsBetween, persistentMoods } from '../../src/office3d/logic/bubbles.ts';
import {
  AUDIENCE, AUDIENCE_REACH, CUE_SLOT_MS, DONE_HOLD_MS, DONE_STEP_MS, MAX_DONE, MAX_LOOKING, MAX_SWEATING, MAX_WAVING, audienceOf, cleanPaydays, cuesOverride, doneBetween, doneGesture, doneHolds, lastingCues, startedBetween, sweatingOf,
} from '../../src/office3d/logic/gestureCues.ts';
import { deriveMembers, type OfficeMember } from '../../src/office3d/logic/members.ts';
import { GESTURE_SECONDS } from '../../src/office3d/scene/gestures.ts';

const agents = ['claude', 'codex', 'gemini'].map(id => ({ id, name: id, displayName: id, installed: true, status: 'IDLE' }) as unknown as AgentInfo);
const thread = (id: string, agentId: string, status: ThreadNode['status'], updatedAt = 1) =>
  ({ id, sessionId: 's', runId: 'r', agentId, agentName: agentId, title: `任务 ${id}`, status, updatedAt, progress: 0, latestLine: '' }) as unknown as ThreadNode;
const team = (threads: ThreadNode[], connected = true): OfficeMember[] =>
  deriveMembers({ agents, threads, supervisorAgentId: 'claude', planStatus: 'EXECUTING', signals: { actions: [], byThread: new Map() }, connected });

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
  assert.ok(DONE_HOLD_MS >= GESTURE_SECONDS.pump * 1000 + 100);
  const seen = new Set(Array.from({ length: 40 }, (_, i) => doneGesture('codex', 't' + i)));
  assert.deepEqual([...seen].sort(), ['pump', 'stretch']);
});

test('news: rework, failure and arrival once each, nothing on opening', () => {
  const a = team([thread('t1', 'codex', 'REVIEWING')]);
  const b = team([thread('t1', 'codex', 'REWORKING')]);
  assert.deepEqual(startedBetween(a, b), { rework: ['codex'], failed: [], arrived: [] });
  assert.deepEqual(startedBetween(b, b), { rework: [], failed: [], arrived: [] });
  assert.deepEqual(startedBetween(null, b), { rework: [], failed: [], arrived: [] });
  const failed = b.map(m => (m.id === 'codex' ? { ...m, activity: 'waitingUser' as const, phase: 'failed' as const } : m));
  assert.deepEqual(startedBetween(b, failed).failed, ['codex']);
  const gone = b.map(m => (m.id === 'gemini' ? { ...m, activity: 'absent' as const } : m));
  assert.deepEqual(startedBetween(gone, b).arrived, ['gemini']);
});

test('sweat: whoever failed, never more than six drops at once', () => {
  const failed = team([thread('t2', 'gemini', 'RUNNING')]).map(m => (m.id === 'codex' ? { ...m, activity: 'waitingUser' as const, phase: 'failed' as const } : m));
  assert.deepEqual([...sweatingOf(failed, new Set())], ['codex']);
  const crowd = Array.from({ length: 9 }, (_, i) => ({ ...failed.find(m => m.id === 'codex')!, id: 'm' + i }));
  assert.equal(sweatingOf(crowd, new Set()).size, MAX_SWEATING);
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

test('waving and looking over: every 20 to 40 seconds each, few at a time, never two starting together, over within the slot', () => {
  const members = Array.from({ length: 20 }, (_, i) => ({
    id: 'm' + i, activity: i < 10 ? 'waitingUser' as const : i < 16 ? 'waitingColleague' as const : 'working' as const, waitingForId: i < 15 ? 'm19' : undefined,
  }));
  const last = new Map<string, number>();
  const count = new Map<string, number>();
  for (let slot = 0; slot < 400; slot++) {
    const cues = lastingCues(members, slot);
    const waves = cues.filter(c => c.gesture === 'wave');
    const looks = cues.filter(c => c.gesture === 'glance');
    assert.ok(waves.length <= MAX_WAVING && looks.length <= MAX_LOOKING);
    assert.equal(new Set(waves.map(c => c.at)).size, waves.length);
    for (const c of cues) {
      const i = Number(c.id.slice(1));
      assert.ok(c.gesture === 'wave' ? i < 10 : i >= 10 && i < 15 && c.to === 'm19', `${c.id} ${c.gesture}`);
      assert.ok(c.at >= slot * CUE_SLOT_MS && c.at + GESTURE_SECONDS[c.gesture] * 1000 <= (slot + 1) * CUE_SLOT_MS);
      if (last.has(c.id)) assert.ok(slot - last.get(c.id)! >= 2, `${c.id} again after ${slot - last.get(c.id)!} slots`);
      last.set(c.id, slot);
      count.set(c.id, (count.get(c.id) ?? 0) + 1);
    }
    assert.deepEqual(lastingCues([...members].reverse(), slot), cues, 'the order of the members does not matter');
  }
  for (let i = 0; i < 15; i++) assert.ok((count.get('m' + i) ?? 0) > 20, `m${i} has their turn`);
  // Alone, a turn comes at least every 40 seconds.
  let gap = 0;
  for (let slot = 0; slot < 40; slot++) {
    gap = lastingCues([members[0]], slot).length ? 0 : gap + 1;
    assert.ok(gap < 4);
  }
});

test('offline: a 「…」 on everybody in the room and no other chip', () => {
  const off = team([thread('t1', 'codex', 'RUNNING')], false);
  assert.deepEqual(persistentMoods(off, 730, []), ['claude', 'codex', 'gemini'].map(memberId => ({ memberId, mood: 'offline' })));
  assert.ok(persistentMoods(team([thread('t1', 'codex', 'RUNNING')]), 600, []).every(c => c.mood !== 'offline'));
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
