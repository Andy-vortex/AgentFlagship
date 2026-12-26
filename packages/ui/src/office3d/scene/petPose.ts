// How a pet moves: for an activity and a moment, where each part of its body is (scene/petShapes.ts PART). No bones and
// no clips, only turns about the joints, so a pet is one small list of corners written anew. Pure (three's matrices
// only, no scene); test/office3d/petShapes.test.ts.
import * as THREE from 'three';
import type { PetKind, PetAct } from '../logic/pets.ts';
import type { Vec3 } from './accessoryShapes.ts';
import { PART, PART_COUNT, type PartId, type PetBuild } from './petShapes.ts';

/** How long a pet is glad after it was stroked. */
export const GLAD_SECONDS = 2.4;

export interface PoseInput {
  kind: PetKind;
  act: PetAct;
  /** Seconds, any start; the same moment gives the same pose. */
  time: number;
  /** Fixed by the pet, so two of them do not breathe and blink together. */
  seed: number;
  /** Seconds since it was stroked; at least GLAD_SECONDS: not glad now. */
  glad: number;
  /** Steps taken: grows with the way walked, so the paws do not slide. */
  gait: number;
}

/** Turn (x, y, z), move and stretch of one part, about its joint. */
interface Turn { r: Vec3; t: Vec3; s: Vec3 }
const rest = (): Turn => ({ r: [0, 0, 0], t: [0, 0, 0], s: [1, 1, 1] });

const ease = (x: number) => x * x * (3 - 2 * x);
const clamp = (x: number) => Math.max(0, Math.min(1, x));

/** 1 with the eyes open, close to 0 for a tenth of a second every few seconds. */
export function openEyes(time: number, seed: number): number {
  const every = 3.4 + (seed % 7) * 0.35;
  const at = (((time + seed * 0.61) % every) + every) % every;
  return at < 0.13 ? 0.12 : 1;
}

/** 0 → 1 → 0 over the time a pet is glad. */
export const gladness = (glad: number) => (glad >= GLAD_SECONDS || glad < 0 ? 0 : ease(clamp(glad / 0.18)) * ease(clamp((GLAD_SECONDS - glad) / 0.5)));

const LEGS = [PART.legFL, PART.legFR, PART.legBL, PART.legBR] as const;

