// The way of a wheelchair across the office (block SW-C): out of its place, round everybody who stands or sits in
// between, and into the next one. It rolls forwards in curves, turns on the spot, and backs out where there is no room
// to turn. People are never rolled through; furniture is kept clear of where the room allows it (the aisles between the
// desks are narrower than a wheelchair). The same search finds a way round a wheelchair for somebody on foot. Pure;
// test/office3d/traffic.test.ts. When somebody sets off, and who waits for whom: scene/traffic.ts.
import { PLAN, type Vec2 } from './layout.ts';
import type { Bounds, OfficePlan } from './officePlan.ts';
import { WHEELCHAIR, furnitureFloor } from './wheelRoom.ts';

/** `heading`: 0 looks along +z, as everywhere in the office. */
export interface Pose extends Vec2 { heading: number }

/** A rectangle on the floor around a pose: half its width, how far it reaches back and forward. */
export interface Foot { half: number; back: number; front: number }

/** Somebody's body, seen from above: trunk, legs and seat, whichever way they look; arms and hair reach further. */
export const BODY: Foot = { half: 0.19, back: 0.19, front: 0.19 };
/** A wheelchair at a desk seen by who passes behind it: its handles are over the aisle, which is that narrow. */
export const TUCKED: Foot = { ...WHEELCHAIR, back: 0.22 };
/** The middle of whoever moves never comes into furniture, even where the aisle is too narrow for the rest. It does not turn. */
const CORE: Foot = { half: 0.075, back: 0.075, front: 0.075 };

/** Whether two rectangles overlap (touching is not overlapping). No allocation: asked very often. */
export function hits(a: Pose, fa: Foot, b: Pose, fb: Foot): boolean {
  const [sa, ca, sb, cb] = [Math.sin(a.heading), Math.cos(a.heading), Math.sin(b.heading), Math.cos(b.heading)];
  // Their middles, which are not where the poses are when they reach further back than forward.
  const [ma, mb] = [(fa.front - fa.back) / 2, (fb.front - fb.back) / 2];
  const [la, lb] = [(fa.front + fa.back) / 2, (fb.front + fb.back) / 2];
  const dx = b.x + mb * sb - a.x - ma * sa;
  const dz = b.z + mb * cb - a.z - ma * ca;
  const c = Math.abs(sa * sb + ca * cb);
  const s = Math.abs(ca * sb - sa * cb);
  const e = 1e-6;
  return Math.abs(dx * sa + dz * ca) < la + lb * c + fb.half * s - e
    && Math.abs(dx * ca - dz * sa) < fa.half + lb * s + fb.half * c - e
    && Math.abs(dx * sb + dz * cb) < lb + la * c + fa.half * s - e
    && Math.abs(dx * cb - dz * sb) < fb.half + la * s + fa.half * c - e;
}

/** Something that stays where it is for now: what must not be touched, and what better is not. */
export interface Still { at: Pose; body: Foot; around?: Foot }

export interface Floor {
  minX: number; maxX: number; minZ: number; maxZ: number;
  furniture: readonly Still[];
  /** z of the line along each aisle behind the chairs on which a wheelchair touches nobody: there is no room beside it. */
  rails: readonly number[];
}

/** That line, from the middle of the aisle: away from the chairs. */
const RAIL = 0.02;

const asStill = (b: Bounds): Still => {
  const [hx, hz] = [(b.maxX - b.minX) / 2, (b.maxZ - b.minZ) / 2];
  return { at: { x: b.minX + hx, z: b.minZ + hz, heading: 0 }, body: { half: hx, back: hz, front: hz } };
};

/** The floor of an office. `things`: what the user put there; `taken`: stools that are not drawn (wheelRoom.ts). */
export function floorOf(plan: OfficePlan, things: readonly Vec2[] = [], taken: readonly Vec2[] = []): Floor {
  const { origin, cell, halfW, halfD } = plan;
  const box = (p: Vec2, half: number): Bounds => ({ minX: p.x - half, maxX: p.x + half, minZ: p.z - half, maxZ: p.z + half });
  return {
    rails: [...new Set(plan.desks.map(d => d.z))].map(z => z + PLAN.seat + PLAN.aisle + RAIL),
    minX: origin.x, maxX: origin.x + halfW * 2, minZ: origin.z, maxZ: origin.z + halfD * 2,
    furniture: [
      ...furnitureFloor(plan),
      ...plan.outside.map(c => ({ minX: origin.x + c.col * cell, maxX: origin.x + (c.col + c.cols) * cell, minZ: origin.z + c.row * cell, maxZ: origin.z + (c.row + c.rows) * cell })),
      ...plan.stools.filter(s => !taken.some(t => Math.hypot(t.x - s.x, t.z - s.z) < 0.02)).map(s => box(s, 0.11)),
      ...things.map(t => box(t, 0.15)),
    ].map(asStill),
  };
}

