// Mounts the batches of scene/instancing.ts: the furniture of every desk as instances, the merged
// shell of the room, the window panes, the board and the screens. A batch is rebuilt only when the
// number of its instances changes; otherwise its matrices, colours and glow are written in place.
// Every batch frees what it made when it is replaced or unmounted (the model cache frees the models).
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef } from 'react';
import { useFrame, useThree } from '@react-three/fiber';
import type * as THREE from 'three';
import type { DeskGear, GearShape } from '../logic/gear.ts';
import type { DeskPlace, DeskSlot, RoomPlan, Vec2 } from '../logic/layout.ts';
import { mixHex, type LightState, type SkyState } from '../logic/lighting.ts';
import type { Bounds } from '../logic/officePlan.ts';
import type { RoomDressing } from '../logic/roomDressing.ts';
import { defaultView } from './CameraRig';
import {
  bakeModel, bakedBatch, boardFrameParts, bulbIntensity, bulbParts, C, chairParts, DOOR_OPEN_ANGLE, doorLeafMatrix, doorLeafParts, GearChairs, gearRoomGeometry, glassParts, IDENTITY, MAX_PINS,
  modelBatch, mugParts, partsBatch, pinMatrices, inChairsWay, pinParts, rollChairs, roomInstances, screenBatch, shellParts, smallPropsVisible, SmallThings, stepDoorAngle, chairPlace,
  type ChairPlace, type GearPlace, type InstanceBatch, type ModelBatchSpec, type OfficeGear, type PieceView, type ScreenLook,
} from './instancing.ts';
import { gearGeometry } from './gearShapes.ts';
import { makePicture } from './materials.ts';
import { useLoadedModel, useLoadedModels } from './Model';
import { leanGeometry } from './leanMesh.ts';
import type { LoadedModel } from './modelCache';
import { mergePieces, quarterBatch } from './placedFurniture.ts';
import { useWindowView } from './DecorLayer';
import { sharePanorama } from './decorParts.ts';
import { noteGesture } from './gestures.ts';
import type { WindowScene } from '../logic/decor.ts';
import { useSceneRuntime } from './sceneContext';
import { isPlant } from '../logic/plants.ts';
import { leaning, leanRanges, type PlantRange } from './sway.ts';
import { wingSolidParts } from './wingParts.ts';

/** Places a batch, frees it when it is replaced or unmounted, and lets the far view hide small things. */
export function useBatch(batch: InstanceBatch | null, matrices: readonly THREE.Matrix4[], small?: SmallThings): void {
  const invalidate = useThree(s => s.invalidate);
  useEffect(() => () => batch?.dispose(), [batch]);
  useLayoutEffect(() => {
    if (!batch) return;
    batch.setMatrices(matrices);
    invalidate();
  }, [batch, matrices, invalidate]);
  useEffect(() => (batch && small ? small.track(batch) : undefined), [batch, small]);
}

/** Calls `step` with the time in seconds on every frame in which plants may move; asks for no frame itself, and keeps no office going (logic/alive.ts). */
function useSway(on: boolean, step: (seconds: number) => void): void {
  const runtime = useSceneRuntime();
  useFrame(() => {
    if (on && runtime.animate && !runtime.reducedMotion) step(performance.now() / 1000);
  });
}

function ModelInstances({ spec, small, sway }: { spec: ModelBatchSpec; small: SmallThings; sway: boolean }) {
  const model = useLoadedModel(spec.model);
  const count = spec.matrices.length;
  const batch = useMemo(() => (model ? modelBatch(model.gltf.scene, model.offset, count, spec.cast, spec.model) : null), [model, count, spec.cast, spec.model]);
  useBatch(batch, spec.matrices, spec.small ? small : undefined);
  useSway(sway && isPlant(spec.model), seconds => batch?.setMatrices(spec.matrices.map((m, i) => leaning(m, seconds, i * 1.9))));
  return batch ? <primitive object={batch.object} /> : null;
}

const TEMPLATES = { mug: mugParts, bulb: bulbParts } as const;

/** Instances of one simple template (mug or bulb); `lamps` sets the glow of bulbs. */
function SimpleInstances({ kind, matrices, small, lamps }: { kind: keyof typeof TEMPLATES; matrices: readonly THREE.Matrix4[]; small?: SmallThings; lamps?: number }) {
  const count = matrices.length;
  const batch = useMemo(() => (count > 0 ? partsBatch(TEMPLATES[kind](), count) : null), [kind, count]);
  useBatch(batch, matrices, small);
  const invalidate = useThree(s => s.invalidate);
  useLayoutEffect(() => {
    if (!batch || lamps === undefined) return;
    batch.setLook({ emissiveIntensity: bulbIntensity(lamps) });
    invalidate();
  }, [batch, lamps, invalidate]);
  return batch ? <primitive object={batch.object} /> : null;
}

