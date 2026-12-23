// Mounts the batches of scene/instancing.ts: the furniture of every desk as instances, the merged
// shell of the room, the window panes, the board and the screens. A batch is rebuilt only when the
// number of its instances changes; otherwise its matrices, colours and glow are written in place.
// Every batch frees what it made when it is replaced or unmounted (the model cache frees the models).
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef } from 'react';
import { useFrame, useThree } from '@react-three/fiber';
import type * as THREE from 'three';
import type { DeskPlace, DeskSlot, RoomPlan } from '../logic/layout.ts';
import { mixHex, type LightState, type SkyState } from '../logic/lighting.ts';
import type { Bounds } from '../logic/officePlan.ts';
import { defaultView } from './CameraRig';
import {
  bakeModel, bakedBatch, boardFrameParts, bulbIntensity, bulbParts, C, chairParts, DOOR_OPEN_ANGLE, doorLeafMatrix, doorLeafParts, glassParts, IDENTITY, MAX_PINS,
  modelBatch, mugParts, partsBatch, pinMatrices, pinParts, rollChairs, roomInstances, screenBatch, shellParts, smallPropsVisible, SmallThings, stepDoorAngle, chairPlace,
  type ChairPlace, type InstanceBatch, type ModelBatchSpec, type PieceView, type ScreenLook,
} from './instancing.ts';
import { useLoadedModel, useLoadedModels } from './Model';
import { leanGeometry } from './leanMesh.ts';
import type { LoadedModel } from './modelCache';
import { mergePieces } from './placedFurniture.ts';
import { useWindowView } from './DecorLayer';
import { sharePanorama } from './decorParts.ts';
import { noteGesture } from './gestures.ts';
import { useSceneRuntime } from './sceneContext';
import type { WindowScene } from '../logic/decor.ts';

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

function ModelInstances({ spec, small }: { spec: ModelBatchSpec; small: SmallThings }) {
  const model = useLoadedModel(spec.model);
  const count = spec.matrices.length;
  const batch = useMemo(() => (model ? modelBatch(model.gltf.scene, model.offset, count, spec.cast, spec.model) : null), [model, count, spec.cast, spec.model]);
  useBatch(batch, spec.matrices, spec.small ? small : undefined);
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

/** The chairs roll to where they belong (pushed in, sat on, rolled back); with reduced motion they are just there. `desks`: whose the first chairs are. */
function Chairs({ matrices, desks }: { matrices: readonly THREE.Matrix4[]; desks: readonly DeskPlace[] }) {
  const runtime = useSceneRuntime();
  const invalidate = useThree(s => s.invalidate);
  const count = matrices.length;
  const batch = useMemo(() => (count > 0 ? partsBatch(chairParts(), count) : null), [count]);
  const shown = useRef<THREE.Matrix4[]>([]);
  const rolling = useRef(false);
  /** Where each desk's chair last came to rest, for the test log (scene/gestures.ts noteGesture). */
  const rested = useRef(new Map<string, ChairPlace>());
  const noteRest = useCallback(() => desks.forEach((d, i) => {
    const place = shown.current[i] && chairPlace(shown.current[i], d);
    if (!place || rested.current.get(d.memberId) === place) return;
    rested.current.set(d.memberId, place);
    noteGesture('chair:' + d.memberId, place);
  }), [desks]);
  useEffect(() => () => batch?.dispose(), [batch]);
  useLayoutEffect(() => {
    if (!batch) return;
    // Room for the new ones at once; what moved starts rolling with the next frame.
    if (runtime.reducedMotion) shown.current.length = 0;
    rolling.current = rollChairs(shown.current, matrices, 0);
    batch.setMatrices(shown.current);
    if (!rolling.current) noteRest();
    runtime.setMoving('chairs', rolling.current);
    invalidate();
  }, [batch, matrices, runtime, invalidate, noteRest]);
  useEffect(() => () => runtime.setMoving('chairs', false), [runtime]);
  useFrame((_, dt) => {
    if (!batch || !rolling.current) return;
    if (runtime.reducedMotion) shown.current.length = 0;
    rolling.current = rollChairs(shown.current, matrices, Math.min(dt, 0.1));
    batch.setMatrices(shown.current);
    if (!rolling.current) noteRest();
    runtime.setMoving('chairs', rolling.current);
  });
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
}

/** Desks with their screens, keyboards and things, chairs, mugs, lamps, the coffee bar, rug, plants and the optional pieces. */
export function InstancedFurniture({ plan, desks, screens, pieces, lamps, emptyDesks, extraChairs }: InstancedFurnitureProps) {
  const inst = useMemo(
    () => roomInstances(plan, desks, pieces, { emptyDesks, chairs: extraChairs }),
    [plan, desks, pieces, emptyDesks, extraChairs],
  );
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
      {inst.models.map(spec => <ModelInstances key={spec.key} spec={spec} small={small} />)}
      <Chairs matrices={inst.chairs} desks={desks} />
      <SimpleInstances kind="mug" matrices={inst.deskMugs} small={small} />
      <SimpleInstances kind="mug" matrices={inst.roomMugs} />
      <SimpleInstances kind="bulb" matrices={inst.bulbs} lamps={lamps} />
      <ScreenInstances matrices={inst.screens} looks={screens} />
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
export function PlacedFurniture({ pieces }: { pieces: readonly PieceView[] }) {
  const kinds = [...new Set(pieces.map(p => p.model))].sort().join('\n');
  const models = useLoadedModels(useMemo(() => (kinds ? kinds.split('\n') : NO_MODELS), [kinds]));
  const geometries = useMemo(() => mergePieces(pieces, new Map([...models].map(([path, m]) => [path, bakedOf(path, m)]))), [pieces, models]);
  return <>{geometries.map(g => <PlacedQuarter key={g.uuid} geometry={g} />)}</>;
}

/** One instance: a plain mesh would need shader programs of its own beside those of the instanced furniture. */
function PlacedQuarter({ geometry }: { geometry: THREE.BufferGeometry }) {
  const batch = useMemo(() => bakedBatch(geometry, 1, true), [geometry]);
  useBatch(batch, IDENTITY);
  return <primitive object={batch.object} />;
}

/** Slab, walls, window frames, door, board, sofa, low table, stools, coffee machine: a few merged meshes. */
export function RoomShell({ plan, footprint }: { plan: RoomPlan; footprint?: readonly Bounds[] }) {
  const batch = useMemo(() => partsBatch(shellParts(plan, footprint), 1), [plan, footprint]);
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
    for (const m of b.owned.materials as THREE.MeshStandardMaterial[]) m.map = m.emissiveMap = picture;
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