function furry(input: PoseInput, t: Record<PartId, Turn>): void {
  const { act, time, seed, gait } = input;
  const dog = input.kind === 'shiba' || input.kind === 'corgi';
  const low = input.kind === 'corgi' ? 0.045 : 0.062;
  const glad = gladness(input.glad);
  const breath = Math.sin(time * 1.9 + seed);
  t[PART.body].s = [1 + breath * 0.012, 1 + breath * 0.018, 1];
  t[PART.eyes].s[1] = openEyes(time, seed);
  t[PART.head].r[2] = Math.sin(time * 0.7 + seed) * 0.05;
  t[PART.tail].r = dog ? [0, 0, Math.sin(time * 5 + seed) * 0.2] : [Math.sin(time * 1.3 + seed) * 0.08, 0, Math.sin(time * 1.1 + seed) * 0.22];
  // One ear listens now and then.
  const flick = Math.max(0, Math.sin(time * 0.9 + seed * 2) - 0.94) * 6;
  t[PART.earL].r[2] = flick;
  t[PART.earR].r[2] = -Math.max(0, Math.sin(time * 0.77 + seed * 3 + 2) - 0.94) * 6;

  if (act === 'walk') {
    const step = gait * Math.PI * 2;
    LEGS.forEach((id, i) => { t[id].r[0] = Math.sin(step + (i === 0 || i === 3 ? 0 : Math.PI)) * 0.62; });
    t[PART.body].t[1] = Math.abs(Math.sin(step)) * 0.012;
    t[PART.body].r[2] = Math.sin(step) * 0.035;
    t[PART.head].r[0] = Math.sin(step * 2) * 0.05;
    if (!dog) t[PART.tail].r[0] -= 0.12;
  } else if (act === 'sit') {
    // The seat goes down, the chest up; the hind legs fold forward beside the belly.
    const lean = input.kind === 'corgi' ? 0.42 : 0.62;
    t[PART.body].r[0] = -lean;
    t[PART.body].t = [0, -low * 0.72, 0.012];
    t[PART.head].r[0] = lean;
    for (const id of [PART.legBL, PART.legBR]) t[id] = { r: [-1.28, 0, 0], t: [id === PART.legBL ? -0.022 : 0.022, -0.082 + (dog ? 0.012 : 0.006), 0.005], s: [1.05, 0.8, 1.05] };
    for (const id of [PART.legFL, PART.legFR]) t[id] = { r: [0, 0, 0], t: [id === PART.legFL ? 0.008 : -0.008, 0.02, -0.002], s: [1, 1.18, 1] };
    if (dog) t[PART.tail].r[0] += 0.5;
    else t[PART.tail].r = [1.0, 0, 0.5 + Math.sin(time * 1.1 + seed) * 0.14];
  } else if (act === 'lie' || act === 'nap') {
    const nap = act === 'nap';
    t[PART.body].t = [0, -low, 0];
    t[PART.body].s = [1.08 + breath * 0.02, 0.95 + breath * 0.03, 1];
    LEGS.forEach((id, i) => {
      const [left, front] = [i % 2 === 0, i < 2];
      t[id] = { r: [front ? -1.36 : -1.3, left ? 0.12 : -0.12, 0], t: [left ? -0.012 : 0.012, -0.085 + (input.kind === 'corgi' ? 0.022 : 0), front ? (nap ? -0.035 : 0.03) : 0.02], s: [1, 0.86, 1] };
    });
    t[PART.head].t = nap ? [0, -0.05, 0.022] : [0, -0.008, 0.01];
    t[PART.head].r = nap ? [0.24, 0, 0.14] : t[PART.head].r;
    if (dog) t[PART.tail].r[2] *= nap ? 0.1 : 0.6;
    // The cat lays its tail round itself.
    else {
      t[PART.tail].r = [Math.PI / 2, -1.36 + Math.sin(time * 0.8 + seed) * 0.05, 0];
      t[PART.tail].t = [0.012, -0.056, 0.012];
    }
  }

  if (glad > 0) {
    // Up on its feet with a little hop, leaning into the hand, the eyes two happy bows; a dog wags all it has.
    const hop = Math.abs(Math.sin(clamp(input.glad / 0.9) * Math.PI * 2)) * 0.05 * (input.glad < 0.9 ? 1 : 0);
    t[PART.body].t[1] += hop;
    for (const id of LEGS) t[id].t[1] += hop;
    // The corgi's chin is close above its collar.
    t[PART.head].r[0] -= (input.kind === 'corgi' ? 0.1 : 0.2) * glad;
    t[PART.head].r[2] += Math.sin(input.glad * 7) * 0.2 * glad;
    if (dog) t[PART.tail].r[2] = Math.sin(input.glad * 24) * 0.65 * glad;
    else t[PART.tail].r[0] -= 0.25 * glad;
  }
}

function fishes(input: PoseInput, t: Record<PartId, Turn>): void {
  const glad = gladness(input.glad);
  // A happy lap or two when somebody comes to see them.
  const lap = input.glad < GLAD_SECONDS && input.glad >= 0 ? ease(input.glad / GLAD_SECONDS) * Math.PI * 4 : 0;
  [PART.body, PART.extra].forEach((id, i) => {
    // Round and round, one near the front, one at the back; faster when somebody taps the glass.
    const a = input.time * (i ? 0.42 : 0.55) * (i ? -1 : 1) + input.seed + i * 2.4 + lap * (i ? -1 : 1);
    const [rx, rz] = i ? [0.085, 0.03] : [0.095, 0.048];
    const wiggle = Math.sin(input.time * 7 + i) * 0.16;
    t[id].t = [Math.cos(a) * rx, Math.sin(input.time * 0.9 + i * 2) * 0.018 + (i ? 0.018 : -0.012) + glad * 0.022, Math.sin(a) * rz + (i ? -0.015 : 0.015)];
    // Nose along the way: the way's direction is the turned radius.
    const way = i ? -1 : 1;
    t[id].r = [0, Math.atan2(-Math.cos(a) * rz * way, -Math.sin(a) * rx * way) + wiggle, 0];
  });
  t[PART.tail].r = [0, 0, Math.sin(input.time * 1.2 + input.seed) * 0.1];
}

