// The ten facilities the company can buy (block U10): fixed groups of furniture with places where resting people use
// them. This file says where each group stands and who may stand or sit where; scene/facilityParts.ts draws them and
// logic/routine.ts sends people there. A facility nobody bought is not in the plan at all.
// Pure (no three, no React); covered by test/office3d/facilities.test.ts.
//
// Measures are those of logic/officePlan.ts (x from the left wall, z from the back wall). Every group stands where
// the room of its level leaves the floor open, and at the same place at every higher level, so a purchase never
// moves later. Tall things stand with their back to the wall or to the rows of desks, so from the usual view
// nobody disappears behind them. Like every other place, each way out ends on the corridor's long leg.
import type { Spot, Vec2 } from './layout.ts';
import type { Bounds } from './officePlan.ts';

export const FACILITY_IDS = [
  'facility.print-corner', 'facility.pet-corner', 'facility.reading-corner', 'facility.tea-room', 'facility.nap-pods',
  'facility.music-corner', 'facility.game-corner', 'facility.gym-corner', 'facility.rooftop-garden', 'facility.front-desk',
] as const;
export type FacilityId = (typeof FACILITY_IDS)[number];

/** What somebody does at a place of a facility. */
export type FacilityUse =
  | 'print' | 'pet' | 'browse' | 'read' | 'tea' | 'nap' | 'music' | 'game' | 'run' | 'lift' | 'garden' | 'swing' | 'grill' | 'welcome';

/** One piece of a group: `solid` ones are in the way, the others are sat, lain or stepped on. */
export interface FacilityThing extends Bounds { name: string; solid: boolean }
export interface FacilityPlaceSpot { use: FacilityUse; spot: Spot }
export interface FacilityPlace { id: FacilityId; things: FacilityThing[]; spots: FacilityPlaceSpot[] }

type Rect = readonly [minX: number, maxX: number, minZ: number, maxZ: number];
type Way = ReadonlyArray<readonly [number, number]>;
interface Spec {
  level: number;
  solid?: Readonly<Record<string, Rect>>;
  soft?: Readonly<Record<string, Rect>>;
  /** Place, and the points between it and the corridor (whose x is added for the last one: `lane` is its z, null = the main aisle). `wheels`: where a wheelchair stops instead, if it has no room right there. */
  spots: ReadonlyArray<{ use: FacilityUse; x: number; z: number; turn: number; pose: Spot['pose']; via?: Way; lane: number | null; wheels?: readonly [x: number, z: number, turn?: number] }>;
}

const BACK = Math.PI;
const FRONT = 0;
const RIGHT = Math.PI / 2;
const LEFT = -Math.PI / 2;
/** At the flowers: half turned to the front, so the can and what comes out of it show from the usual view. */
const AT_FLOWERS = BACK - 0.5;
/** The strip before them is narrower than a wheelchair is long. */
const ALONG_FLOWERS = RIGHT + 0.1;
/** Lanes shared with the seats already there: in front of the meeting table, before the long sofa, along the terrace. */
const HALL_LANE = 6.85;
const LOUNGE_LANE = 8.15;
const TERRACE_LANE = 10.45;

