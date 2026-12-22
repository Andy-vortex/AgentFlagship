// The tune of the music corner (block U10): sound/music.ts.
import assert from 'node:assert/strict';
import test from 'node:test';
import { CUES, cueLength, type CueName } from '../../src/office3d/sound/cues.ts';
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
