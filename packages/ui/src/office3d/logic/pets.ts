// The company's pets (block U9, design 3.6): which ones are in the office, where each one wants to be, and how it gets
// there. Pure (no three, no React, no clock, no Math.random); covered by test/office3d/pets.test.ts. The same moment
// always gives the same picture, as with the idle walks of people (logic/idle.ts):
// - time is cut into 30-second slots. The cats and dogs take turns, so in any slot at most MAX_PETS_MOVING have a new
//   place to go to, and stepPets never lets more than that many walk at once either;
// - they walk on free floor and along the lanes people walk on, never into the rows of desks, through furniture or over
//   seats; a cat may jump onto an empty desk that it reaches from outside the rows, and onto a free seat of the sofa;
// - the goldfish and the parrot stay where they are;
// - a pet that follows somebody really does: while that person walks it trots a little way behind them, and lies down at
//   their feet once they sit (stepPets reads where people are); whoever is mad about pets always has one that does;
// - with reduced motion, a hidden view or the lowest picture quality everybody lies in its basket.
// Pets are only looked at: nothing here reads or changes tasks, plans or reviews.
import { idleHash, idleSlot, IDLE_SLOT_MS } from './idle.ts';
import { SEAT_Y, type Spot, type Vec2 } from './layout.ts';
import { angleDelta } from './motion.ts';
import { OCCUPANCY, occupancy, type Bounds, type OfficePlan } from './officePlan.ts';

export type PetKind = 'orange-cat' | 'tuxedo-cat' | 'shiba' | 'corgi' | 'goldfish' | 'parrot';
export type PetAct = 'walk' | 'stand' | 'sit' | 'lie' | 'nap';

export interface PetEntry {
  /** Asset key in the catalog: `pet.<kind>.default`. */
  key: string;
  kind: PetKind;
  label: string;
  /** Behind its icon in the shop. */
  color: string;
  /** What is said when somebody strokes it: a fixed line of its own. */
  petted: string;
  /** Stays in one place: a tank, a stand. */
  settled: boolean;
  /** Units per second. */
  speed: number;
}

const ENTRIES: readonly PetEntry[] = [
  { key: 'pet.orange-cat.default', kind: 'orange-cat', label: '橘猫', color: '#f2a14e', petted: '橘猫眯起眼睛，蹭了蹭你的手', settled: false, speed: 0.5 },
  { key: 'pet.tuxedo-cat.default', kind: 'tuxedo-cat', label: '黑白猫', color: '#5a5e6b', petted: '黑白猫竖起尾巴，呼噜呼噜', settled: false, speed: 0.52 },
  { key: 'pet.shiba.default', kind: 'shiba', label: '柴犬', color: '#e0a468', petted: '柴犬摇起尾巴，笑得很开心', settled: false, speed: 0.58 },
  { key: 'pet.corgi.default', kind: 'corgi', label: '柯基', color: '#edbf83', petted: '柯基扭着屁股蹦了一下', settled: false, speed: 0.5 },
  { key: 'pet.goldfish.default', kind: 'goldfish', label: '金鱼缸', color: '#8fd3ea', petted: '两条金鱼游过来看了看你', settled: true, speed: 0 },
  { key: 'pet.parrot.default', kind: 'parrot', label: '鹦鹉', color: '#7cc98a', petted: '鹦鹉拍了拍翅膀，冲你点点头', settled: true, speed: 0 },
];
export const PET_REGISTRY: Readonly<Record<PetKind, PetEntry>> = Object.freeze(Object.fromEntries(ENTRIES.map(e => [e.kind, e])) as Record<PetKind, PetEntry>);
export const PET_KINDS: readonly PetKind[] = ENTRIES.map(e => e.kind);

export function petOf(assetKey: string | null | undefined): PetEntry | null {
  return ENTRIES.find(e => e.key === assetKey) ?? null;
}

export const isCat = (kind: PetKind) => kind === 'orange-cat' || kind === 'tuxedo-cat';

/** At most this many pets that walk are in the picture; what stays in one place is always there … */
export const MAX_PETS = 4;
/** … and at most this many of them walk at the same time. */
export const MAX_PETS_MOVING = 2;

export interface Pet { id: string; kind: PetKind }

/**
 * Of the pets that walk, those in the office on day number `day`: all of them, or four that change every day while the
 * company has more. Whoever rests today comes out tomorrow. Which day it is, what was only just bought, and that a tank
 * or a stand takes no turns: logic/petRoster.ts.
 */
export function petsToday(owned: readonly Pet[], day: number): Pet[] {
  if (owned.length <= MAX_PETS) return [...owned];
  const step = Math.min(MAX_PETS, owned.length - MAX_PETS);
  const first = (((Math.floor(day) * step) % owned.length) + owned.length) % owned.length;
  return Array.from({ length: MAX_PETS }, (_, i) => owned[(first + i) % owned.length]);
}

// ---- The floor pets walk on --------------------------------------------------------------------

/** Side of a cell of the pets' grid: half a cell of the furniture grid, so the corridor beside the desks is open. */
export const PET_CELL = 0.2;

export interface PetFloor {
  cols: number;
  rows: number;
  origin: Vec2;
  /** 1: a pet may walk here (all such cells are connected). */
  open: Uint8Array;
  /** 1: also not a lane people walk along, so a basket or a tank may stand here. */
  quiet: Uint8Array;
}

