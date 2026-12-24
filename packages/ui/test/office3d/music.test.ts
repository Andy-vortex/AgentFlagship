// The tune of the music corner (block U10): sound/music.ts.
import assert from 'node:assert/strict';
import test from 'node:test';
import { CUES, cueLength, type CueName } from '../../src/office3d/sound/cues.ts';
import { createSoundEngine } from '../../src/office3d/sound/engine.ts';
import { TUNE, startTune, tuneStep } from '../../src/office3d/sound/music.ts';

const STEPS = TUNE.join('').length;

test('the tune: soft single notes, a rest between them, a breath at the end, then again from the start', () => {
  const cues = Array.from({ length: STEPS }, (_, i) => tuneStep(i));
  assert.ok(cues.filter(s => s.cue).length >= 12);
  assert.equal(new Set(cues.flatMap(s => (s.cue ? [s.cue] : []))).size, 5, 'all five notes');
  for (const s of cues) if (s.cue) for (const n of CUES[s.cue].notes) assert.ok(typeof n.peak === 'number' && n.peak <= 0.06 && n.wave !== 'noise', 'quieter than every other sound');
  assert.ok(cues.at(-1)!.wait > 4 * cues[0].wait);
  assert.deepEqual(tuneStep(STEPS), tuneStep(0));
  assert.ok(cueLength(CUES['music-c']) > 0.5, 'notes ring into each other');
});

test('it plays until stopped, and nothing is left running', () => {
  let queue: Array<{ id: number; fn: () => void }> = [];
  let ids = 0;
  const played: CueName[] = [];
  const stop = startTune(cue => played.push(cue), { set: fn => (queue.push({ id: ++ids, fn }), ids), clear: id => { queue = queue.filter(q => q.id !== id); } });
  for (let i = 0; i < 2 * STEPS; i++) queue.shift()!.fn();
  assert.equal(queue.length, 1, 'one timer at a time');
  assert.equal(played.length, 2 * Array.from({ length: STEPS }, (_, i) => tuneStep(i)).filter(s => s.cue).length + 1);
  stop();
  assert.equal(queue.length, 0);
});

test('sounds are off, at zero, or nobody looks: the tune is not heard either, and no audio is even opened', () => {
  let opened = 0;
  let clock = 0;
  const engine = createSoundEngine({
    createContext: () => { opened++; return null as never; }, now: () => clock, random: () => 0.5, setTimer: () => 0, clearTimer: () => {},
  });
  const heard = () => {
    let queue: Array<() => void> = [];
    const played: boolean[] = [];
    const stop = startTune(cue => played.push(engine.play(cue)), { set: fn => (queue.push(fn), queue.length), clear: () => { queue = []; } });
    for (let i = 0; i < STEPS; i++) {
      clock += 5000;
      queue.shift()!();
    }
    stop();
    assert.ok(played.length >= 12);
    return played.some(Boolean);
  };
  const seen = { pageVisible: true, viewVisible: true, inView: true, unlocked: true };
  engine.setConditions(seen as never);
  for (const settings of [{ on: false, volume: 50 }, { on: true, volume: 0 }]) {
    engine.setSettings(settings);
    assert.equal(heard(), false);
  }
  assert.equal(opened, 0);
  engine.setSettings({ on: true, volume: 50 });
  heard();
  assert.ok(opened > 0, 'the check above is a real one: with sounds on the tune does ask for audio');
  engine.dispose();
});