export interface Route {
  path: Vec2[];
  /** The way they look at each point, without jumps from one turn to the next. */
  headings: number[];
  /** How far along each point is; turning on the spot counts as way too. */
  marks: number[];
}

const STEP = 0.1;
const TURNS = 16;
const TURN = (2 * Math.PI) / TURNS;
/** What a turn on the spot counts as, per radian. */
const SPIN = 0.22;
/** Extra cost per step: backwards, beside furniture there is no room for, through somebody's wheelchair, close to somebody. */
const COST = { back: 0.08, graze: 0.25, wheels: 1.5, close: 0.1 } as const;
const CLOSE = 0.05;
/** Kept from everybody, so that rounding between two poses of a way takes nothing away; an aisle has this much. */
export const SKIN = 0.004;
/** The search gives up after this many poses. Most ways take a tenth of it; from the lounge in beside the far desk takes most. */
const MOST = 30_000;
/** How much more the way ahead counts than the way so far: a little longer a way, found in a fraction of the time. */
const KEEN = 3;
const SLICE = 50;
/** From this near (and from the start) the end is tried directly: turn, straight, turn. */
const DIRECT = 1.2;

const wrap = (a: number) => {
  const r = a % (2 * Math.PI);
  return r > Math.PI ? r - 2 * Math.PI : r <= -Math.PI ? r + 2 * Math.PI : r;
};
const POINT: Foot = { half: 0.01, back: 0.01, front: 0.01 };
export const grown = (f: Foot, by: number): Foot => ({ half: f.half + by, back: f.back + by, front: f.front + by });
const between = (a: Pose, b: Pose, t: number): Pose => ({ x: a.x + (b.x - a.x) * t, z: a.z + (b.z - a.z) * t, heading: a.heading + (b.heading - a.heading) * t });
const inFurniture = (p: Pose, f: Still) => hits({ x: p.x, z: p.z, heading: 0 }, CORE, f.at, f.body);
const far = (f: Foot) => Math.hypot(f.half, Math.max(f.back, f.front));

/** A heap of numbers by their cost. */
class Queue {
  private readonly ids: number[] = [];
  private readonly costs: number[] = [];
  get size() { return this.ids.length; }
  push(id: number, cost: number) {
    const { ids, costs } = this;
    let i = ids.length;
    for (; i > 0;) {
      const up = (i - 1) >> 1;
      if (costs[up] <= cost) break;
      ids[i] = ids[up]; costs[i] = costs[up]; i = up;
    }
    ids[i] = id; costs[i] = cost;
  }
  pop(): number {
    const { ids, costs } = this;
    const top = ids[0];
    const id = ids.pop()!;
    const cost = costs.pop()!;
    const n = ids.length;
    if (n > 0) {
      let i = 0;
      for (;;) {
        let next = 2 * i + 1;
        if (next >= n) break;
        if (next + 1 < n && costs[next + 1] < costs[next]) next++;
        if (costs[next] >= cost) break;
        ids[i] = ids[next]; costs[i] = costs[next]; i = next;
      }
      ids[i] = id; costs[i] = cost;
    }
    return top;
  }
}

/**
 * The way from one pose to another among `others`, for something with this `foot`; null: there is none. `onFoot`:
 * never backwards. Who already touches the start or the end cannot be kept clear of there and only costs. It stops
 * every SLICE poses, so that a picture can be drawn in between.
 */