const cellOf = (floor: Pick<PetFloor, 'cols' | 'rows' | 'origin'>, x: number, z: number): number => {
  const c = Math.floor((x - floor.origin.x) / PET_CELL + 1e-9);
  const r = Math.floor((z - floor.origin.z) / PET_CELL + 1e-9);
  return c < 0 || r < 0 || c >= floor.cols || r >= floor.rows ? -1 : r * floor.cols + c;
};
const middleOf = (floor: Pick<PetFloor, 'cols' | 'origin'>, i: number): Vec2 => ({
  x: floor.origin.x + ((i % floor.cols) + 0.5) * PET_CELL,
  z: floor.origin.z + (Math.floor(i / floor.cols) + 0.5) * PET_CELL,
});

/** Whether a pet may be at this point of the floor. */
export function onFloor(floor: PetFloor, x: number, z: number): boolean {
  const i = cellOf(floor, x, z);
  return i >= 0 && floor.open[i] === 1;
}

/** The rows of desks with the chairs and the aisles behind them; the corridor along them and the main aisle are outside. */
export function deskRows(plan: OfficePlan): Bounds | null {
  const zone = plan.zones.desks;
  if (!zone) return null;
  return { minX: plan.corridor.x + 0.2, maxX: zone.bounds.maxX, minZ: zone.bounds.minZ, maxZ: Math.min(zone.bounds.maxZ, plan.corridor.aisleZ - 0.1) };
}

/** `taken`: what the company put out (rugs may be walked on, the caller leaves them out). */
export function petFloor(plan: OfficePlan, taken: readonly Bounds[] = []): PetFloor {
  const grid = occupancy(plan, PET_CELL);
  const n = grid.cols * grid.rows;
  const base = { cols: grid.cols, rows: grid.rows, origin: grid.origin };
  const rows = deskRows(plan);
  const pad = 0.04;
  const around = (x: number, z: number, hx: number, hz: number): Bounds => ({ minX: x - hx, maxX: x + hx, minZ: z - hz, maxZ: z + hz });
  const solid: Bounds[] = [
    ...taken,
    around(plan.sofa.x, plan.sofa.z, plan.sofa.length / 2, 0.22), around(plan.floorLamp.x, plan.floorLamp.z, 0.12, 0.12),
    around(plan.shop.coatRack.x, plan.shop.coatRack.z, 0.12, 0.12), ...plan.plants.map(p => around(p.x, p.z, 0.16, 0.16)),
  ];
  const free = new Uint8Array(n);
  for (let i = 0; i < n; i++) {
    const v = grid.data[i];
    if (v !== OCCUPANCY.free && v !== OCCUPANCY.lane) continue;
    const { x, z } = middleOf(base, i);
    if (rows && x > rows.minX && x < rows.maxX && z > rows.minZ && z < rows.maxZ) continue;
    if (solid.some(b => x > b.minX - pad && x < b.maxX + pad && z > b.minZ - pad && z < b.maxZ + pad)) continue;
    free[i] = 1;
  }
  // Only what hangs together with the corridor: nobody is ever sent behind a wall.
  const open = new Uint8Array(n);
  const start = nearestCell(base, free, plan.corridor.x, plan.corridor.aisleZ);
  const queue = start < 0 ? [] : [start];
  if (start >= 0) open[start] = 1;
  for (let k = 0; k < queue.length; k++) {
    for (const j of besideOf(base, queue[k])) if (free[j] && !open[j]) { open[j] = 1; queue.push(j); }
  }
  const quiet = new Uint8Array(n);
  for (let i = 0; i < n; i++) quiet[i] = open[i] && grid.data[i] === OCCUPANCY.free ? 1 : 0;
  return { ...base, open, quiet };
}

function besideOf(floor: Pick<PetFloor, 'cols' | 'rows'>, i: number): number[] {
  const c = i % floor.cols;
  const r = Math.floor(i / floor.cols);
  const out: number[] = [];
  if (c > 0) out.push(i - 1);
  if (c + 1 < floor.cols) out.push(i + 1);
  if (r > 0) out.push(i - floor.cols);
  if (r + 1 < floor.rows) out.push(i + floor.cols);
  return out;
}

function nearestCell(floor: Pick<PetFloor, 'cols' | 'rows' | 'origin'>, open: Uint8Array, x: number, z: number, within = Infinity): number {
  let best = -1;
  let least = within * within;
  for (let i = 0; i < open.length; i++) {
    if (!open[i]) continue;
    const m = middleOf(floor, i);
    const d = (m.x - x) ** 2 + (m.z - z) ** 2;
    if (d < least) [best, least] = [i, d];
  }
  return best;
}

/** The way over the floor between two points, as short as the grid allows, its corners rounded; null when there is none. */
export function petWay(floor: PetFloor, from: Vec2, to: Vec2): Vec2[] | null {
  const a = nearestCell(floor, floor.open, from.x, from.z);
  const b = nearestCell(floor, floor.open, to.x, to.z);
  if (a < 0 || b < 0) return null;
  // Breadth first from the end; four directions first and then the slants between open cells, so nothing is cut.
  const steps = new Int32Array(floor.open.length).fill(-1);
  steps[b] = 0;
  const queue = [b];
  for (let k = 0; k < queue.length && steps[a] < 0; k++) {
    for (const j of besideOf(floor, queue[k])) if (floor.open[j] && steps[j] < 0) { steps[j] = steps[queue[k]] + 1; queue.push(j); }
  }
  if (steps[a] < 0) return null;
  const cells = [a];
  for (let at = a; at !== b;) {
    const next = besideOf(floor, at).filter(j => steps[j] === steps[at] - 1);
    // Two steps at once over a corner when both ways round it are free.
    const slant = next.flatMap(j => besideOf(floor, j)).find((j, _, all) => steps[j] === steps[at] - 2 && all.filter(k => k === j).length === 2);
    at = slant ?? next[0];
    cells.push(at);
  }
  let way: Vec2[] = [{ x: from.x, z: from.z }, ...cells.slice(1, -1).map(i => middleOf(floor, i)), { x: to.x, z: to.z }];
  for (let round = 0; round < 2; round++) way = rounded(way);
  return way;
}

