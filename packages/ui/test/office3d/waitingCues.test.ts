// People who wait move in bursts with long rests in between, so the office does not draw all the time (block SW-F-R, A
// and B). Everything runs on a clock of its own: no test here waits for or measures real time.
import assert from 'node:assert/strict';
import test from 'node:test';
import * as THREE from 'three';
import {
  AWAY_AFTER_MS, AWAY_GAP_MS, BURST_MS, CUE_GAP_MS, FIRST_CUE_MS, MAX_LOOKING, MAX_WAVING, WaitingCues, burstCues, nextBurstAt, waitingGesture, type WaitingCue, type WaitingMember,
} from '../../src/office3d/logic/waitingCues.ts';
import { GESTURE_SECONDS, GestureRig } from '../../src/office3d/scene/gestures.ts';
import { PersonBody } from '../../src/office3d/scene/personBody.ts';
import { restingAt } from '../../src/office3d/scene/personMotion.ts';
import type { ModelCache } from '../../src/office3d/scene/modelCache.ts';
import { SceneRuntime } from '../../src/office3d/scene/sceneContext.ts';

/** A clock with timers that only moves when told to. */
class Clock {
  now = 1_000_000;
  private next = 1;
  private readonly timers = new Map<number, { at: number; run: () => void }>();
  set = (run: () => void, ms: number) => {
    this.timers.set(this.next, { at: this.now + ms, run });
    return this.next++;
  };
  clear = (id: number) => { this.timers.delete(id); };
  get size() { return this.timers.size; }
  to(time: number) {
    for (;;) {
      const due = [...this.timers].filter(([, t]) => t.at <= time).sort((a, b) => a[1].at - b[1].at || a[0] - b[0])[0];
      if (!due) break;
      this.timers.delete(due[0]);
      this.now = Math.max(this.now, due[1].at);
      due[1].run();
    }
    this.now = time;
  }
}

const crowd = (n = 20): WaitingMember[] => Array.from({ length: n }, (_, i) => ({
  id: 'm' + i, activity: i % 2 ? 'waitingUser' : 'waitingColleague', phase: i % 6 === 1 ? 'failed' : undefined, waitingForId: i % 2 ? undefined : 'boss',
}));

function office(members: WaitingMember[]) {
  const clock = new Clock();
  const played: Array<WaitingCue & { at: number }> = [];
  const team = { members };
  const cues = new WaitingCues({
    now: () => clock.now, setTimer: clock.set, clearTimer: clock.clear, members: () => team.members, busy: () => false,
    play: c => { played.push({ ...c, at: clock.now }); },
  });
  const start = clock.now;
  /** Goes on for `ms`, with a touch of the user every `every` ms (0: none). */
  const go = (ms: number, every = 0) => {
    const end = clock.now + ms;
    if (every) for (let t = clock.now + every; t <= end; t += every) { clock.to(t); cues.touched(); }
    clock.to(end);
  };
  return { clock, cues, played, team, start, go };
}

/** The stretches of time in which somebody moves, and what share of `from`..`to` they take. */
function active(played: ReadonlyArray<{ at: number; gesture: WaitingCue['gesture'] }>, from: number, to: number) {
  const spans: Array<[number, number]> = [];
  for (const c of [...played].sort((a, b) => a.at - b.at)) {
    const end = c.at + GESTURE_SECONDS[c.gesture] * 1000;
    const last = spans.at(-1);
    if (last && c.at <= last[1]) last[1] = Math.max(last[1], end);
    else spans.push([c.at, end]);
  }
  const inside = spans.filter(([a, b]) => b > from && a < to);
  return {
    spans: inside,
    share: inside.reduce((sum, [a, b]) => sum + Math.min(b, to) - Math.max(a, from), 0) / (to - from),
    rests: inside.slice(1).map(([a], i) => a - inside[i][1]),
  };
}

