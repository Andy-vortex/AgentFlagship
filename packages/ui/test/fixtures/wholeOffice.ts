// The whole office as the page draws it (scene/OfficeCanvas.tsx SceneRoot), mounted in Node with one of everything that
// can be in it, and drawn by the real three.js renderer into a context that only takes notes. What the tests ask it for is
// what comes out: which materials are on what is drawn, what they are set to, and the shader programs they take. Where a
// material was made is read off the call stack at that moment, so it makes no difference how the line is written.
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { createElement } from 'react';
import * as THREE from 'three';
import type { MemberAid } from '@agent-office/shared';
import { MEMBER_AIDS } from '@agent-office/shared/world';
import { mountScene, type MountedScene } from './mountScene.ts';
import { notingContext } from '../office3d/notingContext.ts';
import * as assets from '../../../../scripts/assets-notices.mjs';
import { isWheeled } from '../../src/office3d/logic/aids.ts';
import { APPEARANCE_REGISTRY } from '../../src/office3d/logic/appearance.ts';
import { decorLight, officeDecorOf, type DecorChoice } from '../../src/office3d/logic/decor.ts';
import { demoTeam } from '../../src/office3d/logic/demoTeam.ts';
import { FACILITY_IDS } from '../../src/office3d/logic/facilities.ts';
import { CUSHION_MODELS, FURNITURE_MODELS, MADE_MODELS, SEASON_MODELS, drawnModel } from '../../src/office3d/logic/furniture.ts';
import { GEAR_REGISTRY, type DeskGear } from '../../src/office3d/logic/gear.ts';
import { HABITS } from '../../src/office3d/logic/habits.ts';
import { lightAt, skyAt } from '../../src/office3d/logic/lighting.ts';
import { memberZoneOf } from '../../src/office3d/logic/members.ts';
import { createOfficePlanner, type OfficeLevel } from '../../src/office3d/logic/officePlan.ts';
import { PET_KINDS, petFloor, petHomes, type PetGoal } from '../../src/office3d/logic/pets.ts';
import { officePositionsOf } from '../../src/office3d/logic/positions.ts';
import { CHARACTER_MODELS } from '../../src/office3d/logic/profile.ts';
import { initialQuality, type Quality } from '../../src/office3d/logic/quality.ts';
import type { RoutineProp } from '../../src/office3d/logic/routine.ts';
import { roomForWheels } from '../../src/office3d/logic/wheelRoom.ts';
import type { OfficeCanvasProps } from '../../src/office3d/scene/OfficeCanvas.tsx';
import { createFixtureOrgSnapshot } from '../../src/org/fixture.ts';

// ---- A page, as much of one as the scene asks for --------------------------------------------------