/** Every corner cut at a quarter of its two sides: the new points lie on the old way, so they stay on the floor. */
function rounded(way: readonly Vec2[]): Vec2[] {
  if (way.length < 3) return [...way];
  const mix = (a: Vec2, b: Vec2, t: number): Vec2 => ({ x: a.x + (b.x - a.x) * t, z: a.z + (b.z - a.z) * t });
  const out: Vec2[] = [way[0]];
  for (let i = 1; i + 1 < way.length; i++) out.push(mix(way[i], way[i - 1], 0.25), mix(way[i], way[i + 1], 0.25));
  out.push(way[way.length - 1]);
  return out;
}

// ---- Where they want to be ---------------------------------------------------------------------

/** Somebody in the room, as far as a pet cares. */
export interface PetPerson { id: string; spot: Pick<Spot, 'x' | 'z' | 'rotationY' | 'pose' | 'kind'> }

export type PetWhy = 'home' | 'stroll' | 'sofa' | 'desk' | 'company' | 'follow' | 'payday';

export interface PetGoal {
  x: number;
  y: number;
  z: number;
  heading: number;
  act: PetAct;
  why: PetWhy;
  /** Beside whom (company, follow, payday). */
  person?: string;
  /** Where that person's place is; while they are not there yet, a follower trots behind them. */
  lead?: Vec2;
  /** That person is mad about pets: who follows them walks before anybody else does. */
  loved?: boolean;
  /** Once round this person before sitting down (paydayRound). */
  round?: Vec2[];
  /** The same goal keeps the same name: a pet sets off only when it changes. */
  name: string;
}

export interface PetHome extends Vec2 { heading: number }

export interface PetInput {
  now: number;
  plan: OfficePlan;
  floor: PetFloor;
  /** Who is out today (logic/petRoster.ts). */
  pets: readonly Pet[];
  /** Where the baskets, the tank and the stand are (petHomes), if the caller knows; it may hold resting pets, too. */
  homes?: ReadonlyMap<string, PetHome>;
  people: readonly PetPerson[];
  /** Members paid within the last PAYDAY_MS. */
  paid?: readonly string[];
  /** Members who are mad about pets (logic/petLovers.ts): pets seek their company first, and more often. */
  lovers?: ReadonlySet<string>;
  /** Where pets like to have their things (a pet corner); without it the quiet floor of the lounge. */
  corner?: Vec2 | null;
  /** False with reduced motion, a hidden view or the lowest picture quality: everybody lies at home. */
  enabled: boolean;
}

/** How long a payday makes somebody interesting. */
export const PAYDAY_MS = 45_000;
/** The seat of a sofa and the top of a desk. */
const SOFA_Y = SEAT_Y + 0.1;
const DESK_Y = 0.384;
/** A cat gets onto an empty desk from open floor at most this far away: over the empty chair, never along the row. */
const DESK_REACH = 0.9;

const far = (a: Vec2, b: Vec2) => Math.hypot(a.x - b.x, a.z - b.z);
const facing = (from: Vec2, to: Vec2) => Math.atan2(to.x - from.x, to.z - from.z);

/** The middle of the pet corner the company bought (logic/facilities.ts); null without one. */
export function petCorner(plan: Pick<OfficePlan, 'facilities'>): Vec2 | null {
  const things = plan.facilities.find(f => f.id === 'facility.pet-corner')?.things;
  if (!things?.length) return null;
  const [xs, zs] = [things.flatMap(t => [t.minX, t.maxX]), things.flatMap(t => [t.minZ, t.maxZ])];
  return { x: (Math.min(...xs) + Math.max(...xs)) / 2, z: (Math.min(...zs) + Math.max(...zs)) / 2 };
}

/**
 * Where the basket, the tank or the stand of every pet is: on quiet floor around the pet corner or the lounge, away from
 * each other and from everybody's seat. What stands still takes the places by the wall, and takes them first: a tank does
 * not move because a dog was bought.
 */
export function petHomes(plan: OfficePlan, floor: PetFloor, pets: readonly Pet[], corner: Vec2 | null = null): Map<string, PetHome> {
  const lounge = plan.zones.lounge?.bounds;
  const middle = corner ?? (lounge ? { x: (lounge.minX + lounge.maxX) / 2, z: (lounge.minZ + lounge.maxZ) / 2 } : { x: 0, z: 0 });
  const seats = [...plan.lounge, ...plan.waiting];
  const roomy = (i: number) => {
    // All eight cells around are open too: 0.6 across, a basket with its rim.
    const c = i % floor.cols;
    const r = Math.floor(i / floor.cols);
    if (c < 1 || r < 1 || c + 1 >= floor.cols || r + 1 >= floor.rows) return false;
    for (let dr = -1; dr <= 1; dr++) for (let dc = -1; dc <= 1; dc++) if (!floor.quiet[i + dr * floor.cols + dc]) return false;
    return true;
  };
  const cells: Vec2[] = [];
  for (let i = 0; i < floor.quiet.length; i++) if (floor.quiet[i] && roomy(i)) cells.push(middleOf(floor, i));
  const out = new Map<string, PetHome>();
  for (const pet of [...pets.filter(p => PET_REGISTRY[p.kind].settled), ...pets.filter(p => !PET_REGISTRY[p.kind].settled)]) {
    const wall = PET_REGISTRY[pet.kind].settled;
    const cost = (p: Vec2) => far(p, middle) + (wall ? Math.min(p.x + plan.halfW, 3) * 0.5 : 0) + (seats.some(s => far(s, p) < 0.42) ? 4 : 0);
    let best: Vec2 | null = null;
    let least = Infinity;
    for (const p of cells) {
      if ([...out.values()].some(h => far(h, p) <= 0.62)) continue;
      const c = cost(p);
      if (c < least - 1e-9) [best, least] = [p, c];
    }
    // No room for a basket at all: at least on open floor.
    best ??= middleOf(floor, Math.max(0, nearestCell(floor, floor.open, middle.x, middle.z)));
    // Towards the viewer, a little to the side.
    out.set(pet.id, { ...best, heading: ((idleHash(pet.id, 'home') % 100) / 100 - 0.5) * 0.9 + 0.35 });
  }
  return out;
}