const SPECS: Readonly<Record<FacilityId, Spec>> = {
  'facility.print-corner': {
    level: 1,
    solid: { printer: [0.04, 0.5, 4.3, 4.95], cabinet: [0.04, 0.44, 4.98, 5.4] },
    spots: [{ use: 'print', x: 0.84, z: 4.62, turn: LEFT, pose: 'stand', lane: 4.62 }],
  },
  'facility.pet-corner': {
    level: 2,
    solid: { tree: [0.06, 0.6, 5.65, 6.2] },
    soft: { bed: [0.1, 0.72, 6.36, 6.84], bowls: [0.78, 0.98, 5.78, 6.04] },
    // Looks at the nest and the little sign at its head.
    spots: [{ use: 'pet', x: 1.02, z: 6.4, turn: LEFT + 0.38, pose: 'stand', lane: 6.4, wheels: [1.1, 6.38] }],
  },
  'facility.reading-corner': {
    level: 2,
    solid: { shelf: [4.85, 6.6, 5.5, 5.76] },
    soft: { bagA: [4.86, 5.3, 6.08, 6.52], bagB: [5.42, 5.86, 6.08, 6.52] },
    spots: [
      { use: 'read', x: 5.08, z: 6.3, turn: FRONT, pose: 'sit', via: [[5.08, HALL_LANE]], lane: HALL_LANE, wheels: [5.08, 6.87] },
      { use: 'read', x: 5.64, z: 6.3, turn: FRONT, pose: 'sit', via: [[5.64, HALL_LANE]], lane: HALL_LANE, wheels: [5.64, 6.87] },
      { use: 'browse', x: 6.25, z: 6.08, turn: BACK, pose: 'stand', via: [[6.25, HALL_LANE]], lane: HALL_LANE },
    ],
  },
  'facility.tea-room': {
    level: 2,
    solid: { counter: [2.95, 4.35, 7.2, 7.55], dispenser: [4.4, 4.68, 7.2, 7.5] },
    spots: [
      { use: 'tea', x: 3.35, z: 7.9, turn: BACK, pose: 'stand', via: [[3.35, LOUNGE_LANE]], lane: LOUNGE_LANE },
      { use: 'tea', x: 3.95, z: 7.9, turn: BACK, pose: 'stand', via: [[3.95, LOUNGE_LANE]], lane: LOUNGE_LANE },
    ],
  },
  'facility.nap-pods': {
    level: 2,
    soft: { podA: [5.0, 5.7, 7.2, 8.08], podB: [5.9, 6.6, 7.2, 8.08] },
    spots: [
      { use: 'nap', x: 5.35, z: 7.74, turn: FRONT, pose: 'sit', via: [[5.35, LOUNGE_LANE]], lane: LOUNGE_LANE },
      { use: 'nap', x: 6.25, z: 7.74, turn: FRONT, pose: 'sit', via: [[6.25, LOUNGE_LANE]], lane: LOUNGE_LANE },
    ],
  },
  'facility.music-corner': {
    level: 3,
    solid: { deck: [7.55, 8.15, 5.5, 5.85], speakerA: [7.25, 7.5, 5.5, 5.78], speakerB: [8.2, 8.45, 5.5, 5.78] },
    spots: [
      { use: 'music', x: 7.42, z: 6.28, turn: BACK, pose: 'stand', via: [[7.42, HALL_LANE]], lane: HALL_LANE },
      { use: 'music', x: 7.94, z: 6.36, turn: BACK, pose: 'stand', via: [[7.94, HALL_LANE]], lane: HALL_LANE },
    ],
  },
  'facility.game-corner': {
    level: 3,
    solid: { tv: [9.15, 9.5, 7.4, 8.5] },
    soft: { sofa: [7.7, 8.25, 7.35, 8.55] },
    spots: [
      { use: 'game', x: 8.02, z: 7.68, turn: RIGHT, pose: 'sit', via: [[8.55, 7.68], [8.55, HALL_LANE]], lane: HALL_LANE, wheels: [8.6, 7.68] },
      { use: 'game', x: 8.02, z: 8.22, turn: RIGHT, pose: 'sit', via: [[8.55, 8.22], [8.55, HALL_LANE]], lane: HALL_LANE, wheels: [8.6, 8.22] },
    ],
  },
  'facility.gym-corner': {
    level: 3,
    solid: { rack: [8.55, 8.95, 5.5, 5.8] },
    soft: { treadmill: [9.05, 9.5, 5.5, 6.55] },
    spots: [
      { use: 'run', x: 9.275, z: 6.12, turn: BACK, pose: 'stand', via: [[9.275, HALL_LANE]], lane: HALL_LANE },
      // In front of the rack, an arm's length and more from the treadmill and from whoever listens to music.
      { use: 'lift', x: 8.6, z: 6.5, turn: FRONT, pose: 'stand', via: [[8.6, HALL_LANE]], lane: HALL_LANE },
    ],
  },
  'facility.rooftop-garden': {
    level: 4,
    solid: { flowers: [3.25, 7.85, 8.9, 9.2], grill: [0.3, 0.9, 9.42, 9.82] },
    soft: { swing: [8.05, 9.4, 9.2, 9.74] },
    spots: [
      // Neither is behind the umbrella of the terrace table (x 5.1 to 6.2) from the usual view.
      { use: 'garden', x: 3.62, z: 9.5, turn: AT_FLOWERS, pose: 'stand', lane: 9.5, wheels: [3.62, 9.5, ALONG_FLOWERS] },
      { use: 'garden', x: 6.95, z: 9.5, turn: AT_FLOWERS, pose: 'stand', lane: 9.5, wheels: [6.95, 9.5, ALONG_FLOWERS] },
      { use: 'swing', x: 8.45, z: 9.55, turn: FRONT, pose: 'sit', via: [[8.45, TERRACE_LANE]], lane: TERRACE_LANE },
      { use: 'swing', x: 9.0, z: 9.55, turn: FRONT, pose: 'sit', via: [[9.0, TERRACE_LANE]], lane: TERRACE_LANE },
      // Behind the grill, facing the room's front: face, tongs and what is on the fire are all in view.
      { use: 'grill', x: 0.6, z: 9.14, turn: FRONT, pose: 'stand', lane: 9.14, wheels: [1.24, 9.62, LEFT] },
    ],
  },
  'facility.front-desk': {
    level: 5,
    solid: { sign: [10.08, 10.72, 5.54, 5.7], plantA: [9.76, 10.02, 5.5, 5.76], plantB: [10.78, 11.04, 5.5, 5.76] },
    // On the reception desk that stands there anyway.
    soft: { top: [10.0, 11.0, 6.3, 6.8] },
    spots: [{ use: 'welcome', x: 10.5, z: 7.2, turn: BACK, pose: 'stand', via: [[11.3, 7.2]], lane: null }],
  },
};