function bird(input: PoseInput, t: Record<PartId, Turn>): void {
  const { time, seed } = input;
  const glad = gladness(input.glad);
  const asleep = input.act === 'nap';
  const sway = Math.sin(time * 0.9 + seed);
  t[PART.body].r = [0, 0, sway * 0.05];
  t[PART.body].s = [1, 1 + Math.sin(time * 2 + seed) * 0.012, 1];
  // It tilts its head to look at you with one eye, then with the other.
  const look = Math.sin(time * 0.55 + seed);
  t[PART.head].r = asleep ? [0.3, 0.7, 0] : [0, Math.max(-0.5, Math.min(0.5, look * 1.4)), Math.sign(look) * ease(clamp(Math.abs(look) * 1.6 - 0.5)) * 0.35];
  t[PART.eyes].s[1] = openEyes(time, seed);
  t[PART.tail].r = [Math.sin(time * 1.6 + seed) * 0.06, 0, 0];
  if (glad > 0) {
    const flap = (Math.sin(input.glad * 26) * 0.5 + 0.75) * glad;
    t[PART.legFL].r = [0, 0, -flap * 1.35];
    t[PART.legFR].r = [0, 0, flap * 1.35];
    t[PART.body].t[1] = Math.abs(Math.sin(input.glad * 13)) * 0.02 * glad;
    t[PART.head].r = [Math.sin(input.glad * 13) * 0.25 * glad, 0, 0];
  }
}

/** Head, tail, ears and eyes go with the part they grow on. */
const PARENT: Partial<Record<PartId, PartId>> = { [PART.head]: PART.body, [PART.earL]: PART.head, [PART.earR]: PART.head, [PART.eyes]: PART.head, [PART.smile]: PART.head };
const TAIL_ON_BODY: ReadonlySet<PetKind> = new Set<PetKind>(['orange-cat', 'tuxedo-cat', 'shiba', 'corgi', 'parrot']);

const euler = new THREE.Euler();
const turnBy = new THREE.Quaternion();
const move = new THREE.Vector3();
const size = new THREE.Vector3();
const back = new THREE.Matrix4();

/** One matrix per part, in the pet's own frame, written into `out` (PART_COUNT matrices). */
export function petPose(input: PoseInput, pivots: PetBuild['pivots'], out: THREE.Matrix4[]): THREE.Matrix4[] {
  const turns = Object.fromEntries(Array.from({ length: PART_COUNT }, (_, i) => [i, rest()])) as unknown as Record<PartId, Turn>;
  if (input.kind === 'goldfish') fishes(input, turns);
  else if (input.kind === 'parrot') bird(input, turns);
  else furry(input, turns);
  // The heart rises over it and is gone; hidden, it has no size at all.
  const glad = gladness(input.glad);
  // The open eyes make room for the smile at once: half of each would be neither. Asleep, they are shut the same way.
  const smiles = (glad > 0.35 || input.act === 'nap') && input.kind !== 'goldfish';
  turns[PART.smile].s = smiles ? [1, 1, 1] : [0, 0, 0];
  if (smiles) turns[PART.eyes].s = [0, 0, 0];
  turns[PART.heart] = { r: [0, Math.sin(input.glad * 3) * 0.5, 0], t: [0, glad > 0 ? input.glad * 0.045 : 0, 0], s: glad > 0 ? [glad, glad, glad] : [0, 0, 0] };
  for (let id = 0; id < PART_COUNT; id++) {
    const { r, t, s } = turns[id as PartId];
    const p = pivots[id as PartId] ?? [0, 0, 0];
    out[id].compose(move.set(p[0] + t[0], p[1] + t[1], p[2] + t[2]), turnBy.setFromEuler(euler.set(r[0], r[1], r[2])), size.set(s[0], s[1], s[2]));
    out[id].multiply(back.makeTranslation(-p[0], -p[1], -p[2]));
  }
  // Parents before children: head, then what is on it.
  for (const id of [PART.head, PART.earL, PART.earR, PART.eyes, PART.smile] as const) out[id].premultiply(out[PARENT[id]!]);
  if (TAIL_ON_BODY.has(input.kind)) out[PART.tail].premultiply(out[PART.body]);
  if (input.kind === 'parrot') for (const id of [PART.legFL, PART.legFR] as const) out[id].premultiply(out[PART.body]);
  return out;
}

export const poseMatrices = (): THREE.Matrix4[] => Array.from({ length: PART_COUNT }, () => new THREE.Matrix4());