/** The slot of the last turn of the pet that is number `i` of `n` walking ones: whoever has a turn may go somewhere else. */
export function lastTurn(i: number, n: number, slot: number): number {
  const period = Math.max(2, Math.ceil(n / MAX_PETS_MOVING));
  return slot - ((((slot + i) % period) + period) % period);
}

/** What a pet feels like doing; the numbers are shares. */
const LIKES: Record<'cat' | 'dog', ReadonlyArray<readonly [PetWhy, number]>> = {
  cat: [['home', 24], ['sofa', 24], ['stroll', 22], ['company', 18], ['desk', 12]],
  dog: [['home', 18], ['stroll', 24], ['company', 30], ['follow', 28]],
};
/** What is added while somebody is there who is mad about pets; then cats follow, too. */
const LOVED: ReadonlyArray<readonly [PetWhy, number]> = [['company', 40], ['follow', 40]];

/** For so many slots (four minutes) the same pet keeps to a member who is mad about pets. */
const FRIEND_SLOTS = 8;

/**
 * Who keeps to whom: every member who is mad about pets has one pet that goes wherever they go, another one after a few
 * minutes; no more of them than may walk at once. Pet id to member id.
 */
export function petFriends(walkers: readonly Pet[], people: readonly PetPerson[], lovers: ReadonlySet<string>, slot: number): Map<string, string> {
  const out = new Map<string, string>();
  for (const id of people.map(p => p.id).filter(p => lovers.has(p)).sort().slice(0, MAX_PETS_MOVING)) {
    const free = walkers.filter(p => !out.has(p.id));
    if (free.length > 0) out.set(free[(idleHash(id, 'friend') + Math.floor(slot / FRIEND_SLOTS)) % free.length].id, id);
  }
  return out;
}

/** A free point of the floor beside somebody, not in front of their feet, that no other pet has. */
export function besidePerson(floor: PetFloor, at: Vec2, from: Vec2, taken: readonly Vec2[] = [], people: readonly Vec2[] = [], front: Vec2 = at): Vec2 | null {
  let best: Vec2 | null = null;
  let least = Infinity;
  for (let i = 0; i < floor.open.length; i++) {
    if (!floor.open[i]) continue;
    const p = middleOf(floor, i);
    const d = far(p, at);
    if (d < 0.34 || d > 0.85 || taken.some(t => far(t, p) < 0.4) || people.some(q => far(q, p) < 0.34)) continue;
    const cost = Math.abs(d - 0.5) * 2 + far(p, from) * 0.15 + far(p, front);
    if (cost < least - 1e-9) [best, least] = [p, cost];
  }
  return best;
}

/** The nearest free point of the floor to somebody who sits where no pet goes: the aisle at the end of their row. */
function nearestTo(floor: PetFloor, at: Vec2, taken: readonly Vec2[], people: readonly Vec2[]): Vec2 | null {
  let best: Vec2 | null = null;
  let least = Infinity;
  for (let i = 0; i < floor.open.length; i++) {
    if (!floor.open[i]) continue;
    const p = middleOf(floor, i);
    const d = far(p, at);
    if (d < 0.34 || d >= least || taken.some(t => far(t, p) < 0.4) || people.some(q => far(q, p) < 0.34)) continue;
    [best, least] = [p, d];
  }
  return best;
}

/** Points of a whole turn. */
const TURN = 12;
/** A person can be walked round at one of these distances. */
const ROUND = [0.5, 0.6, 0.7];

/**
 * The happy lap of payday, ending at `at` where the pet sits down: once round the person where there is room all round
 * them; as much of that circle as there is (at least half of it) and back; or, when a wall, a sofa or the desks leave
 * less than that, a small circle of its own beside `at`. `others`: people the way must not touch. Null only when the
 * floor has no room for the small circle either.
 */
export function paydayRound(floor: PetFloor, person: Vec2, at: Vec2, others: readonly Vec2[] = []): Vec2[] | null {
  const start = facing(person, at);
  const on = (p: Vec2) => onFloor(floor, p.x, p.z) && others.every(o => far(o, p) >= 0.3);
  const ring = (middle: Vec2, r: number, from: number, n: number): Vec2[] => Array.from({ length: n }, (_, k) => {
    const a = from + (k / n) * Math.PI * 2;
    return { x: middle.x + Math.sin(a) * r, z: middle.z + Math.cos(a) * r };
  });
  let arc: Vec2[] = [];
  for (const r of ROUND) {
    const points = ring(person, r, start, TURN);
    const free = points.map(on);
    if (free.every(Boolean)) return [...points, points[0]];
    // How far one can go to either side of where the pet comes from.
    let [ahead, back] = [0, 0];
    while (free[0] && free[ahead + 1]) ahead++;
    while (free[0] && free[TURN - 1 - back]) back++;
    if (ahead + back < TURN / 2 || ahead + back + 1 <= arc.length) continue;
    arc = Array.from({ length: ahead + back + 1 }, (_, k) => points[(k - back + TURN) % TURN]);
  }
  if (arc.length > 0) return [...arc, ...arc.slice(0, -1).reverse()];
  let best: Vec2[] | null = null;
  let least = Infinity;
  for (let i = 0; i < floor.open.length; i++) {
    // A corner of four cells: a lane two cells wide is enough.
    const middle = { x: floor.origin.x + (i % floor.cols) * PET_CELL, z: floor.origin.z + Math.floor(i / floor.cols) * PET_CELL };
    const d = far(middle, at);
    if (d >= least || d > 1.2) continue;
    const points = ring(middle, PET_CELL * 0.95, facing(middle, at), 8);
    if (points.every(on)) [best, least] = [[...points, points[0]], d];
  }
  return best;
}