/** The level from which the room has the floor for it; the catalog's `requires` names the same expansion. */
export function facilityLevel(id: FacilityId): number {
  return SPECS[id].level;
}

export function isFacilityId(id: string): id is FacilityId {
  return (FACILITY_IDS as readonly string[]).includes(id);
}

/** What the plan hands over: how a local point becomes a room point, the corridor's x and the main aisle's z (both local). */
export interface FacilityFrame { at: (x: number, z: number) => Vec2; corridor: number; aisleZ: number }

/** The groups in this room: owned, known to this build, and the room is large enough for them. In FACILITY_IDS order. */
export function facilityPlaces(level: number, owned: ReadonlySet<string> | undefined, frame: FacilityFrame): FacilityPlace[] {
  if (!owned || owned.size === 0) return [];
  const thing = (name: string, [minX, maxX, minZ, maxZ]: Rect, solid: boolean): FacilityThing => {
    const a = frame.at(minX, minZ);
    const b = frame.at(maxX, maxZ);
    return { name, solid, minX: a.x, maxX: b.x, minZ: a.z, maxZ: b.z };
  };
  return FACILITY_IDS.filter(id => owned.has(id) && level >= SPECS[id].level).map(id => {
    const spec = SPECS[id];
    return {
      id,
      things: [
        ...Object.entries(spec.solid ?? {}).map(([name, r]) => thing(name, r, true)),
        ...Object.entries(spec.soft ?? {}).map(([name, r]) => thing(name, r, false)),
      ],
      spots: spec.spots.map(s => {
        const via = s.via ?? [];
        const lane = s.lane ?? frame.aisleZ;
        // Without a lane of its own the way turns into the main aisle first.
        const turnIn: Way = s.lane === null && via.length > 0 ? [[via[via.length - 1][0], lane]] : [];
        return {
          use: s.use,
          spot: {
            ...frame.at(s.x, s.z), kind: 'waiting' as const, rotationY: s.turn, pose: s.pose,
            way: [...via, ...turnIn, [frame.corridor, lane] as const].map(([x, z]) => frame.at(x, z)),
            ...(s.wheels ? { wheels: { ...frame.at(s.wheels[0], s.wheels[1]), rotationY: s.wheels[2] ?? s.turn } } : {}),
          },
        };
      }),
    };
  });
}

/** The places of the plan for one use, in plan order. */
export function facilitySpots(places: readonly FacilityPlace[], use: FacilityUse): Spot[] {
  return places.flatMap(p => p.spots.filter(s => s.use === use).map(s => s.spot));
}

/**
 * Test-only page switch, like __AO_OFFICE3D_LEVEL__ and only read together with it: `true` (all) or a list of
 * facility ids on `window.__AO_OFFICE3D_FACILITIES__`. Never stored or sent; unknown ids are ignored.
 */
export function facilitiesOverride(globalObject: unknown): ReadonlySet<string> {
  const v = (globalObject as { __AO_OFFICE3D_FACILITIES__?: unknown } | undefined)?.__AO_OFFICE3D_FACILITIES__;
  if (v === true) return new Set(FACILITY_IDS);
  return new Set(Array.isArray(v) ? v.filter((id): id is string => typeof id === 'string' && isFacilityId(id)) : []);
}
