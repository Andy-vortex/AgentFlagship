// A stretch of office life for the pets, without a browser: people get up, walk and sit down by the real plans
// (logic/idle.ts) and as they walk in the scene (scene/personMotion.ts), and the pets do what they do.
import { idlePlan, idleSlot, idleTargets } from '../../src/office3d/logic/idle.ts';
import { pathLength, pointAlong, walkPath, type Spot, type Vec2 } from '../../src/office3d/logic/layout.ts';
import { easeInOutSine, walkDuration } from '../../src/office3d/logic/motion.ts';
import type { Activity } from '../../src/office3d/logic/members.ts';
import type { OfficePlanLayout } from '../../src/office3d/logic/officePlan.ts';
import { petFloor, petGoals, stepPets, strokesOfLovers, type MemberStroke, type Pet, type PetGoal, type PetMotion, type PetPerson } from '../../src/office3d/logic/pets.ts';

export const FOUR_PETS: readonly Pet[] = [{ id: 'p1', kind: 'orange-cat' }, { id: 'p2', kind: 'shiba' }, { id: 'p3', kind: 'corgi' }, { id: 'p4', kind: 'tuxedo-cat' }];
const DT = 0.05;

/** Where somebody's body is: under way it is not where they will be. */
export class Body {
  at: Vec2;
  spot: Spot;
  walk: { path: Vec2[]; length: number; seconds: number; gone: number } | null = null;
  constructor(spot: Spot) {
    this.spot = spot;
    this.at = { x: spot.x, z: spot.z };
  }
  go(spot: Spot): void {
    if (spot.x === this.spot.x && spot.z === this.spot.z) return;
    const path = walkPath({ ...this.at, way: this.walk ? [] : this.spot.way }, spot);
    const length = pathLength(path);
    this.spot = spot;
    this.walk = { path, length, seconds: walkDuration(length), gone: 0 };
  }
  step(dt: number): void {
    const w = this.walk;
    if (!w) return;
    w.gone += dt;
    const p = w.gone >= w.seconds ? this.spot : pointAlong(w.path, easeInOutSine(w.gone / w.seconds) * w.length);
    this.at = { x: p.x, z: p.z };
    if (w.gone >= w.seconds) this.walk = null;
  }
}

export interface Moment {
  /** Seconds since the start. */
  at: number;
  goals: ReadonlyMap<string, PetGoal>;
  pets: ReadonlyMap<string, PetMotion>;
  bodies: ReadonlyMap<string, Body>;
  strokes: readonly MemberStroke[];
}

/** Shows every moment, 20 a second, of `seconds` from the time `start` on. */
export function officeLife(
  layout: Pick<OfficePlanLayout, 'plan' | 'spots'>, members: ReadonlyArray<{ id: string; activity: Activity }>,
  { start, seconds, lovers = new Set() }: { start: number; seconds: number; lovers?: ReadonlySet<string> }, look: (moment: Moment) => void,
): void {
  const { plan, spots } = layout;
  const floor = petFloor(plan);
  const bodies = new Map([...spots].map(([id, spot]) => [id, new Body(spot)]));
  const seated = members.flatMap(m => (spots.has(m.id) ? [{ id: m.id, activity: m.activity, spot: spots.get(m.id)! }] : []));
  const motions = new Map<string, PetMotion>();
  const visits = new Map<string, string>();
  let goals: ReadonlyMap<string, PetGoal> = new Map();
  let people: Array<PetPerson & { spot: Spot }> = [];
  let shown = '';
  for (let i = 0; i < seconds / DT; i++) {
    const now = start + Math.round(i * DT * 1000);
    if (i % 5 === 0) {
      const to = idleTargets(idlePlan({ now, plan, members: seated, enabled: true }), now);
      const key = idleSlot(now) + [...to].map(([id, t]) => `${id}:${t.x},${t.z}`).join();
      if (key !== shown) {
        shown = key;
        people = [...spots].map(([id, spot]) => ({ id, spot: to.get(id) ?? spot }));
        for (const p of people) bodies.get(p.id)!.go(p.spot);
        goals = petGoals({ now, plan, floor, pets: FOUR_PETS, people, lovers, enabled: true });
      }
    }
    for (const b of bodies.values()) b.step(DT);
    const live = new Map([...bodies].map(([id, b]) => [id, b.at]));
    stepPets(FOUR_PETS, motions, goals, floor, DT, false, live);
    look({ at: i * DT, goals, pets: motions, bodies, strokes: strokesOfLovers(goals, motions, people, lovers, visits, live) });
  }
}