/**
 * Chairs that roll to where they belong (pushed in, sat on, rolled back); with reduced motion they are just there.
 * `owners`: whose desk each one belongs to, where it is somebody's; `draw` puts them where they are now. A chair is not
 * pushed in while its owner is still in its way: they walk by the frames drawn, and few of those make them late.
 */
function useRollingChairs(name: string, matrices: readonly THREE.Matrix4[], owners: readonly (DeskPlace | null)[], draw: ((shown: readonly THREE.Matrix4[]) => void) | null): void {
  const runtime = useSceneRuntime();
  const invalidate = useThree(s => s.invalidate);
  const shown = useRef<THREE.Matrix4[]>([]);
  const rolling = useRef(false);
  /** Where each desk's chair last came to rest, for the test log (scene/gestures.ts noteGesture). */
  const rested = useRef(new Map<string, ChairPlace>());
  const roll = useCallback((dt: number) => {
    if (!draw) return;
    if (runtime.reducedMotion) shown.current.length = 0;
    rolling.current = rollChairs(shown.current, matrices, dt, i => {
      const at = owners[i] && !owners[i].occupied && !owners[i].chairBack ? runtime.people.get(owners[i].memberId)?.group.position : undefined;
      return !!at && inChairsWay(at, owners[i]!);
    });
    draw(shown.current);
    runtime.setMoving(name, rolling.current);
    if (rolling.current) return;
    owners.forEach((d, i) => {
      const place = d && chairPlace(shown.current[i], d);
      if (!place || rested.current.get(d.memberId) === place) return;
      rested.current.set(d.memberId, place);
      noteGesture('chair:' + d.memberId, place);
    });
  }, [name, matrices, owners, draw, runtime]);
  useLayoutEffect(() => {
    // Room for the new ones at once; what moved starts rolling with the next frame.
    roll(0);
    invalidate();
  }, [roll, invalidate]);
  useEffect(() => () => runtime.setMoving(name, false), [name, runtime]);
  useFrame((_, dt) => {
    if (rolling.current) roll(Math.min(dt, 0.1));
  });
}

/** The usual chairs. */
function Chairs({ matrices, owners }: { matrices: readonly THREE.Matrix4[]; owners: readonly (DeskPlace | null)[] }) {
  const count = matrices.length;
  const batch = useMemo(() => (count > 0 ? partsBatch(chairParts(), count) : null), [count]);
  useEffect(() => () => batch?.dispose(), [batch]);
  useRollingChairs('chairs', matrices, owners, useMemo(() => (batch ? shown => batch.setMatrices(shown) : null), [batch]));
  return batch ? <primitive object={batch.object} /> : null;
}

/** One face per desk screen, coloured and lit per desk. */
function ScreenInstances({ matrices, looks }: { matrices: readonly THREE.Matrix4[]; looks: readonly ScreenLook[] }) {
  const count = matrices.length;
  const batch = useMemo(() => (count > 0 ? screenBatch(count) : null), [count]);
  useBatch(batch, matrices);
  const invalidate = useThree(s => s.invalidate);
  useLayoutEffect(() => {
    if (!batch) return;
    batch.setLooks(looks);
    invalidate();
  }, [batch, looks, invalidate]);
  return batch ? <primitive object={batch.object} /> : null;
}

export interface InstancedFurnitureProps {
  plan: RoomPlan;
  desks: readonly DeskPlace[];
  /** One screen look per desk, in the order of `desks` (followed by `emptyDesks`). */
  screens: readonly ScreenLook[];
  /** Furniture that belongs to the room itself; what the user put out is PlacedFurniture's. */
  pieces: readonly PieceView[];
  /** Lamp level 0..1: how brightly the bulbs glow. */
  lamps: number;
  emptyDesks?: readonly DeskSlot[];
  extraChairs?: readonly THREE.Matrix4[];
  /** The members' own desk equipment, by member (block U12c). */
  gear?: ReadonlyMap<string, DeskGear>;
  /** The same of the members in the executive offices. */
  offices?: readonly OfficeGear[];
  /** Plants move in the air (block U9); off at the lowest picture quality. */
  sway?: boolean;
}

