// When the 3D office draws a picture (logic/framePace.ts): every frame while something moves, a few a second for as long
// as anything in the room lives, none when nothing does. Counted over the frames of a pretended screen.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { AWAKE_FPS, AWAKE_MS, FramePace, GENTLE_FPS, QUIET_FPS, type PaceState, type PaceStep } from '../../src/office3d/logic/framePace.ts';
import { SLOW_FRAME_MS } from '../../src/office3d/logic/quality.ts';
import type { ModelCache } from '../../src/office3d/scene/modelCache.ts';
import { TYPING_RATE } from '../../src/office3d/scene/personMotion.ts';
import { SceneRuntime } from '../../src/office3d/scene/sceneContext.ts';

const LIVELY: PaceState = { busy: false, gentle: false, alive: true, simplest: false, reducedMotion: false };
const idle = JSON.parse(readFileSync(new URL('../../../../scripts/office3d-budget.json', import.meta.url), 'utf8')).idle as { picturesPerSecond: number };

/** A screen with `hz` frames a second. */
function screen(hz = 60) {
  const pace = new FramePace();
  let frame = 0;
  pace.wake(0);
  const run = (seconds: number, more: Partial<PaceState> = {}): PaceStep[] => Array.from({ length: Math.round(seconds * hz) }, () => pace.next((++frame * 1000) / hz, { ...LIVELY, ...more }));
  return { pace, run, now: () => (frame * 1000) / hz };
}
const drawn = (steps: PaceStep[]) => steps.filter(s => s.draw).length;
const modes = (steps: PaceStep[]) => [...new Set(steps.map(s => s.mode))];

test('an office left alone goes on at the low rate for as long as it is open, on every kind of screen', () => {
  for (const hz of [50, 60, 75, 120, 144, 165]) {
    const s = screen(hz);
    const awake = s.run(AWAKE_MS / 1000 - 0.1);
    assert.deepEqual(modes(awake), ['awake']);
    s.run(0.2);
    for (let minute = 0; minute < 10; minute++) {
      const steps = s.run(60);
      assert.deepEqual(modes(steps), ['quiet'], `${hz} Hz, minute ${minute}`);
      assert.ok(steps.every(step => step.animate));
      const n = drawn(steps) / 60;
      assert.ok(n >= QUIET_FPS * 0.8 && n <= idle.picturesPerSecond, `${hz} Hz: ${n} pictures a second`);
    }
  }
});

test('on a 60 Hz screen the pictures come evenly: 20, 15 and 30 a second', () => {
  const s = screen();
  assert.equal(drawn(s.run(10)), 10 * AWAKE_FPS);
  s.run(10);
  assert.equal(drawn(s.run(10)), 10 * QUIET_FPS);
  assert.equal(drawn(s.run(10, { busy: true, gentle: true })), 10 * GENTLE_FPS);
  s.run(1);
  const gaps: number[] = [];
  let since = 0;
  for (const step of s.run(10)) {
    since++;
    if (step.draw) { gaps.push(since); since = 0; }
  }
  assert.deepEqual([...new Set(gaps.slice(1))], [4]);
  assert.ok(QUIET_FPS / (TYPING_RATE * 1.15) >= 4, 'four pictures of the quickest typing');
});

test('something moves: every frame, and back to the low rate the moment it stops', () => {
  const s = screen();
  s.run(20);
  assert.equal(drawn(s.run(3, { busy: true })), 180);
  const after = s.run(2);
  assert.deepEqual(modes(after), ['quiet']);
  assert.equal(after.slice(0, 3).some(step => step.draw), false, 'the first one comes in its turn');
  assert.equal(drawn(after), 2 * QUIET_FPS);
  s.pace.wake(s.now());
  assert.equal(drawn(s.run(5)), 5 * AWAKE_FPS);
});

test('nothing alive, or the simplest picture: rest after a while; reduced motion: rest at once', () => {
  for (const more of [{ alive: false }, { simplest: true }]) {
    const s = screen();
    assert.ok(drawn(s.run(AWAKE_MS / 1000 - 0.1, more)) > 200);
    s.run(0.2, more);
    const steps = s.run(600, more);
    assert.equal(drawn(steps), 0, JSON.stringify(more));
    assert.ok(steps.every(step => step.mode === 'rest' && !step.animate));
    assert.equal(drawn(s.run(1, { ...more, busy: true })), 60, 'whoever walks is drawn');
    s.pace.wake(s.now());
    assert.equal(drawn(s.run(1, more)), AWAKE_FPS);
  }
  const still = screen();
  const steps = still.run(30, { reducedMotion: true });
  assert.equal(drawn(steps), 0);
  assert.ok(steps.every(step => !step.animate));
  assert.equal(drawn(still.run(1, { reducedMotion: true, busy: true })), 60);
});

test('only the full rate says how fast the machine is: a low rate, a gentle one or a hidden view never makes it look slow', () => {
  const s = screen();
  const times: number[] = [];
  const run = (seconds: number, more?: Partial<PaceState>) => times.push(...s.run(seconds, more).flatMap(step => step.averageMs ?? []));
  run(120);
  run(30, { busy: true, gentle: true });
  run(30, { simplest: true });
  assert.deepEqual(times, [], 'nothing measured');
  // Short walks with long rests between them: the rests are in none of the averages.
  for (let i = 0; i < 40; i++) {
    run(0.4, { busy: true });
    run(3);
    if (i % 5 === 0) {
      s.run(200, { busy: false });
      s.pace.begin();
    }
  }
  assert.ok(times.length >= 15, `${times.length} averages`);
  assert.ok(times.every(ms => Math.abs(ms - 1000 / 60) < 0.01), `${Math.max(...times)} ms`);
  // The view was hidden in the middle of a walk.
  s.run(0.5, { busy: true });
  const hidden = new FramePace();
  let now = 0;
  const walk = (n: number) => Array.from({ length: n }, () => hidden.next((now += 1000 / 60), { ...LIVELY, busy: true }).averageMs ?? []).flat();
  walk(40);
  now += 60_000;
  hidden.begin();
  assert.ok(walk(60).every(ms => ms < 17));
  // And a machine that is slow is still found out.
  const slow = screen(20);
  assert.ok(slow.run(5, { busy: true }).some(step => step.averageMs !== null && step.averageMs > SLOW_FRAME_MS));
});

test('a room is alive with somebody in it, or with anything that moves by itself, and not a moment longer', () => {
  const runtime = new SceneRuntime({} as ModelCache, false);
  assert.equal(runtime.alive, false);
  runtime.people.set('a', {} as never);
  assert.equal(runtime.alive, true);
  runtime.people.delete('a');
  for (const id of ['pets', 'falling']) runtime.setLiving(id, true);
  runtime.setLiving('pets', false);
  assert.equal(runtime.alive, true);
  runtime.setLiving('falling', false);
  assert.equal(runtime.alive, false);
  assert.equal(runtime.busy, false, 'and asks for no frame of its own');
});
