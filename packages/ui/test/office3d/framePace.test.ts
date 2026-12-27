// When the 3D office draws a picture (logic/framePace.ts): every frame while something moves, a few a second for as long
// as anything in the room lives, none when nothing does. Counted over the frames of a pretended screen.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { AWAKE_FPS, AWAKE_MS, FramePace, GENTLE_FPS, LEAST_FPS, MAX_CALLS_PER_SECOND, QUIET_FPS, QUIET_SHARE, type PaceState, type PaceStep } from '../../src/office3d/logic/framePace.ts';
import { SLOW_FRAME_MS } from '../../src/office3d/logic/quality.ts';
import { TYPING_RATE } from '../../src/office3d/scene/personMotion.ts';

const LIVELY: PaceState = { busy: false, gentle: false, alive: true, simplest: false, canLower: true, reducedMotion: false };
const idle = JSON.parse(readFileSync(new URL('../../../../scripts/office3d-budget.json', import.meta.url), 'utf8')).idle as { picturesPerSecond: number; drawCallsPerSecond: number };

/** A screen with `hz` frames a second. */
function screen(hz = 60, pace = new FramePace()) {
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

/** An office left alone on a machine that takes `ms` for a picture of `calls` draw calls; what it settles at, second by second. */
function machine(ms: () => number, { software = false, calls = 75, lowered = () => {} } = {}) {
  const s = screen(60, new FramePace(software));
  let left = 2;
  const second = (more: Partial<PaceState> = {}) => {
    let pictures = 0;
    for (let i = 0; i < 60; i++) {
      const [step] = s.run(1 / 60, { canLower: left > 0, ...more });
      if (step.tooDear) { left--; lowered(); }
      if (!step.draw) continue;
      pictures++;
      s.pace.drew(calls);
      if (step.mode !== 'full') s.pace.took(ms());
    }
    return pictures;
  };
  return { ...s, second, seconds: (n: number, more?: Partial<PaceState>) => Array.from({ length: n }, () => second(more)), left: () => left };
}

test('being alive costs so much and no more: a dearer picture comes less often, then in a lower quality, then not at all', () => {
  for (const [ms, fps, steps] of [[1, 15, 0], [9.9, 15, 0], [12, 10, 0], [18, 7.5, 0], [21, 0, 2], [350, 0, 2]] as const) {
    let lowered = 0;
    const m = machine(() => ms, { lowered: () => { lowered++; } });
    m.seconds(60);
    const n = m.seconds(60).reduce((a, b) => a + b, 0) / 60;
    assert.ok(Math.abs(n - fps) < 0.2, `${ms} ms: ${n} pictures a second, not ${fps}`);
    assert.ok((n * ms) / 1000 <= QUIET_SHARE + 0.003, `${ms} ms: ${n * ms} ms of a second`);
    assert.equal(lowered, steps, `${ms} ms: quality lowered`);
  }
  // A lower quality that helps: it goes on.
  let ms = 40;
  const m = machine(() => ms, { lowered: () => { ms = 15; } });
  m.seconds(60);
  assert.deepEqual([m.left(), m.seconds(4).every(n => n === 7 || n === 8 || n === 10)], [1, true]);
});

test('a machine at the edge does not go to and fro, one that was only busy for a while comes back', () => {
  const near = [9, 11, 9, 11, 11, 9];
  let i = 0;
  const m = machine(() => near[Math.floor(i++ / 45) % near.length]);
  m.seconds(AWAKE_MS / 1000 + 10);
  assert.deepEqual([...new Set(m.seconds(300))], [10], 'once slower it stays there');
  let ms = 400;
  const busy = machine(() => ms);
  busy.seconds(60);
  assert.equal(busy.second(), 0);
  ms = 2;
  assert.equal(busy.seconds(60).reduce((a, b) => a + b), 0, 'nothing is drawn, so nothing is known');
  busy.pace.wake(busy.now());
  busy.seconds(20);
  assert.deepEqual([...new Set(busy.seconds(30))], [QUIET_FPS], 'after the next change it is cheap again');
});

test('a renderer in software rests after the last change as it did, and only its own pictures show that it need not', () => {
  const m = machine(() => 14, { software: true });
  assert.deepEqual([...new Set(m.seconds(14))], [AWAKE_FPS]);
  m.seconds(2);
  for (let again = 0; again < 3; again++) {
    assert.equal(m.seconds(60).reduce((a, b) => a + b), 0);
    m.pace.wake(m.now());
    m.seconds(17);
  }
  assert.equal(m.left(), 2, 'no lower picture either');
  const quick = machine(() => 1, { software: true });
  quick.seconds(20);
  assert.equal(quick.second(), QUIET_FPS);
});

test('a heavy office is drawn less often: its draw calls never pass the most a second, and it rests rather than stutter', () => {
  assert.equal(MAX_CALLS_PER_SECOND, idle.drawCallsPerSecond);
  assert.ok(LEAST_FPS >= 2 * TYPING_RATE * 1.15, 'two pictures of the quickest typing at least');
  for (const hz of [60, 144, 165]) {
    for (let calls = 20; calls <= 260; calls += 8) {
      const s = screen(hz);
      s.pace.drew(calls);
      s.run(AWAKE_MS / 1000 + 1);
      const n = drawn(s.run(60)) / 60;
      assert.ok(n * calls <= MAX_CALLS_PER_SECOND * 1.001 + calls / 60, `${hz} Hz, ${calls} calls: ${n * calls} a second`);
      if (calls > MAX_CALLS_PER_SECOND / LEAST_FPS) assert.equal(n, 0, `${calls} calls`);
      else assert.ok(n >= LEAST_FPS * 0.88, `${hz} Hz, ${calls} calls: ${n} pictures a second`);
    }
  }
});