test('a crowd that waits moves less than 6 % of the time, in bursts, and rests most of a minute after each', () => {
  const o = office(crowd());
  o.cues.start();
  const hour = 3_600_000;
  o.go(hour, 10_000);
  const { spans, share, rests } = active(o.played, o.start, o.start + hour);
  assert.ok(share > 0.02 && share < 0.06, `active ${(share * 100).toFixed(1)} % of the time`);
  assert.ok(spans.length >= 55 && spans.length <= 61, `${spans.length} bursts an hour`);
  for (const [a, b] of spans) assert.ok(b - a <= BURST_MS, `${b - a} ms`);
  assert.ok(Math.min(...rests) >= CUE_GAP_MS - BURST_MS - 1, `shortest rest ${Math.min(...rests)} ms`);
  const turns = crowd().map(m => o.played.filter(c => c.id === m.id).length);
  assert.ok(Math.min(...turns) >= 10, `everybody has their turn: ${turns}`);
  o.cues.stop();
  assert.equal(o.clock.size, 0, 'nothing left to run');
});

test('the scene asks for new frames in the bursts only', () => {
  const o = office([{ id: 'gemini', activity: 'waitingUser' }]);
  const runtime = new SceneRuntime({} as ModelCache, false);
  const bones = new Map(['torso', 'head', 'arm-left', 'arm-right', 'leg-left', 'leg-right'].map(n => [n, new THREE.Bone()]));
  const rig = { gestures: new GestureRig(n => bones.get(n) ?? null, []), holder: new THREE.Group() };
  const camera = new THREE.PerspectiveCamera();
  camera.position.set(5, 5, 5);
  const body = new PersonBody('gemini', runtime);
  const spot = { x: 0, z: 0, kind: 'waiting', rotationY: 0, pose: 'stand', way: [] } as const;
  const state = restingAt({ ...spot, way: [] });
  runtime.animate = false;
  o.cues.start();
  let taken = 0;
  let frames = 0;
  const ticks = 10 * 60 * 30;
  for (let i = 0; i < ticks; i++) {
    o.clock.to(o.start + (i * 1000) / 30);
    if (i % 300 === 0) o.cues.touched();
    for (; taken < o.played.length; taken++) body.take({ gesture: o.played[taken].gesture, at: 'user' });
    if (!runtime.busy) continue;
    assert.equal(runtime.gentle, true);
    frames++;
    rig.gestures.reset();
    body.frame(rig, new THREE.Group(), camera, state, { ...spot, way: [] }, { dt: 1 / 30, seconds: i / 30, typing: false, emoting: false, handFull: false });
  }
  assert.ok(taken >= 9, `${taken} waves`);
  assert.ok(frames / ticks < 0.06, `${((frames / ticks) * 100).toFixed(1)} % of the frames`);
});

test('the user is away: the bursts come at least three times less often, and the usual way again when they are back', () => {
  assert.ok(AWAY_GAP_MS >= 3 * CUE_GAP_MS);
  assert.equal(AWAY_AFTER_MS, 120_000);
  const o = office(crowd());
  o.cues.start();
  const bursts = (from: number, to: number) => active(o.played, from, to).spans.map(([a]) => a);
  o.go(600_000, 5000);
  const left = o.clock.now;
  const here = bursts(o.start, left).length;
  o.go(3_600_000);
  const away = bursts(left + AWAY_AFTER_MS, o.clock.now);
  for (let i = 1; i < away.length; i++) assert.ok(away[i] - away[i - 1] >= 3 * CUE_GAP_MS, `${away[i] - away[i - 1]} ms`);
  assert.ok(away.length >= 10 && away.length <= 15, `${away.length} in an hour, ${here} in ten minutes before`);
  assert.ok(active(o.played, left + AWAY_AFTER_MS, o.clock.now).share < 0.017);
  // Back again: soon a greeting, and then as before.
  o.go(100_000);
  const back = o.clock.now;
  o.go(600_000, 5000);
  const again = bursts(back, o.clock.now);
  assert.ok(again[0] - back <= CUE_GAP_MS, `the first after ${again[0] - back} ms`);
  for (let i = 1; i < again.length; i++) assert.ok(again[i] - again[i - 1] <= CUE_GAP_MS + 1000);
});

