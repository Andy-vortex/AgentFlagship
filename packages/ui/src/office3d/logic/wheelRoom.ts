// Room for wheelchairs (block SW-C): a wheelchair is wider and longer than somebody standing or on a sofa, so where
// people in one wait or rest they get places in which nothing is in the way: not the sofa, the low table, the bar, the
// next wheelchair or a colleague. At a desk or a table the wheelchair takes the place of the chair, which is not drawn
// then. Pure; test/office3d/wheelRoom.test.ts. Office3DView asks once for everybody (places are given in order, so it
// is the same every time); logic/aids.ts wheeledSpot is the single-person rule for where somebody stops on a walk.
import type { Spot, Vec2 } from './layout.ts';
import type { Bounds, OfficePlan } from './officePlan.ts';

/** A wheelchair with somebody in it, from the point between the wheels: to the side, to the handles, to the footrest. */
export const WHEELCHAIR = { half: 0.245, back: 0.34, front: 0.32 } as const;
/** Half the width of somebody standing or sitting next to it. */
const PERSON = 0.19;
/** Free floor kept around it. */
const AIR = 0.02;
/** How far from their usual place somebody is put at most, and in what steps places are tried. */
const REACH = 2.2;
const STEP = 0.05;

type Box = readonly Vec2[];

function rect(b: Bounds): Box {
  return [{ x: b.minX, z: b.minZ }, { x: b.maxX, z: b.minZ }, { x: b.maxX, z: b.maxZ }, { x: b.minX, z: b.maxZ }];
}

const square = (at: Vec2, half: number): Box => rect({ minX: at.x - half, maxX: at.x + half, minZ: at.z - half, maxZ: at.z + half });

/** The floor under a wheelchair at `at` that looks along `rotationY` (0: towards +z). */
export function wheelchairFloor(at: Vec2 & { rotationY: number }, air = 0): Vec2[] {
  const [sin, cos] = [Math.sin(at.rotationY), Math.cos(at.rotationY)];
  const { half, back, front } = WHEELCHAIR;
  return ([[-half - air, -back - air], [half + air, -back - air], [half + air, front + air], [-half - air, front + air]] as const)
    .map(([side, ahead]) => ({ x: at.x + side * cos + ahead * sin, z: at.z - side * sin + ahead * cos }));
}

/** Whether two convex shapes on the floor overlap (touching is not overlapping). */
export function overlaps(a: Box, b: Box): boolean {
  for (const shape of [a, b]) {
    for (let i = 0; i < shape.length; i++) {
      const [p, q] = [shape[i], shape[(i + 1) % shape.length]];
      const [nx, nz] = [q.z - p.z, p.x - q.x];
      const reach = (s: Box) => s.map(v => v.x * nx + v.z * nz);
      const [ra, rb] = [reach(a), reach(b)];
      if (Math.max(...ra) <= Math.min(...rb) + 1e-9 || Math.max(...rb) <= Math.min(...ra) + 1e-9) return false;
    }
  }
  return true;
}

const same = (a: Vec2, b: Vec2, d = 0.02) => Math.hypot(a.x - b.x, a.z - b.z) < d;

/** The sofa of the first lounge, which is drawn by the room itself and is in neither list of the plan. */
function sofaFloor(plan: OfficePlan): Bounds {
  const { x, z, length } = plan.sofa;
  return { minX: x - length / 2, maxX: x + length / 2, minZ: z - 0.21, maxZ: z + 0.16 };
}

/** What stands on the floor of a room, without stools (they give way) and chairs; what others lie or step on in a facility too. */
export function furnitureFloor(plan: OfficePlan): Bounds[] {
  const flat = new Set(['nameplate', 'roomBoard', 'tv', 'chair']);
  return [
    ...plan.obstacles, ...plan.facilities.flatMap(f => f.things.filter(t => !t.solid)), ...plan.fixtures.filter(f => !flat.has(f.what)), sofaFloor(plan),
    ...plan.plants.map(p => ({ minX: p.x - 0.1, maxX: p.x + 0.1, minZ: p.z - 0.1, maxZ: p.z + 0.1 })),
  ];
}

export interface Seated { id: string; spot: Spot }
export interface WheelRoom {
  /** The new places, only of those who are not where they were. */
  spots: Map<string, Spot>;
  /** Stools and chairs in whose place a wheelchair stands: not drawn. */
  taken: Vec2[];
}

/** Where a wheelchair takes the place of the chair. */
const atTable = (spot: Spot) => spot.kind === 'desk' || spot.kind === 'meeting';