/** Each kind of gear made once; only copies of these geometries are ever drawn, so nothing of them reaches the GPU. */
const gearShapes = new Map<GearShape, THREE.BufferGeometry>();
function gearShapeOf(shape: GearShape): THREE.BufferGeometry {
  const hit = gearShapes.get(shape) ?? leanGeometry(gearGeometry(shape));
  gearShapes.set(shape, hit);
  return hit;
}

/** All of it is one mesh; a chair in it rolls by moving its own corners. */
function GearInstances({ places }: { places: readonly GearPlace[] }) {
  const [batch, chairs] = useMemo(() => {
    const geometry = gearRoomGeometry(places, gearShapeOf);
    return geometry ? [bakedBatch(geometry, 1, true), new GearChairs(geometry, places, gearShapeOf)] as const : [null, null] as const;
  }, [places]);
  useBatch(batch, IDENTITY);
  const own = useMemo(() => places.filter(p => p.chairOf), [places]);
  useRollingChairs('own-chairs', useMemo(() => own.map(p => p.matrix), [own]), useMemo(() => own.map(p => p.chairOf!), [own]),
    useMemo(() => (chairs ? shown => chairs.moveTo(shown) : null), [chairs]));
  return batch ? <primitive object={batch.object} /> : null;
}

/** Desks with their screens, keyboards and things, chairs, mugs, lamps, the coffee bar, rug, plants and the optional pieces. */
export function InstancedFurniture({ plan, desks, screens, pieces, lamps, emptyDesks, extraChairs, gear, offices, sway = false }: InstancedFurnitureProps) {
  const inst = useMemo(
    () => roomInstances(plan, desks, pieces, { emptyDesks, chairs: extraChairs, gear, offices }),
    [plan, desks, pieces, emptyDesks, extraChairs, gear, offices],
  );
  const looks = useMemo(() => inst.screenOf.map(i => screens[i]), [inst, screens]);
  const small = useMemo(() => new SmallThings(), []);
  const camera = useThree(s => s.camera) as THREE.PerspectiveCamera;
  const width = useThree(s => s.size.width);
  const height = useThree(s => s.size.height);
  const view = useMemo(() => defaultView(width / Math.max(1, height), camera.fov, plan), [width, height, camera, plan]);
  // From far away keyboards, mice and desk mugs are not drawn (checked on every rendered frame, before drawing).
  useFrame(({ camera: cam }) => {
    small.set(smallPropsVisible(cam.position.distanceTo(view.target), view.distance));
  });
  return (
    <>
      {inst.models.map(spec => <ModelInstances key={spec.key} spec={spec} small={small} sway={sway} />)}
      <Chairs matrices={inst.chairs} owners={inst.chairOf} />
      <SimpleInstances kind="mug" matrices={inst.deskMugs} small={small} />
      <SimpleInstances kind="mug" matrices={inst.roomMugs} />
      <SimpleInstances kind="bulb" matrices={inst.bulbs} lamps={lamps} />
      <ScreenInstances matrices={inst.screens} looks={looks} />
      <GearInstances places={inst.gear} />
    </>
  );
}

const NO_MODELS: readonly string[] = [];
/** Each model baked once; only copies of these geometries are ever drawn. */
const baked = new WeakMap<LoadedModel, THREE.BufferGeometry>();
function bakedOf(path: string, model: LoadedModel): THREE.BufferGeometry {
  const hit = baked.get(model) ?? leanGeometry(bakeModel(model.gltf.scene, model.offset), path);
  baked.set(model, hit);
  return hit;
}

/** The furniture and small things the user put out (scene/placedFurniture.ts), each as soon as its model is loaded. */
export function PlacedFurniture({ pieces, sway = false }: { pieces: readonly PieceView[]; sway?: boolean }) {
  const kinds = [...new Set(pieces.map(p => p.model))].sort().join('\n');
  const models = useLoadedModels(useMemo(() => (kinds ? kinds.split('\n') : NO_MODELS), [kinds]));
  const geometries = useMemo(() => mergePieces(pieces, new Map([...models].map(([path, m]) => [path, bakedOf(path, m)]))), [pieces, models]);
  return <>{geometries.map(g => <PlacedQuarter key={g.uuid} geometry={g} sway={sway} />)}</>;
}