test('when the next burst is due', () => {
  assert.equal(nextBurstAt({ since: 5, last: null, input: 0 }), 5 + FIRST_CUE_MS);
  assert.equal(nextBurstAt({ since: 5, last: 1000, input: 1000 }), 1000 + CUE_GAP_MS);
  const input = 1000 + CUE_GAP_MS - AWAY_AFTER_MS;
  assert.equal(nextBurstAt({ since: 5, last: 1000, input }), 1000 + AWAY_GAP_MS, 'away by then');
  assert.equal(nextBurstAt({ since: 5, last: 1000, input: input + 1 }), 1000 + CUE_GAP_MS);
});

test('a burst: a few, those who have waited longest for their turn, never two starting together', () => {
  const members = crowd();
  const last = new Map<string, number>();
  const count = new Map<string, number>();
  for (let i = 0; i < 60; i++) {
    const cues = burstCues(members, last);
    assert.deepEqual(burstCues([...members].reverse(), last), cues, 'the order of the members does not matter');
    const looks = cues.filter(c => c.gesture === 'glance');
    assert.equal(looks.length, MAX_LOOKING);
    assert.equal(cues.length - looks.length, MAX_WAVING);
    assert.equal(new Set(cues.map(c => c.after)).size, cues.length);
    for (const c of cues) {
      assert.ok(c.after + GESTURE_SECONDS[c.gesture] * 1000 <= BURST_MS, `${c.gesture} ends at ${c.after + GESTURE_SECONDS[c.gesture] * 1000}`);
      last.set(c.id, i * CUE_GAP_MS + c.after);
      count.set(c.id, (count.get(c.id) ?? 0) + 1);
    }
  }
  const turns = members.map(m => count.get(m.id) ?? 0);
  // 10 of each kind: 60 bursts of three looks and two waves.
  members.forEach((m, i) => assert.equal(turns[i], m.activity === 'waitingUser' ? 12 : 18, `everybody has their turn: ${turns}`));
});

test('whoever failed is sorry, whoever waits for an answer waves, whoever waits for a colleague looks at them, the others do nothing', () => {
  assert.deepEqual(waitingGesture({ id: 'a', activity: 'waitingUser', phase: 'failed' }), { gesture: 'sorry' });
  assert.deepEqual(waitingGesture({ id: 'a', activity: 'waitingUser' }), { gesture: 'wave' });
  assert.deepEqual(waitingGesture({ id: 'a', activity: 'waitingColleague', waitingForId: 'b' }), { gesture: 'glance', to: 'b' });
  assert.equal(waitingGesture({ id: 'a', activity: 'waitingColleague' }), null);
  assert.equal(waitingGesture({ id: 'a', activity: 'working' }), null);
});

test('whoever got their answer in the meantime does not wave any more, and stopping ends a burst under way', () => {
  const o = office([{ id: 'a', activity: 'waitingUser' }, { id: 'b', activity: 'waitingUser' }]);
  o.cues.start();
  o.go(FIRST_CUE_MS + 100);
  assert.equal(o.played.length, 1);
  const second = ['a', 'b'].find(id => id !== o.played[0].id)!;
  o.team.members = o.team.members.map(m => (m.id === second ? { ...m, activity: 'working' } : m));
  o.go(5000);
  assert.equal(o.played.length, 1);
  o.team.members = [{ id: 'a', activity: 'waitingUser' }, { id: 'b', activity: 'waitingUser' }];
  o.clock.to(o.start + FIRST_CUE_MS + CUE_GAP_MS + 100);
  assert.equal(o.played.length, 2);
  o.cues.stop();
  o.go(600_000);
  assert.equal(o.played.length, 2);
  // Beginning to wait again does not make up for what was missed.
  o.cues.touched();
  o.cues.start();
  assert.equal(o.clock.size, 1);
});