/** Where every pet wants to be now. Pets in the order given; a place is never given twice. */
export function petGoals(input: PetInput): Map<string, PetGoal> {
  const { plan, floor, pets, people } = input;
  const homes = input.homes ?? petHomes(plan, floor, pets, input.corner ?? null);
  const out = new Map<string, PetGoal>();
  const walkers = pets.filter(p => !PET_REGISTRY[p.kind].settled);
  const slot = idleSlot(input.now);
  // Nobody settles down on somebody else's basket.
  const taken: Vec2[] = [...homes.values()];
  const give = (id: string, goal: PetGoal) => {
    out.set(id, goal);
    taken.push(goal);
  };
  const atHome = (pet: Pet, act: PetAct): PetGoal => {
    const h = homes.get(pet.id)!;
    return { x: h.x, y: 0, z: h.z, heading: h.heading, act, why: 'home', name: `home:${act}` };
  };
  for (const pet of pets) {
    if (PET_REGISTRY[pet.kind].settled) give(pet.id, atHome(pet, 'stand'));
    else if (!input.enabled) give(pet.id, atHome(pet, 'lie'));
  }
  if (!input.enabled) return out;

  const paid = new Set(input.paid ?? []);
  const lovers = input.lovers ?? new Set<string>();
  const loved = people.some(p => lovers.has(p.id));
  const sitters = people.filter(p => p.spot.kind !== 'desk');
  const spots = people.map(p => p.spot);
  const friends = petFriends(walkers, people, lovers, slot);
  const followers = (p: PetPerson) => walkers.filter(w => (out.get(w.id)?.why === 'follow' && out.get(w.id)?.person === p.id) || (!out.has(w.id) && friends.get(w.id) === p.id)).length;
  walkers.forEach((pet, i) => {
    const turn = lastTurn(i, walkers.length, slot);
    const from = homes.get(pet.id)!;
    /** The same order for the same pet and turn, whoever comes and goes: a pet keeps its place until that is taken. */
    const shuffled = <T>(list: readonly T[], name: (t: T) => string) => [...list].sort((a, b) => idleHash(pet.id, turn, name(a)) - idleHash(pet.id, turn, name(b)));
    const freeOf = (p: Vec2, room = 0.45) => taken.every(t => far(t, p) >= room);
    const beside = (person: PetPerson, why: 'company' | 'follow' | 'payday'): PetGoal | null => {
      const { spot } = person;
      // Whoever likes pets has them where the hands are.
      const front = lovers.has(person.id) ? { x: spot.x + Math.sin(spot.rotationY) * 0.5, z: spot.z + Math.cos(spot.rotationY) * 0.5 } : spot;
      const at = besidePerson(floor, spot, from, taken, spots, front) ?? (why === 'company' ? null : nearestTo(floor, spot, taken, spots));
      if (!at) return null;
      const goal: PetGoal = {
        ...at, y: 0, heading: facing(at, spot), act: why === 'follow' && spot.pose === 'sit' ? 'lie' : 'sit', why,
        person: person.id, lead: { x: spot.x, z: spot.z }, name: `${why}:${person.id}`,
      };
      if (lovers.has(person.id)) goal.loved = true;
      if (why === 'payday') goal.round = paydayRound(floor, spot, at, spots.filter(s => s !== spot)) ?? undefined;
      return goal;
    };
    const tryOne = (why: PetWhy): PetGoal | null => {
      if (why === 'home') return atHome(pet, idleHash(pet.id, turn, 'asleep') % 3 ? 'nap' : 'lie');
      if (why === 'sofa') {
        const seat = shuffled(plan.lounge.filter(s => s.kind === 'lounge' && Math.abs(s.z - plan.sofa.z) < 0.4), s => `${s.x},${s.z}`)
          .find(s => freeOf(s) && people.every(p => far(p.spot, s) > 0.3));
        if (!seat) return null;
        return { x: seat.x, y: SOFA_Y, z: plan.sofa.z + 0.03, heading: 0.5, act: idleHash(pet.id, turn, 'asleep') % 2 ? 'nap' : 'lie', why, name: `sofa:${seat.x},${seat.z}` };
      }
      if (why === 'desk') {
        const desk = shuffled(plan.emptyDesks, d => `${d.row},${d.col}`).find(d => freeOf(d) && nearestCell(floor, floor.open, d.x, d.z, DESK_REACH) >= 0);
        if (!desk) return null;
        return { x: desk.x - 0.12, y: DESK_Y, z: desk.z + 0.1, heading: 0.25, act: 'sit', why, name: `desk:${desk.row},${desk.col}` };
      }
      if (why === 'company' || why === 'follow') {
        // Company is kept to those who rest; a follower stays with its person, whatever they do.
        // No more of them follow one person than may walk at once: the rest could only stand and look on.
        const all = shuffled(why === 'company' ? sitters : people.filter(p => followers(p) < MAX_PETS_MOVING), p => p.id);
        for (const person of [...all.filter(p => lovers.has(p.id)), ...all.filter(p => !lovers.has(p.id))]) {
          const goal = beside(person, why);
          if (goal) return goal;
        }
        return null;
      }
      // Somewhere on the floor, not too near.
      const cells: number[] = [];
      for (let k = 0; k < floor.open.length; k++) if (floor.quiet[k]) cells.push(k);
      for (let k = 0; k < 12 && cells.length > 0; k++) {
        const p = middleOf(floor, cells[idleHash(pet.id, turn, 'stroll', k) % cells.length]);
        if (!freeOf(p) || far(p, from) < 1 || people.some(q => far(q.spot, p) < 0.35)) continue;
        return { ...p, y: 0, heading: ((idleHash(pet.id, turn, 'look') % 100) / 100 - 0.5) * 2.4, act: idleHash(pet.id, turn, 'rest') % 3 ? 'sit' : 'stand', why: 'stroll', name: `stroll:${turn}` };
      }
      return null;
    };
    // Everybody paid gets a visit, at a desk too, before anybody gets a second one.
    const visited = (p: PetPerson) => [...out.values()].filter(g => g.why === 'payday' && g.person === p.id).length;
    for (const person of shuffled(people.filter(p => paid.has(p.id)), p => p.id).sort((a, b) => visited(a) - visited(b))) {
      const goal = beside(person, 'payday');
      if (goal) return give(pet.id, goal);
    }
    const friend = people.find(p => p.id === friends.get(pet.id));
    const with_ = friend && beside(friend, 'follow');
    if (with_) return give(pet.id, with_);
    const own = LIKES[isCat(pet.kind) ? 'cat' : 'dog'];
    const likes = loved ? [...own, ...LOVED] : own;
    let pick = idleHash(pet.id, turn, 'mood') % likes.reduce((n, [, share]) => n + share, 0);
    const first = likes.findIndex(([, share]) => (pick -= share) < 0);
    for (let k = 0; k < likes.length; k++) {
      const goal = tryOne(likes[(first + k) % likes.length][0]);
      if (goal) return give(pet.id, goal);
    }
    give(pet.id, atHome(pet, 'lie'));
  });
  return out;
}