/**
 * Places for everybody in a wheelchair (`wheeled`) among `people`. `things`: what the user put on the floor.
 * On the sofa people trade places with somebody on a stool, since the way in front of it is too narrow for wheels.
 */
export function roomForWheels(people: readonly Seated[], wheeled: ReadonlySet<string>, plan: OfficePlan, things: readonly Vec2[] = []): WheelRoom {
  const spots = new Map<string, Spot>();
  const taken: Vec2[] = [];
  if (!people.some(p => wheeled.has(p.id))) return { spots, taken };
  const now = new Map(people.map(p => [p.id, p.spot]));

  const stools = plan.lounge.filter(s => plan.stools.some(t => same(t, s)));
  for (const p of people) {
    if (!wheeled.has(p.id) || !plan.lounge.slice(0, 3).some(s => same(s, p.spot))) continue;
    for (const stool of stools) {
      const other = people.find(o => o.id !== p.id && same(now.get(o.id)!, stool));
      if (other && wheeled.has(other.id)) continue;
      if (other) now.set(other.id, now.get(p.id)!);
      now.set(p.id, stool);
      break;
    }
  }

  const wall = { minX: plan.origin.x + 0.06, maxX: plan.origin.x + plan.halfW * 2 - 0.06, minZ: plan.origin.z + 0.06, maxZ: plan.origin.z + plan.halfD * 2 - 0.06 };
  const furniture = furnitureFloor(plan).map(rect);
  const blocked: Box[] = [
    ...furniture,
    // Kept free: the corridor and the floor in front of the door.
    rect({ minX: plan.corridorX - 0.06, maxX: plan.corridorX + 0.06, minZ: wall.minZ, maxZ: wall.maxZ }),
    rect({ minX: plan.door.x - 0.27, maxX: plan.door.x + 0.27, minZ: plan.door.z, maxZ: plan.door.z + 0.6 }),
    ...things.map(t => square(t, 0.2)),
  ];
  const waiting: Array<{ id: string; spot: Spot }> = [];
  for (const p of people) {
    const spot = now.get(p.id)!;
    if (!wheeled.has(p.id)) blocked.push(square(spot, PERSON));
    else if (atTable(spot)) {
      blocked.push(wheelchairFloor(spot));
      taken.push({ x: spot.x, z: spot.z });
    } else waiting.push({ id: p.id, spot });
  }
  for (const stool of plan.stools) if (!waiting.some(w => same(w.spot, stool))) blocked.push(square(stool, 0.11));

  for (const { id, spot } of waiting) {
    const free = (at: Vec2) => {
      const floor = wheelchairFloor({ ...at, rotationY: spot.rotationY }, AIR);
      return floor.every(c => c.x >= wall.minX && c.x <= wall.maxX && c.z >= wall.minZ && c.z <= wall.maxZ) && !blocked.some(b => overlaps(floor, b));
    };
    const at = nearestFree(spot, free) ?? spot;
    blocked.push(wheelchairFloor({ ...at, rotationY: spot.rotationY }));
    if (plan.stools.some(s => same(s, spot))) taken.push({ x: spot.x, z: spot.z });
    // In the strip on the left they roll straight to the corridor unless furniture is in between; elsewhere as before.
    const straight: Vec2[] = [{ x: plan.corridorX, z: at.z }];
    const lane = rect({ minX: at.x, maxX: Math.max(at.x, plan.corridorX), minZ: at.z - 0.1, maxZ: at.z + 0.1 });
    const direct = spot.x < plan.corridorX && !furniture.some(b => overlaps(lane, b));
    now.set(id, { ...spot, x: at.x, z: at.z, pose: 'sit', way: direct ? straight : spot.way, parked: true });
  }
  for (const p of people) if (now.get(p.id) !== p.spot) spots.set(p.id, now.get(p.id)!);
  return { spots, taken };
}

/** The nearest place around `from` that is free; null: none within reach. */
function nearestFree(from: Vec2, free: (at: Vec2) => boolean): Vec2 | null {
  const round = (v: number) => Math.round(v * 1000) / 1000;
  if (free(from)) return { x: from.x, z: from.z };
  for (let r = STEP; r <= REACH; r += STEP) {
    // Along the front of the room first: people in a row stay in a row.
    for (let i = 0; i < 32; i++) {
      const angle = (i % 2 ? -1 : 1) * Math.ceil(i / 2) * (Math.PI / 16);
      const at = { x: round(from.x + r * Math.cos(angle)), z: round(from.z + r * Math.sin(angle)) };
      if (free(at)) return at;
    }
  }
  return null;
}
