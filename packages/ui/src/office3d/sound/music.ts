// The record player of the music corner (block U10): while somebody listens there and sounds are on, a slow music-box
// tune, one soft note at a time. Off, hidden or without focus the engine drops the notes like every other sound.
// Pure apart from the timer that is handed in; test/office3d/music.test.ts.
import type { CueName } from './cues.ts';

export const NOTE_MS = 600;
const PAUSE_MS = 2400;
const NOTES: Readonly<Record<string, CueName>> = { c: 'music-c', d: 'music-d', e: 'music-e', g: 'music-g', a: 'music-a' };
/** Two phrases on five notes that go well in any order; a dot is a rest. */
export const TUNE = ['e.g.a.g.e.d.c...', 'g.a.e.g.d.e.c...'] as const;

/** What sounds at each step, and how long until the next one. */
export function tuneStep(step: number): { cue: CueName | null; wait: number } {
  const steps = TUNE.join('');
  const i = step % steps.length;
  return { cue: NOTES[steps[i]] ?? null, wait: i === steps.length - 1 ? NOTE_MS + PAUSE_MS : NOTE_MS / 2 };
}

/** Plays until the returned function is called. */
export function startTune(play: (cue: CueName) => unknown, timer: { set: (fn: () => void, ms: number) => number; clear: (id: number) => void }): () => void {
  let step = 0;
  let id = 0;
  const next = () => {
    const { cue, wait } = tuneStep(step++);
    if (cue) play(cue);
    id = timer.set(next, wait);
  };
  next();
  return () => timer.clear(id);
}