/** When petGoals next says something new by itself. */
export const nextPetChange = (now: number) => (idleSlot(now) + 1) * IDLE_SLOT_MS;

// ---- Getting there -----------------------------------------------------------------------------

export interface PetMotion {
  x: number;
  y: number;
  z: number;
  heading: number;
  act: PetAct;
  /** Name of the goal it is at, or on its way to. */
  goal: string;
  /** Where it was last sent, and where the person it went to had their place then. */
  to: Vec2;
  lead?: Vec2;
  /** It trots behind somebody who is on their way. */
  trails: boolean;
  way: { points: Vec2[]; length: number; gone: number; fromY: number; toY: number } | null;
  /** Steps taken (scene/petPose.ts). */
  gait: number;
}

export function petAt(goal: PetGoal): PetMotion {
  return { x: goal.x, y: goal.y, z: goal.z, heading: goal.heading, act: goal.act, goal: goal.name, to: { x: goal.x, z: goal.z }, lead: goal.lead, trails: false, way: null, gait: 0 };
}

/** One jump up or down takes this much of the way: all of it that is not open floor. */
const leapOf = (height: number) => (height > 0.35 ? 1 : 0.6);
const STRIDE = 0.17;

function along(points: readonly Vec2[], d: number): Vec2 {
  let rest = d;
  for (let i = 1; i < points.length; i++) {
    const seg = far(points[i - 1], points[i]);
    if (rest <= seg && seg > 0) return { x: points[i - 1].x + ((points[i].x - points[i - 1].x) * rest) / seg, z: points[i - 1].z + ((points[i].z - points[i - 1].z) * rest) / seg };
    rest -= seg;
  }
  return points[points.length - 1];
}
const lengthOf = (points: readonly Vec2[]) => points.reduce((n, p, i) => (i ? n + far(points[i - 1], p) : 0), 0);

/** A follower stays this far behind somebody who walks … */
export const TRAIL = 0.5;
/** … starts again when they are this far away … */
const TRAIL_MOST = 0.65;
/** … trots as fast as this, a little faster than people walk on the whole (logic/motion.ts WALK_SPEED) … */
const TROT = 1.15;
/** … and runs the faster the further it has fallen behind, up to this: people are half as fast again in mid-walk. */
const RUN = 2.2;
/** Nearer than this to their place, somebody has arrived. */
const ARRIVED = 0.15;

/** How fast a pet goes after its person when they are `d` apart. */
const chase = (d: number) => Math.min(RUN, TROT + Math.max(0, d - TRAIL_MOST) * 2);

/**
 * Moves every pet on by `dt` seconds, in place. A pet whose goal changed sets off, and so does one whose person has
 * gone somewhere else, but never more than MAX_PETS_MOVING at once. Whoever follows somebody who is on their way goes
 * first, those of a member who is mad about pets before the others: a place to walk is theirs until that person has
 * arrived, and a pet that only strolls stops for them. The others wait where they are until somebody has arrived.
 * `still`: everybody is where they want to be at once. `live`: where people are at this moment. True while a pet walks
 * or waits to.
 */