function PlacedQuarter({ geometry, sway }: { geometry: THREE.BufferGeometry; sway: boolean }) {
  const batch = useMemo(() => quarterBatch(geometry), [geometry]);
  useBatch(batch, IDENTITY);
  const plants = geometry.userData.plants as readonly PlantRange[];
  const rest = useMemo(() => (plants.length > 0 ? Float32Array.from(geometry.getAttribute('position').array) : null), [geometry, plants]);
  useSway(sway && rest !== null, seconds => leanRanges(geometry.getAttribute('position') as THREE.BufferAttribute, rest!, plants, seconds));
  return <primitive object={batch.object} />;
}

/** Slab, walls, window frames, door, board, sofa, low table, stools, coffee machine (and optional wing solids): merged meshes. */
export function RoomShell({ plan, footprint, taken, dressing }: { plan: RoomPlan; footprint?: readonly Bounds[]; taken?: readonly Vec2[]; dressing?: RoomDressing }) {
  const batch = useMemo(
    () => partsBatch([...shellParts(plan, footprint, taken), ...(dressing ? wingSolidParts(dressing) : [])], 1),
    [plan, footprint, taken, dressing],
  );
  useBatch(batch, IDENTITY);
  return <primitive object={batch.object} />;
}

/**
 * The door leaf (block WU6b): swings a quarter turn into the room while `open` (somebody coming in stands in the
 * doorway, or a leaving member reaches it) and shuts again after. `still` (reduced motion): it jumps instead of
 * swinging. One draw call; frames are asked for only while it moves.
 */
export function DoorLeaf({ plan, open, still }: { plan: RoomPlan; open: boolean; still: boolean }) {
  const batch = useMemo(() => partsBatch(doorLeafParts(), 1), []);
  const angle = useRef(0);
  const matrices = useMemo(() => [doorLeafMatrix(plan, 0)], [plan]);
  useBatch(batch, matrices);
  const invalidate = useThree(s => s.invalidate);
  // After useBatch placed it shut: put it where it is (a new plan while open), or where it ends when still.
  useLayoutEffect(() => {
    if (still) angle.current = open ? DOOR_OPEN_ANGLE : 0;
    batch.setMatrices([doorLeafMatrix(plan, angle.current)]);
    invalidate();
  }, [batch, plan, open, still, invalidate]);
  useFrame((_, dt) => {
    const target = open ? DOOR_OPEN_ANGLE : 0;
    if (angle.current === target) return;
    angle.current = stepDoorAngle(angle.current, target, dt);
    batch.setMatrices([doorLeafMatrix(plan, angle.current)]);
    invalidate();
  });
  return <primitive object={batch.object} />;
}

/** Window panes lit by the hour of the day. */
export function WindowGlass({ plan, light, sky, scene }: { plan: RoomPlan; light: LightState; sky: SkyState; scene: WindowScene }) {
  const picture = useWindowView(plan.windows.length, scene, sky);
  const batch = useMemo(() => {
    const b = partsBatch(glassParts(plan), 1);
    for (const g of b.owned.geometries) sharePanorama(g, plan.windows.length);
    makePicture(b.owned.materials, picture);
    return b;
  }, [plan, picture]);
  useBatch(batch, IDENTITY);
  const invalidate = useThree(s => s.invalidate);
  // The picture has the colours of the hour; the glass only makes it calmer when little daylight comes in.
  const glass = mixHex('#b9c0d6', '#ffffff', light.windows);
  useLayoutEffect(() => {
    batch.setLook({ color: glass, emissive: glass, emissiveIntensity: 0.55 + 0.15 * light.windows });
    invalidate();
  }, [batch, glass, light.windows, invalidate]);
  return <primitive object={batch.object} />;
}

/** The frame of the board by the door, amber with one amber pin per waiting person (at most four). */
export function BoardSigns({ plan, waitingCount }: { plan: RoomPlan; waitingCount: number }) {
  const frame = useMemo(() => partsBatch(boardFrameParts(plan), 1), [plan]);
  useBatch(frame, IDENTITY);
  const pins = useMemo(() => partsBatch(pinParts(), MAX_PINS), []);
  const pinAt = useMemo(() => pinMatrices(plan, waitingCount), [plan, waitingCount]);
  useBatch(pins, pinAt);
  const invalidate = useThree(s => s.invalidate);
  const active = waitingCount > 0;
  useLayoutEffect(() => {
    frame.setLook(active
      ? { color: C.boardWait, emissive: C.boardWait, emissiveIntensity: 0.25 }
      : { color: C.boardEdge, emissive: '#000000', emissiveIntensity: 0 });
    invalidate();
  }, [frame, active, invalidate]);
  return (
    <>
      <primitive object={frame.object} />
      <primitive object={pins.object} />
    </>
  );
}