export function* searchRoute(from: Pose, to: Pose, foot: Foot, others: readonly Still[], floor: Floor, onFoot = false): Generator<undefined, Route | null> {
  const inside = (p: Vec2) => p.x >= floor.minX && p.x <= floor.maxX && p.z >= floor.minZ && p.z <= floor.maxZ;
  if (!inside(from) || !inside(to)) return null;
  const reach = far(foot);
  const touching = (o: Still) => hits(from, foot, o.at, o.body) || hits(to, foot, o.at, o.body);
  const people = others.map(o => ({ ...o, body: grown(o.body, SKIN), around: o.around && grown(o.around, SKIN), soft: touching(o), close: grown(o.body, CLOSE), r: reach + far(o.around ?? o.body) + CLOSE }));
  const things = floor.furniture.map(f => ({ ...f, soft: inFurniture(from, f) || inFurniture(to, f), r: reach + far(f.body) }));

  // Who and what can be touched from around a cell of the grid, looked up once for each cell.
  const cols = Math.ceil((floor.maxX - floor.minX) / STEP) + 1;
  const rows = Math.ceil((floor.maxZ - floor.minZ) / STEP) + 1;
  const cellOf = (x: number, z: number) => Math.round((z - floor.minZ) / STEP) * cols + Math.round((x - floor.minX) / STEP);
  const around = new Map<number, readonly [typeof people, typeof things]>();
  const near = (p: Vec2) => {
    const cell = cellOf(p.x, p.z);
    let found = around.get(cell);
    if (!found) {
      const [x, z] = [floor.minX + (cell % cols) * STEP, floor.minZ + ((cell / cols) | 0) * STEP];
      const close = (o: { at: Pose; r: number }) => Math.abs(x - o.at.x) <= o.r + STEP && Math.abs(z - o.at.z) <= o.r + STEP;
      around.set(cell, (found = [people.filter(close), things.filter(close)]));
    }
    return found;
  };

  /** What it costs to be at a pose; Infinity: impossible. */
  const cost = (p: Pose): number => {
    if (p.x < floor.minX + CORE.half || p.x > floor.maxX - CORE.half || p.z < floor.minZ + CORE.half || p.z > floor.maxZ - CORE.half) return Infinity;
    let sum = 0;
    const [people, things] = near(p);
    for (const o of people) {
      if (Math.abs(p.x - o.at.x) > o.r || Math.abs(p.z - o.at.z) > o.r) continue;
      if (hits(p, foot, o.at, o.body)) {
        if (!o.soft) return Infinity;
        sum += COST.wheels;
      } else if (hits(p, foot, o.at, o.close)) sum += COST.close;
      if (o.around && hits(p, foot, o.at, o.around)) sum += COST.wheels;
    }
    let graze = false;
    for (const f of things) {
      if (Math.abs(p.x - f.at.x) > f.r || Math.abs(p.z - f.at.z) > f.r || !hits(p, foot, f.at, f.body)) continue;
      if (!f.soft && inFurniture(p, f)) return Infinity;
      graze = true;
    }
    if (!graze) {
      const [s, c] = [Math.abs(Math.sin(p.heading)), Math.abs(Math.cos(p.heading))];
      const [ex, ez] = [foot.half * c + foot.front * s, foot.half * s + foot.front * c];
      graze = p.x - ex < floor.minX || p.x + ex > floor.maxX || p.z - ez < floor.minZ || p.z + ez > floor.maxZ;
    }
    return graze ? sum + COST.graze : sum;
  };

  /** What it costs to get from one pose to the next while turning; looked at more closely beside others. */
  const turning = (a: Pose, b: Pose): number => {
    let c = Math.max(cost(b), cost(between(a, b, 0.5)));
    // A corner can come into somebody and out again within a tenth of a turn.
    if (c > 0 || cost(a) > 0) for (let i = 1; i < 20 && c < Infinity; i++) if (i !== 10) c = Math.max(c, cost(between(a, b, i / 20)));
    return c;
  };

  // How far it is to the end for a mere point, round what is in the way: what the search goes by.
  // Whichever way they look, and wherever in the cell they are, they take at least this much of the floor.
  const least = foot.half - STEP / 2;
  const inner: Foot = { half: least, back: least, front: least };
  const home = new Float64Array(cols * rows).fill(Infinity);
  /** What a step onto a cell costs more than its length, whichever way they look; Infinity: never. */
  const extra = new Float64Array(cols * rows);
  const paint = (o: Still, foot: Foot, cost: number) => {
    const r = far(o.body) + far(foot);
    const [c0, c1] = [Math.max(0, Math.floor((o.at.x - r - floor.minX) / STEP)), Math.min(cols - 1, Math.ceil((o.at.x + r - floor.minX) / STEP))];
    const [r0, r1] = [Math.max(0, Math.floor((o.at.z - r - floor.minZ) / STEP)), Math.min(rows - 1, Math.ceil((o.at.z + r - floor.minZ) / STEP))];
    for (let row = r0; row <= r1; row++) for (let c = c0; c <= c1; c++) {
      if (extra[row * cols + c] < cost && hits({ x: floor.minX + c * STEP, z: floor.minZ + row * STEP, heading: 0 }, foot, o.at, o.body)) extra[row * cols + c] = cost;
    }
  };
  for (const f of things) paint(f, inner, COST.graze);
  for (const f of things) if (!f.soft) paint(f, POINT, Infinity);
  for (const o of people) if (!o.soft) paint(o, inner, Infinity);
  const flood = new Queue();
  const end = cellOf(to.x, to.z);
  home[end] = 0;
  let flooded = 0;
  flood.push(end, 0);
  while (flood.size > 0) {
    const cell = flood.pop();
    const [c, r] = [cell % cols, (cell / cols) | 0];
    if (++flooded % (SLICE * 20) === 0) yield;
    for (let dr = -1; dr <= 1; dr++) for (let dc = -1; dc <= 1; dc++) {
      const [nc, nr] = [c + dc, r + dr];
      if ((dr === 0 && dc === 0) || nc < 0 || nr < 0 || nc >= cols || nr >= rows) continue;
      const next = nr * cols + nc;
      const d = home[cell] + STEP * (dr && dc ? Math.SQRT2 : 1) + extra[next];
      if (d >= home[next] - 1e-9) continue;
      home[next] = d;
      flood.push(next, d);
    }
  }
  const ahead = (p: Pose) => Math.max(home[cellOf(p.x, p.z)] - STEP, 0) * KEEN;

  // Every pose reached: where, how, and from which one. The end is a pose like the others, reached by `direct`.
  const poses: Pose[] = [from];
  const spent: number[] = [0];
  const before: number[] = [-1];
  const via: Array<Pose[] | null> = [null];
  const best = new Map<number, number>();
  const open = new Queue();
  const add = (p: Pose, cost: number, last: number, legs: Pose[] | null) => {
    poses.push(p); spent.push(cost); before.push(last); via.push(legs);
    open.push(poses.length - 1, cost + (legs ? 0 : ahead(p)));
  };

  /** Turn, straight on (or back), turn: the poses of it and what it costs; null: something is in the way. */
  const direct = (p: Pose): { legs: Pose[]; cost: number } | null => {
    const d = Math.hypot(to.x - p.x, to.z - p.z);
    let found: { legs: Pose[]; cost: number } | null = null;
    for (const back of onFoot || d < 1e-6 ? [false] : [false, true]) {
      const along = d < 1e-6 ? p.heading : Math.atan2(to.x - p.x, to.z - p.z) + (back ? Math.PI : 0);
      const first = p.heading + wrap(along - p.heading);
      const last = first + wrap(to.heading - first);
      const legs: Pose[] = [];
      const turn = (a: number, b: number, at: Vec2) => {
        const n = Math.ceil(Math.abs(b - a) / (TURN / 4) - 1e-9);
        for (let i = 1; i <= n; i++) legs.push({ ...at, heading: a + ((b - a) * i) / n });
      };
      turn(p.heading, first, { x: p.x, z: p.z });
      const n = Math.ceil(d / (STEP / 2) - 1e-9);
      for (let i = 1; i <= n; i++) legs.push({ x: p.x + ((to.x - p.x) * i) / n, z: p.z + ((to.z - p.z) * i) / n, heading: first });
      turn(first, last, { x: to.x, z: to.z });
      let sum = SPIN * (Math.abs(first - p.heading) + Math.abs(last - first)) + d * (back ? 1 + COST.back / STEP : 1);
      for (const [i, leg] of legs.entries()) if ((sum += turning(legs[i - 1] ?? p, leg) / 3) >= (found?.cost ?? Infinity)) break;
      if (sum < (found?.cost ?? Infinity)) found = { legs, cost: sum };
    }
    return found;
  };

  open.push(0, 0);
  let made = 0;
  while (open.size > 0 && made < MOST) {
    const at = open.pop();
    if (via[at]) return smooth(collect(at), cost, turning);
    const p = poses[at];
    // On the line of an aisle and a finger's breadth beside it are two places.
    const key = (cellOf(p.x, p.z) * TURNS + (((Math.round(p.heading / TURN) % TURNS) + TURNS) % TURNS)) * 2 + (floor.rails.includes(p.z) ? 1 : 0);
    if (spent[at] >= (best.get(key) ?? Infinity)) continue;
    best.set(key, spent[at]);
    if (++made % SLICE === 0) yield;
    if (at === 0 || Math.hypot(to.x - p.x, to.z - p.z) <= DIRECT) {
      const way = direct(p);
      if (way) add(to, spent[at] + way.cost, at, way.legs);
    }
    // Turns end on one of the TURNS directions, so that going straight along the desks is one of them.
    const turned = (turn: number) => (turn === 0 ? p.heading : (turn > 0 ? Math.floor(p.heading / TURN + 1e-6) + 1 : Math.ceil(p.heading / TURN - 1e-6) - 1) * TURN);
    for (const way of onFoot ? [1] : [1, -1]) {
      for (const turn of [0, 1, -1]) {
        const heading = turned(turn);
        const mid = (p.heading + heading) / 2;
        const next = { x: p.x + way * STEP * Math.sin(mid), z: p.z + way * STEP * Math.cos(mid), heading };
        // A step that passes the line of an aisle ends on it, so that they can turn into it there.
        const rail = turn === 0 ? floor.rails.find(z => (z - p.z) * (z - next.z) < -1e-9) : undefined;
        if (rail !== undefined) {
          const t = (rail - p.z) / (next.z - p.z);
          const on = { x: p.x + (next.x - p.x) * t, z: rail, heading };
          const c = cost(on);
          if (c < Infinity) add(on, spent[at] + STEP * t + (way < 0 ? COST.back : 0) + c, at, null);
        }
        // Half way as well: a turn takes the corners out further than both its ends.
        const c = turn ? turning(p, next) : cost(next);
        if (c < Infinity) add(next, spent[at] + STEP + (turn ? 0.01 : 0) + (way < 0 ? COST.back : 0) + c, at, null);
      }
    }
    for (const turn of [1, -1]) {
      const next = { x: p.x, z: p.z, heading: turned(turn) };
      const c = turning(p, next);
      if (c < Infinity) add(next, spent[at] + SPIN * Math.abs(next.heading - p.heading) + c, at, null);
    }
  }
  return null;

  function collect(last: number): Pose[] {
    const out: Pose[] = [];
    for (let i = last; i >= 0; i = before[i]) out.push(...(via[i] ? [...via[i]!].reverse() : [poses[i]]));
    return out.reverse();
  }
}