export function stepPets(
  pets: readonly Pet[], motions: Map<string, PetMotion>, goals: ReadonlyMap<string, PetGoal>, floor: PetFloor, dt: number, still = false, live?: ReadonlyMap<string, Vec2>,
): boolean {
  for (const id of [...motions.keys()]) if (!goals.has(id)) motions.delete(id);
  /** The person a pet follows, where they are now. */
  const followed = (goal: PetGoal) => (goal.why === 'follow' && goal.lead ? live?.get(goal.person!) : undefined);
  const onTheWay = (goal: PetGoal) => {
    const person = followed(goal);
    return !!person && far(person, goal.lead!) > ARRIVED;
  };
  const first = still ? [] : pets.filter(p => motions.has(p.id) && PET_REGISTRY[p.kind].speed > 0 && !!goals.get(p.id) && onTheWay(goals.get(p.id)!))
    .sort((a, b) => Number(!!goals.get(b.id)!.loved) - Number(!!goals.get(a.id)!.loved)).slice(0, MAX_PETS_MOVING).map(p => p.id);
  // Whoever strolls makes room, unless it is in the middle of a jump or of the lap of payday.
  let room = MAX_PETS_MOVING - first.length;
  for (const [id, m] of motions) {
    if (!m.way || first.includes(id)) continue;
    if (room > 0 || m.y > 0 || goals.get(id)?.why === 'payday') room--;
    else Object.assign(m, { way: null, act: 'stand', goal: '', trails: false });
  }
  let waiting = false;
  /** Whether this one may set off now. */
  const may = (id: string) => (first.includes(id) ? [...motions.values()].filter(m => m.way).length < MAX_PETS_MOVING : room > 0);
  for (const pet of pets) {
    const goal = goals.get(pet.id);
    if (!goal) continue;
    const m = motions.get(pet.id);
    const speed = PET_REGISTRY[pet.kind].speed;
    if (!m || still || speed === 0) {
      // First seen, or nothing may move.
      if (!m) motions.set(pet.id, petAt(goal));
      else if (m.goal !== goal.name || m.way || far(m, goal) > 1e-6) Object.assign(m, petAt(goal), { gait: m.gait });
      continue;
    }
    const person = followed(goal);
    const trails = !!person && onTheWay(goal);
    const fresh = m.goal !== goal.name;
    // Behind them on their way; otherwise the place beside them, again when that is somewhere else now.
    const to = (trails && behind(floor, m, person)) || goal;
    const moved = far(m.to, goal) > 0.05 || Math.abs((m.way ? m.way.toY : m.y) - goal.y) > 0.05;
    const pose = !m.way && far(m, goal) < 0.05 && Math.abs(m.y - goal.y) < 0.05 && m.act !== goal.act;
    const wants = trails
      ? (m.y === 0 || !m.way) && far(m, person) > TRAIL_MOST && far(to, m) > 0.1 && (!m.way || far(m.to, to) > 0.3)
      : fresh || m.trails || moved || pose || (!!goal.lead && !!m.lead && far(m.lead, goal.lead) > 0.05);
    if (trails && fresh && !m.way && !wants && m.y === 0) Object.assign(m, { goal: goal.name, act: 'stand', trails: true });
    else if (wants && (m.way || may(pet.id))) {
      // The lap of payday is run once.
      const round = fresh && !trails ? goal.round : undefined;
      const next = { goal: goal.name, to: { x: to.x, z: to.z }, lead: goal.lead, trails };
      if (far(m, to) < 0.05 && Math.abs(m.y - goal.y) < 0.05 && !round) {
        // Only lies down or sits up.
        if (m.way && !first.includes(pet.id)) room++;
        Object.assign(m, next, { act: trails ? 'stand' : goal.act, way: null });
      } else {
        const way = petWay(floor, m, round ? round[0] : to);
        if (way) {
          const points = round ? [...way, ...round.slice(1), { x: goal.x, z: goal.z }] : way;
          if (!m.way && !first.includes(pet.id)) room--;
          Object.assign(m, next, { act: 'walk', way: { points, length: lengthOf(points), gone: 0, fromY: m.y, toY: goal.y } });
        } else Object.assign(m, next);
      }
    } else if (wants) waiting = true;
    if (!m.way) {
      // Turns to where it wants to look, sitting or lying; after somebody who walks off, on its feet.
      if (m.goal === goal.name) m.heading += turnStep(m.heading, trails ? facing(m, person) : goal.heading, dt * 3);
      continue;
    }
    const w = m.way;
    // After its person it hurries, also on the last bit once they have arrived.
    const behindBy = person ? far(m, person) : 0;
    const pace = m.trails || behindBy > 1 ? Math.max(speed, chase(behindBy)) : speed;
    w.gone = Math.min(w.length, w.gone + pace * dt);
    // Running takes longer steps, not more of them.
    m.gait += (Math.min(pace, TROT) * dt) / STRIDE;
    const at = along(w.points, w.gone);
    const ahead = along(w.points, Math.min(w.length, w.gone + 0.12));
    if (far(at, ahead) > 1e-4) m.heading += turnStep(m.heading, facing(at, ahead), dt * 7);
    m.x = at.x;
    m.z = at.z;
    m.y = jumpHeight(w.gone, w.length, w.fromY, w.toY);
    if (w.gone >= w.length) {
      Object.assign(m, { way: null, y: w.toY, act: m.goal === goal.name && !m.trails ? goal.act : 'stand' });
      if (!first.includes(pet.id)) room++;
    }
  }
  return waiting || [...motions.values()].some(m => m.way);
}

/**
 * Where to look for a pet: where it is, or, while it is on its way or waits to set off, where it is going. `there`: it is
 * at rest, which a stop on the way is not.
 */
export function petPlace(goal: PetGoal, motion: PetMotion): Vec2 & { there: boolean } {
  const there = !motion.way && !motion.trails && motion.goal === goal.name;
  const { x, z } = there ? motion : goal;
  return { x, z, there };
}

