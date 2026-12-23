// What somebody does for as long as they are at it (block SW-F, asked for by the routines of block SW-A): dozing,
// reading, a game, the treadmill, watering. Unlike a gesture (scene/gestures.ts) an act is a state: it is there while
// `ScenePerson.act` says so. `stretch` and `sip` are played once from the moment they appear.
// Pure; covered by test/office3d/gestures.test.ts.
import type { Spot } from '../logic/layout.ts';
import { clamp01 } from '../logic/motion.ts';
import { aim, bump, clearPose, hold, type GesturePose } from './gestures.ts';

export type Act = 'stretch' | 'doze' | 'nap' | 'sip' | 'read' | 'play' | 'run' | 'lift' | 'sway' | 'water';

/** Seconds of the acts that are played once; the others go on. */
export const ACT_ONCE: Readonly<Partial<Record<Act, number>>> = { stretch: 3.6, sip: 2.6, water: 4 };
/** Seconds an act takes to come and to go. */
export const ACT_FADE = 0.3;
/** The treadmill: the walking clip this much faster. */
export const RUN_SPEED = 1.5;

const DEG = Math.PI / 180;
/** Dozing and napping people breathe slowly: one breath in four seconds. */
const breath = (t: number) => 1.5 * DEG * Math.sin(t * (Math.PI / 2));

/** The pose of `act`, `t` seconds after it began. `seed` keeps two readers from turning the page together. */
export function actPose(act: Act, t: number, seed: number, out: GesturePose): GesturePose {
  clearPose(out);
  const once = ACT_ONCE[act];
  if (t < 0 || (once !== undefined && t >= once)) return out;
  switch (act) {
    case 'stretch': {
      const w = hold(t, 3.1, 0.8, 0.8) * (t < 3.1 ? 1 : 0);
      aim(out.left, 0.86, 0.5, -0.12, w);
      aim(out.right, -0.86, 0.5, -0.12, w);
      out.torsoPitch = -12 * DEG * w;
      out.headPitch = -15 * DEG * w;
      // The shoulders shake loose at the end.
      out.torsoRoll = 0.05 * Math.sin((t - 3.1) * 25) * bump(t, 3.1, 3.6);
      break;
    }
    case 'doze':
      out.headPitch = 25 * DEG + breath(t + seed * 4);
      out.headRoll = (seed < 0.5 ? 8 : -8) * DEG;
      out.torsoPitch = 6 * DEG + breath(t + seed * 4);
      break;
    case 'nap':
      out.recline = 50 * DEG;
      out.torsoPitch = breath(t + seed * 4);
      aim(out.left, -0.35, -0.72, 0.6, 1);
      aim(out.right, 0.35, -0.72, 0.6, 1);
      break;
    case 'sip': {
      const up = hold(t, 2.3, 0.7, 0.7) * (t < 2.3 ? 1 : 0);
      aim(out.right, 0.05, 0.3, 0.95, up);
      out.headPitch = -10 * DEG * up;
      break;
    }
    case 'read': {
      const every = 14 + 8 * seed;
      const page = bump((t + seed * every) % every, 0, 0.8);
      const sweep = 25 * DEG * page;
      aim(out.left, -0.14, -0.3, 1, 1);
      aim(out.right, 0.14 + Math.sin(sweep), -0.3 + 0.2 * page, 1, 1);
      out.headPitch = 18 * DEG;
      out.headYaw = 0.05 * Math.sin(t * 0.9 + seed * 6);
      break;
    }
    case 'play': {
      const phase = (t + seed * 11) % 11;
      const on = phase < 8 ? hold(phase, 8, 0.4, 0.4) : 0;
      const shake = 0.05 * on * Math.sin(t * 34);
      aim(out.left, -0.14, -0.25 + shake, 1, 1);
      aim(out.right, 0.14, -0.25 - shake, 1, 1);
      out.torsoRoll = 5 * DEG * on * Math.sin(t * 1.9);
      out.headPitch = 0.05;
      break;
    }
    case 'run':
      out.torsoPitch = 0.08;
      break;
    case 'lift': {
      const phase = t % 16;
      const up = phase < 10 ? bump(phase % 2, 0, 2) : 0;
      aim(out.left, 0.75, -0.66 + 0.78 * up, 0.12, 1);
      aim(out.right, -0.75, -0.66 + 0.78 * up, 0.12, 1);
      out.crouch = 0.12 * bump(phase % 2, 0, 1) * (phase < 10 ? 1 : 0);
      out.headPitch = -0.06 * up;
      break;
    }
    case 'sway': {
      const beat = (100 / 60) * t;
      // Eight beats with the music, two without.
      const on = hold(clamp01((beat % 10) / 8) * 8, 8, 0.5, 0.5);
      out.headPitch = 8 * DEG * on * (0.5 - 0.5 * Math.cos(beat * 2 * Math.PI));
      out.torsoRoll = 4 * DEG * on * Math.sin(beat * Math.PI);
      break;
    }
    case 'water': {
      const w = hold(t, 4, 0.6, 0.6);
      aim(out.right, -0.25 + 0.14 * Math.sin(t * 4), -0.3, 0.92, w);
      out.torsoPitch = 20 * DEG * w;
      out.headPitch = 0.08 * w;
      break;
    }
  }
  return out;
}

/** Really asleep: the closed eyes go with these, and the Zz over the name tag (block SW-A has the same set in logic/routine.ts). */
export const SLEEPING_ACTS: ReadonlySet<Act> = new Set<Act>(['doze', 'nap']);

/**
 * Asleep in the picture. The one answer for the eyes (scene/personBody.ts) and for the Zz over the name tag
 * (Office3DView.tsx, logic/bubbles.ts persistentMoods), so nobody has one without the other: somebody at an act that is
 * sleep, or who rests in the lunch break (`napping`) and has a seat; nobody sleeps on their feet or with a folder in the hand.
 * `stirring`: on the way, making a gesture or cheering at this moment.
 */
export function asleepInPicture(p: { act?: Act; napping?: boolean; carrying?: boolean }, pose: Spot['pose'], stirring: boolean): boolean {
  if (stirring || p.carrying) return false;
  return p.act ? SLEEPING_ACTS.has(p.act) : !!p.napping && pose === 'sit';
}

/** Whether the act uses the right hand (a held cup then moves with the arm instead of staying level). */
export function usesHands(act: Act | null): boolean {
  return act !== null && act !== 'doze' && act !== 'run' && act !== 'sway';
}

/** Scales a pose, for an act that comes or goes. */
export function scalePose(p: GesturePose, k: number): GesturePose {
  if (k >= 1) return p;
  p.left.w *= k; p.right.w *= k;
  p.headPitch *= k; p.headYaw *= k; p.headRoll *= k;
  p.torsoPitch *= k; p.torsoRoll *= k; p.recline *= k;
  p.crouch *= k; p.lift *= k; p.look *= k; p.turn *= k;
  return p;
}