/** searchRoute in one go. */
export function findRoute(...ask: Parameters<typeof searchRoute>): Route | null {
  const search = searchRoute(...ask);
  for (;;) {
    const step = search.next();
    if (step.done) return step.value;
  }
}

/** Rounds the corners off the steps of the search where that costs nothing, and measures the way. */
function smooth(poses: Pose[], cost: (p: Pose) => number, turning: (a: Pose, b: Pose) => number): Route {
  const line = [...poses];
  for (let round = 0; round < 4; round++) {
    for (let i = 1; i < line.length - 1; i++) {
      const [a, p, b] = [line[i - 1], line[i], line[i + 1]];
      const q = { x: (a.x + 2 * p.x + b.x) / 4, z: (a.z + 2 * p.z + b.z) / 4, heading: (a.heading + 2 * p.heading + b.heading) / 4 };
      if (cost(q) <= cost(p) + 1e-9 && turning(a, q) + turning(q, b) <= turning(a, p) + turning(p, b) + 1e-9) line[i] = q;
    }
  }
  const marks = [0];
  for (let i = 1; i < line.length; i++) {
    const [a, b] = [line[i - 1], line[i]];
    marks.push(marks[i - 1] + Math.max(Math.hypot(b.x - a.x, b.z - a.z), SPIN * Math.abs(b.heading - a.heading)));
  }
  return { path: line.map(({ x, z }) => ({ x, z })), headings: line.map(p => p.heading), marks };
}

/** Where somebody is `d` along a route. */
export function poseAlong(route: Route, d: number, out: Pose = { x: 0, z: 0, heading: 0 }): Pose {
  const { path, headings, marks } = route;
  let i = 1;
  while (i < marks.length - 1 && marks[i] < d) i++;
  if (marks.length < 2) return Object.assign(out, path[0], { heading: headings[0] });
  const long = marks[i] - marks[i - 1];
  const t = long > 0 ? Math.min(1, Math.max(0, (d - marks[i - 1]) / long)) : 1;
  out.x = path[i - 1].x + (path[i].x - path[i - 1].x) * t;
  out.z = path[i - 1].z + (path[i].z - path[i - 1].z) * t;
  out.heading = headings[i - 1] + (headings[i] - headings[i - 1]) * t;
  return out;
}
