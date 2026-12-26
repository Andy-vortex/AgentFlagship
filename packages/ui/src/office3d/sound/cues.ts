// Synthesized office sound cue parameters and pure helpers (no DOM, no React).
import type { LedgerAnnouncement } from '../../world/store.ts';

export type CueName = 'salary' | 'purchase' | 'milestone' | 'greet' | 'door' | 'typing' | MusicNote;
/** One soft note of the music corner's tune (music.ts, block U10). */
export type MusicNote = 'music-c' | 'music-d' | 'music-e' | 'music-g' | 'music-a';

const musicNote = (hz: number): CueSpec => ({
  minGapMs: 100,
  lowpassHz: 2400,
  notes: [
    { wave: 'sine', hz, at: 0, attack: 0.012, decay: 0.8, peak: 0.055 },
    { wave: 'triangle', hz: hz * 2, at: 0, attack: 0.012, decay: 0.3, peak: 0.012 },
  ],
});

export interface NoteSpec {
  wave: 'sine' | 'triangle' | 'noise';
  hz?: number;
  hzTo?: number;
  glide?: number;
  bandHz?: number | [number, number];
  q?: number;
  at: number;
  attack: number;
  decay: number;
  peak: number | [number, number];
}

export interface CueSpec {
  minGapMs: number;
  lowpassHz?: number;
  notes: NoteSpec[];
}

export const CUES: Record<CueName, CueSpec> = {
  salary: {
    minGapMs: 600,
    notes: [
      { wave: 'sine', hz: 1046.5, at: 0, attack: 0.005, decay: 0.18, peak: 0.2 },
      { wave: 'sine', hz: 1567.98, at: 0.07, attack: 0.005, decay: 0.3, peak: 0.16 },
      { wave: 'triangle', hz: 3135.96, at: 0.07, attack: 0.005, decay: 0.12, peak: 0.03 },
    ],
  },
  purchase: {
    minGapMs: 250,
    notes: [
      { wave: 'sine', hz: 260, hzTo: 720, glide: 0.07, at: 0, attack: 0.004, decay: 0.14, peak: 0.22 },
      { wave: 'sine', hz: 1318.51, at: 0.06, attack: 0.004, decay: 0.08, peak: 0.06 },
    ],
  },
  milestone: {
    minGapMs: 4000,
    lowpassHz: 2800,
    notes: [
      { wave: 'triangle', hz: 523.25, at: 0, attack: 0.012, decay: 0.22, peak: 0.14 },
      { wave: 'triangle', hz: 659.25, at: 0.12, attack: 0.012, decay: 0.22, peak: 0.14 },
      { wave: 'triangle', hz: 783.99, at: 0.24, attack: 0.012, decay: 0.22, peak: 0.14 },
      { wave: 'triangle', hz: 1046.5, at: 0.36, attack: 0.015, decay: 0.45, peak: 0.12 },
    ],
  },
  greet: {
    minGapMs: 1500,
    notes: [
      { wave: 'sine', hz: 880, at: 0, attack: 0.006, decay: 0.12, peak: 0.14 },
      { wave: 'sine', hz: 1174.66, at: 0.09, attack: 0.006, decay: 0.18, peak: 0.12 },
    ],
  },
  door: {
    minGapMs: 800,
    notes: [
      { wave: 'noise', bandHz: 1800, q: 1.2, at: 0, attack: 0.002, decay: 0.04, peak: 0.1 },
      { wave: 'sine', hz: 190, hzTo: 130, glide: 0.09, at: 0, attack: 0.004, decay: 0.12, peak: 0.1 },
    ],
  },
  typing: {
    minGapMs: 70,
    notes: [
      { wave: 'noise', bandHz: [3200, 4200], q: 2, at: 0, attack: 0.002, decay: 0.025, peak: [0.035 * 0.7, 0.035] },
    ],
  },
  'music-c': musicNote(523.25),
  'music-d': musicNote(587.33),
  'music-e': musicNote(659.25),
  'music-g': musicNote(783.99),
  'music-a': musicNote(880),
};

/** Sounds in the background: they take no place from the ones that say something. */
export function isBackground(cue: CueName): boolean {
  return cue === 'typing' || cue.startsWith('music-');
}

export function cueForAnnouncement(
  a: LedgerAnnouncement,
  categoryOf: (itemId: string) => string | null,
): CueName | null {
  if (a.acquired.some((item) => categoryOf(item.itemId) === 'room')) return 'milestone';
  if (a.entries.some((entry) => entry.kind === 'salary')) return 'salary';
  if (a.entries.some((entry) => entry.kind === 'purchase')) return 'purchase';
  return null;
}

function unitRandom(random: () => number): number {
  const r = random();
  if (!Number.isFinite(r) || r <= 0) return 0;
  if (r >= 1) return 1;
  return r;
}

export function typingGap(n: number, random: () => number): number {
  if (n <= 0) return Infinity;
  const r = unitRandom(random);
  if (n === 1) return 160 + r * (560 - 160);
  if (n <= 3) return 110 + r * (420 - 110);
  return 80 + r * (300 - 80);
}

export function typingBurst(random: () => number): number {
  const r = Math.min(0.999999, unitRandom(random));
  return 6 + Math.floor(r * 9);
}

export function typingPause(random: () => number): number {
  return 800 + unitRandom(random) * (2400 - 800);
}

export function cueLength(spec: CueSpec): number {
  return spec.notes.reduce((max, note) => Math.max(max, note.at + note.attack + note.decay), 0);
}