const ORIGIN = 'http://localhost';
/** Model files on their way; the office is not complete before this is 0. */
let loading = 0;
const nothing = () => {};
Object.assign(globalThis, {
  window: Object.assign(globalThis.window ?? {}, { location: { origin: ORIGIN }, setTimeout: nothing, addEventListener: nothing, removeEventListener: nothing }),
  document: { createElement: () => ({ style: {}, getContext: () => null, addEventListener: nothing, removeEventListener: nothing }), body: { style: {} }, documentElement: { dataset: {}, style: { setProperty: nothing }, classList: { add: nothing, remove: nothing, toggle: nothing } }, addEventListener: nothing, removeEventListener: nothing },
  self: globalThis,
  ProgressEvent: class { constructor(_type: string, more: object) { Object.assign(this, more); } },
  createImageBitmap: async () => ({ width: 1, height: 1, close: nothing }),
  Request: class { url: string; constructor(url: string) { this.url = url; } },
  fetch: async (request: { url: string } | string) => {
    const url = new URL(typeof request === 'string' ? request : request.url, ORIGIN);
    loading += 1;
    try {
      return new Response(readFileSync(path.join(assets.MODELS_DIR, decodeURI(url.pathname).replace(/^\/models\//, ''))));
    } finally {
      loading -= 1;
    }
  },
});

const { SceneRoot } = await import('../../src/office3d/scene/OfficeCanvas.tsx');
const { rereadDemoLooks } = await import('../../src/office3d/hooks/useMemberProfile.ts');

// ---- Who made a material --------------------------------------------------------------------------

export interface Origin {
  /** The function of scene/materials.ts it came out of; null: it was made past that file. */
  factory: string | null;
  /** The file and function of the office that asked for it. */
  by: string;
}
const origins = new WeakMap<THREE.Material, Origin>();
/** Made since the office was opened, whatever became of them since. */
const made = new Set<THREE.Material>();
const FRAME = /at (?:(?:new |async )?(.*?) \()?file:\/\/.*\/src\/office3d\/([\w/]+\.tsx?)/;

// The constructor of every three.js material sets this property first.
Object.defineProperty(THREE.Material.prototype, 'isMaterial', {
  configurable: true,
  get: () => true,
  set(this: THREE.Material) {
    const { stackTraceLimit } = Error;
    Error.stackTraceLimit = 60;
    const frames = (new Error().stack ?? '').split('\n').flatMap(line => {
      const m = FRAME.exec(line);
      return m ? [{ name: m[1]?.replace(/^(Object|Module|Array)\./, '') ?? '', file: m[2] }] : [];
    });
    Error.stackTraceLimit = stackTraceLimit;
    const outside = frames.findIndex(f => f.file !== 'scene/materials.ts');
    // The way from where it was asked for to the component; a component is told by its capital letter.
    const asked = outside < 0 ? frames : frames.slice(outside);
    const named = asked.find(f => /^[A-Z]\w*$/.test(f.name)) ?? asked.find(f => f.name && f.name !== '<anonymous>') ?? asked[0];
    origins.set(this, {
      factory: outside > 0 ? frames[outside - 1].name : null,
      by: named ? `${named.file} ${named.name}${asked[0].file === named.file ? '' : ` < ${asked[0].file}`}` : 'three.js itself',
    });
    made.add(this);
  },
});
export const originOf = (m: THREE.Material): Origin => origins.get(m) ?? { factory: null, by: 'before the test' };

// ---- One of everything ----------------------------------------------------------------------------

const TEAM = 20;
const PROPS: readonly RoutineProp[] = ['cup', 'book', 'can', 'pour', 'dumbbell', 'pad', 'tongs'];
const keysOf = (place: string) => Object.values(APPEARANCE_REGISTRY).filter(e => e.place === place).map(e => e.key);
const gearOf = (place: string) => Object.values(GEAR_REGISTRY).filter(e => e.place === place).map(e => e.shape);

export interface OfficeLook {
  level?: OfficeLevel;
  minutes?: number;
  dark?: boolean;
  quality?: Partial<Quality>;
  decor?: DecorChoice | null;
  /** Everything there is, on, beside and above twenty people; false: the office as built. */
  full?: boolean;
  /** How many of the twenty are there, and by how many characters everybody's own is moved on. */
  there?: number;
  others?: number;
}
export const NOON = 720;
export const NIGHT = 1380;

/** What the 3D view hands to its canvas for an office like this. */
export function officeProps({ level = 6, minutes = NOON, dark = false, quality = {}, decor = null, full = true, there = TEAM, others = 0 }: OfficeLook): OfficeCanvasProps {
  const team = demoTeam(TEAM);
  const { plan, desks, spots, offices } = planner({ level, facilities: new Set(full ? FACILITY_IDS : []) }, team, SEATS);
  const chosen = officeDecorOf(decor);
  const ids = team.map(m => m.id).filter(id => spots.has(id));
  const pets = PET_KINDS.map(kind => ({ id: kind, kind }));
  const floor = petFloor(plan);
  const homes = petHomes(plan, floor, pets);
  const goals = new Map(pets.map(({ id }): [string, PetGoal] => {
    const at = homes.get(id)!;
    return [id, { x: at.x, y: 0, z: at.z, heading: at.heading, act: 'sit', why: 'home', name: 'home' }];
  }));
  const models = [...new Set([FURNITURE_MODELS, MADE_MODELS, SEASON_MODELS, CUSHION_MODELS].flatMap(group => Object.values(group)).map(drawnModel))];
  const org = createFixtureOrgSnapshot().positions;
  // Everybody who sits in a wheelchair, with the room it needs.
  const wheeled = new Set(full ? ids.filter(id => isWheeled(aidOf(id))) : []);
  const { spots: roomy, taken } = roomForWheels(ids.map(id => ({ id, spot: spots.get(id)! })), wheeled, plan);
  return {
    people: ids.slice(0, there).map((id, i) => ({
      id, model: CHARACTER_MODELS[(i + others) % CHARACTER_MODELS.length], spot: roomy.get(id) ?? spots.get(id)!, working: i % 2 === 0, ...(wheeled.has(id) ? { seatFixed: true } : {}),
      ...(full ? { carrying: i === 1 || i === 9, ...(i > 9 && i < 16 ? { sweating: true, worried: true } : {}), prop: PROPS[i - 2], act: i === 2 ? 'sip' as const : undefined } : {}),
    })),
    plan, taken,
    desks: desks.map((d, i) => ({ ...d, ownSeat: wheeled.has(d.memberId), screen: (['brand', 'blue', 'amber', 'red', 'dim', 'off'] as const)[i % 6], color: '#4f8cff' })),
    pieces: full ? models.map((model, i) => ({ id: 'piece-' + i, model, at: { x: (i % 10) * 0.8 - 4, y: 0, z: Math.floor(i / 10) * 0.6 - 2, rotationY: 0 }, scale: 1 })) : [],
    light: decorLight(lightAt(minutes, 'auto', dark ? 'dark' : 'light'), 'auto', chosen.light),
    habits: new Map(full ? ids.map((id, i) => [id, HABITS[i % HABITS.length].id]) : []),
    decor: chosen, sky: skyAt(minutes), waitingCount: full ? 2 : 0, dark,
    quality: { ...initialQuality({ devicePixelRatio: 1 }), ...quality },
    // The frames are the test's.
    visible: false, reducedMotion: true,
    selectedId: full ? ids[0] : null, resetToken: 0, insetRight: 0, activityToken: '',
    positions: full ? officePositionsOf(ids.map((agentId, i) => {
      const p = org[i % org.length];
      return { agentId, positionId: p.id, positionName: p.name, rank: p.rank, badge: p.badge, badgeShape: p.badgeShape, departmentId: null, departmentName: null, reportsTo: null, personalDuty: '', limits: {}, known: true, createdAt: 0, updatedAt: 0 } as never;
    })).positions : new Map(),
    confetti: full ? { seed: 1, area: { minX: -1, maxX: 1, minZ: -1, maxZ: 1 } } : null, onConfettiDone: nothing,
    onPick: nothing, onAnchors: nothing, onContextLost: nothing, onRenderer: nothing, onFrameTiming: nothing, onTooDear: nothing, onCheap: nothing, bestLevel: 0,
    doorOpen: full,
    gear: new Map(full ? ids.map((id, i): [string, DeskGear] => [id, Object.fromEntries((['chair', 'monitor', 'deskset'] as const).map(place => [place, gearOf(place)[i % (gearOf(place).length + 1)]]).filter(([, shape]) => shape))]) : []),
    offices,
    pets: full ? { pets, goals, homes, floor, people: ids.map(id => ({ id, spot: spots.get(id)! })), lovers: new Set(), still: true, onHover: nothing, onAnchors: nothing } : undefined,
  };
}
const SEATS = new Map();
const planner = createOfficePlanner(memberZoneOf);

/** Each aid with somebody. */
function aidOf(id: string): MemberAid | undefined {
  return MEMBER_AIDS[demoTeam(TEAM).findIndex(m => m.id === id) - 9];
}

/** Everybody in something else, but nothing of their own in the hands that hold a cup or a book now. */
function dressEverybody(full: boolean): void {
  (globalThis.window as unknown as Record<string, unknown>).__AO_OFFICE3D_LOOKS__ = full ? demoTeam(TEAM).map(({ id }, i) => ({
    agentId: id, ...(aidOf(id) ? { aid: aidOf(id) } : {}), equipment: Object.fromEntries(['head', 'face', ...(PROPS[i - 2] ? [] : ['hand']), 'desk', 'top', 'bottom'].map(place => [place, keysOf(place)[i % keysOf(place).length]])),
  })) : undefined;
  rereadDemoLooks();
}

// ---- What is drawn --------------------------------------------------------------------------------

export interface Drawn { mesh: THREE.Mesh; material: THREE.MeshStandardMaterial; origin: Origin; name: string; program: string }

export interface WholeOffice {
  show: (look: OfficeLook) => Promise<void>;
  /** Everything a camera could see, whether it is in the picture now or not. */
  drawn: () => Drawn[];
  gl: THREE.WebGLRenderer;
  scene: THREE.Scene;
  unmount: () => Promise<void>;
  /** Who made what was drawn and is not disposed of; the renderer's own material for the shadow pass stays with it. */
  left: () => Origin[];
  /** Shader programs that are held and that nothing drawn now uses, by whoever holds them; without the shadow pass's own. */
  idle: () => string[];
  /** What holds a shader program and is on nothing in the scene, by who made it. */
  putAway: () => string[];
}

export async function openWholeOffice(look: OfficeLook): Promise<WholeOffice> {
  made.clear();
  dressEverybody(look.full ?? true);
  const { context } = notingContext();
  let gl!: THREE.WebGLRenderer;
  const mounted: MountedScene = await mountScene(null, { width: 1440, height: 900, gl: canvas => {
    return (gl = new THREE.WebGLRenderer({ canvas, context }));
  } });
  const { scene } = mounted;
  const drawn = (): Drawn[] => {
    const all: Drawn[] = [];
    scene.traverseVisible(o => {
      const mesh = o as THREE.Mesh;
      if (!mesh.material || !mesh.layers.test(ALL)) return;
      for (const material of [mesh.material].flat() as THREE.MeshStandardMaterial[]) {
        const { currentProgram } = gl.properties.get(material) as { currentProgram?: { cacheKey: string } };
        all.push({ mesh, material, origin: originOf(material), name: mesh.name.replace(/:.*/, ''), program: currentProgram?.cacheKey ?? '' });
      }
    });
    return all;
  };
  const show = async (next: OfficeLook) => {
    await mounted.render(createElement(SceneRoot, officeProps(next)));
    // Files are read and models put together over a few turns; a guard against hanging, not a claim about speed.
    for (let quiet = 0, turns = 0; quiet < 10; turns++) {
      if (turns > 5000) throw new Error('the models never came to rest');
      const before = loading;
      await mounted.play(0.05);
      await new Promise(done => setImmediate(done));
      quiet = before + loading > 0 ? 0 : quiet + 1;
    }
    scene.traverse(o => { o.frustumCulled = false; });
    await mounted.play(0.1);
  };
  await show(look);
  const own = (m: THREE.Material) => (m as THREE.MeshDepthMaterial).isMeshDepthMaterial;
  const idle = () => {
    const used = new Set(drawn().map(d => d.program));
    return [...made].filter(m => !own(m)).flatMap(m => {
      const { programs = new Map() } = gl.properties.get(m) as { programs?: Map<string, unknown> };
      return [...programs.keys()].filter(key => !used.has(key)).map(() => `${m.name || m.type} of ${originOf(m).by}`);
    });
  };
  const putAway = () => {
    const there = new Set<THREE.Material>();
    scene.traverse(o => { for (const m of [(o as THREE.Mesh).material ?? []].flat()) there.add(m); });
    return [...made].filter(m => !own(m) && !there.has(m) && (gl.properties.get(m) as { programs?: Map<string, unknown> }).programs?.size).map(m => originOf(m).by);
  };
  return { show, drawn, idle, putAway, gl, scene, unmount: mounted.unmount, left: () => [...made].filter(m => !own(m) && (gl.properties.get(m) as { currentProgram?: object }).currentProgram).map(originOf) };
}
const ALL = new THREE.Layers();