/**
 * The point of the floor TRAIL behind somebody, on the side the pet comes from. Null while they walk where no pet goes,
 * between the rows of desks: then it takes its own way round to where they will be.
 */
function behind(floor: PetFloor, pet: Vec2, person: Vec2): Vec2 | null {
  const d = Math.max(1e-6, far(pet, person));
  let i = nearestCell(floor, floor.open, person.x + ((pet.x - person.x) / d) * TRAIL, person.z + ((pet.z - person.z) / d) * TRAIL, TRAIL);
  if (i < 0) return null;
  // Something stands between them: round it, to the floor right beside them.
  if (far(middleOf(floor, i), pet) <= 0.1) i = nearestCell(floor, floor.open, person.x, person.z);
  return middleOf(floor, i);
}

// ---- Stroked by members -------------------------------------------------------------------------

export interface MemberStroke { pet: string; person: string; pose: Spot['pose'] }

/** A hand reaches this far down to a pet. */
const REACH = 0.9;
/** Further apart than this, a pet and the member it was with have parted. */
const PARTED = 1.5;

/**
 * Whom a member who is mad about pets strokes now: a pet that has come to them and sits there, while they rest. Once a
 * visit, however long that lasts: `done` holds who last stroked each pet on the visit that still goes on, and is written
 * here. A visit is over when the two are apart, or the pet has settled down out of reach. `live`: where people are.
 */
export function strokesOfLovers(goals: ReadonlyMap<string, PetGoal>, motions: ReadonlyMap<string, PetMotion>, people: readonly PetPerson[], lovers: ReadonlySet<string>, done: Map<string, string>, live?: ReadonlyMap<string, Vec2>): MemberStroke[] {
  if (lovers.size === 0) return [];
  const out: MemberStroke[] = [];
  const bodyOf = (id: string): Vec2 | undefined => live?.get(id) ?? people.find(p => p.id === id)?.spot;
  for (const [pet, by] of [...done]) {
    const m = motions.get(pet);
    const at = bodyOf(by);
    const apart = m && at ? far(m, at) : Infinity;
    if (apart > PARTED || (apart > REACH && !m!.way && !m!.trails && m!.goal === goals.get(pet)?.name)) done.delete(pet);
  }
  for (const [pet, goal] of goals) {
    const m = motions.get(pet);
    if (!goal.person || !lovers.has(goal.person) || !m || m.way || m.trails || m.goal !== goal.name || done.has(pet)) continue;
    const person = people.find(p => p.id === goal.person);
    // One pet at a time, and nobody leaves their work for it or stops on their way.
    if (!person || person.spot.kind === 'desk' || far(m, person.spot) > REACH || far(bodyOf(person.id)!, person.spot) > ARRIVED || out.some(s => s.person === person.id)) continue;
    done.set(pet, person.id);
    out.push({ pet, person: person.id, pose: person.spot.pose });
  }
  return out;
}

function turnStep(from: number, to: number, most: number): number {
  const d = angleDelta(from, to);
  return Math.max(-most, Math.min(most, d));
}

/** On the floor between the jump down at the start and the jump up at the end, each a small bow. */
export function jumpHeight(gone: number, length: number, fromY: number, toY: number): number {
  const [down, up] = [Math.min(leapOf(fromY), length / 2), Math.min(leapOf(toY), length / 2)];
  const leap = (t: number, a: number, b: number) => a + (b - a) * t + Math.sin(t * Math.PI) * 0.1;
  if (fromY > 0 && gone < down) return leap(gone / down, fromY, 0);
  if (toY > 0 && gone > length - up) return leap((gone - (length - up)) / up, 0, toY);
  return 0;
}

/** Pets walk only where people do, too: not with reduced motion, in a hidden view or at the lowest picture quality. */
export const petsMayMove = (view: { reducedMotion: boolean; visible: boolean; lively: boolean }): boolean => !view.reducedMotion && view.visible && view.lively;

// ---- Switches of the screenshot and performance drivers ------------------------------------------

/** One pet of the test switch; with `x` and `z` it stays there, doing `act`. */
export interface PetDemo extends Pet { pin?: PetGoal }

/**
 * Test only: `window.__AO_OFFICE3D_PETS__` set before the view opens, an array of kinds or of
 * `{ kind, x, z, heading?, act? }`. Anything else is ignored; nothing is stored or sent. null: not set.
 */
export function petsOverride(globalObject: unknown): PetDemo[] | null {
  const raw = (globalObject as { __AO_OFFICE3D_PETS__?: unknown } | undefined)?.__AO_OFFICE3D_PETS__;
  if (!Array.isArray(raw)) return null;
  let walkers = 0;
  return raw.slice(0, PET_KINDS.length).flatMap((row: unknown, i): PetDemo[] => {
    const r = (typeof row === 'string' ? { kind: row } : row && typeof row === 'object' ? row : {}) as Record<string, unknown>;
    if (!PET_KINDS.includes(r.kind as PetKind)) return [];
    if (!PET_REGISTRY[r.kind as PetKind].settled && ++walkers > MAX_PETS) return [];
    const pet: PetDemo = { id: `demo-pet-${i}`, kind: r.kind as PetKind };
    if (typeof r.x === 'number' && typeof r.z === 'number' && Number.isFinite(r.x) && Number.isFinite(r.z)) {
      const act = (['walk', 'stand', 'sit', 'lie', 'nap'] as const).find(a => a === r.act) ?? 'sit';
      pet.pin = { x: r.x, y: 0, z: r.z, heading: typeof r.heading === 'number' && Number.isFinite(r.heading) ? r.heading : 0, act, why: 'home', name: 'pin' };
    }
    return [pet];
  });
}
