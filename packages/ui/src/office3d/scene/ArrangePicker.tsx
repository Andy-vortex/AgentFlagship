// The picture while 「布置办公室」 is open (block ARR): a click finds what stands there (logic/arrangePick.ts), and the selected
// piece has a bracket at each corner and an arrow over it. All the furniture is one invisible thing for the pointer and all
// the marks are one mesh, so however much stands in the room it costs one draw call, and nothing while the panel is shut.
// Members and pets keep their own clicks (Person.tsx, Pets.tsx), and a drag stays the camera's (CameraRig.tsx).
import { useEffect, useMemo, useRef, useSyncExternalStore } from 'react';
import { useThree, type ThreeEvent } from '@react-three/fiber';
import * as THREE from 'three';
import { mergeGeometries } from 'three/examples/jsm/utils/BufferGeometryUtils.js';
import { PressWatch, arrangeSession, onArrangeSession, pickAlong, theirsIs, type ArrangeSession, type PickBox } from '../logic/arrangePick.ts';
import { MARKER_MODELS, type MarkerModel } from '../logic/furniture.ts';
import { useBatch } from './InstancedFurniture';
import { IDENTITY, bakedBatch, placeMatrix, type InstanceBatch } from './instancing.ts';
import { leanGeometry } from './leanMesh.ts';
import { madeGeometry } from './madeFurniture.ts';

export function ArrangePicker() {
  const canvas = useThree(s => s.gl.domElement);
  const session = useSyncExternalStore(onArrangeSession, arrangeSession, arrangeSession);
  if (!session || (session.root && !session.root.contains(canvas))) return null;
  return (
    <>
      <PickSurface session={session} />
      {session.marks.length > 0 && <SelectionMarks marks={session.marks} />}
    </>
  );
}

/** Members and pets answer the pointer through these (Person.tsx, Pets.tsx). */
const isSomebody = (o: THREE.Object3D) => /^hit(-pet)?:/.test(o.name);

function PickSurface({ session }: { session: ArrangeSession }) {
  const canvas = useThree(s => s.gl.domElement);
  const { boxes, onPick } = session;
  const lastHitRef = useRef<{
    boxes: readonly PickBox[];
    ox: number; oy: number; oz: number;
    dx: number; dy: number; dz: number;
    hit: ReturnType<typeof pickAlong>;
  } | null>(null);
  // One hit always, however far: a click on nothing at all is one on an empty place.
  const raycast = useMemo(() => function (this: THREE.Mesh, caster: THREE.Raycaster, hits: THREE.Intersection[]) {
    const { origin, direction } = caster.ray;
    const hit = pickAlong(caster.ray, boxes);
    lastHitRef.current = {
      boxes,
      ox: origin.x, oy: origin.y, oz: origin.z,
      dx: direction.x, dy: direction.y, dz: direction.z,
      hit,
    };
    hits.push({ distance: hit.enter, point: origin.clone().addScaledVector(direction, hit.enter), object: this });
  }, [boxes]);

  const press = useRef(new PressWatch());
  useEffect(() => {
    const watch = press.current;
    const down = (e: PointerEvent) => watch.down(e.pointerId, e.clientX, e.clientY);
    const move = (e: PointerEvent) => watch.move(e.pointerId, e.clientX, e.clientY);
    const up = () => watch.up();
    canvas.addEventListener('pointerdown', down);
    canvas.addEventListener('pointermove', move);
    canvas.addEventListener('pointerup', up);
    canvas.addEventListener('pointercancel', up);
    return () => {
      canvas.removeEventListener('pointerdown', down);
      canvas.removeEventListener('pointermove', move);
      canvas.removeEventListener('pointerup', up);
      canvas.removeEventListener('pointercancel', up);
    };
  }, [canvas]);

  /** What is there for the panel; null when somebody stands before it or sits on it: the event goes on to them. */
  const found = (e: ThreeEvent<MouseEvent>) => {
    const cached = lastHitRef.current;
    const { origin, direction } = e.ray;
    const hit = cached
      && cached.boxes === boxes
      && cached.ox === origin.x && cached.oy === origin.y && cached.oz === origin.z
      && cached.dx === direction.x && cached.dy === direction.y && cached.dz === direction.z
      ? cached.hit
      : pickAlong(e.ray, boxes);
    return e.intersections.some(i => isSomebody(i.object) && theirsIs(hit, i.distance)) ? null : hit.what;
  };
  const click = (e: ThreeEvent<MouseEvent>) => {
    const what = found(e);
    if (!what) return;
    e.stopPropagation();
    if (press.current.wasClick) onPick(what);
  };
  const hover = (e: ThreeEvent<PointerEvent>) => {
    const what = found(e);
    if (what) document.body.style.cursor = what.kind === 'piece' ? 'pointer' : '';
  };
  useEffect(() => () => { document.body.style.cursor = ''; }, []);
  useSpotsForChecks(session);
  return <mesh name="arrange-pick" visible={false} raycast={raycast} onClick={click} onPointerMove={hover} />;
}

/**
 * For the browser checks (scripts/world_arrange_checks.py), like `personBox` in OfficeCanvas.tsx: where each box is in the picture,
 * in view pixels, and whether a click right there would find it; where any point of the room is in the picture; and where the marks stand.
 */
function useSpotsForChecks({ boxes, marks }: ArrangeSession): void {
  const get = useThree(s => s.get);
  useEffect(() => {
    const w = window as unknown as { __AO_OFFICE3D_STATS__?: Record<string, unknown> };
    const publish = (more: Record<string, unknown>) => { w.__AO_OFFICE3D_STATS__ = { ...(w.__AO_OFFICE3D_STATS__ ?? {}), ...more }; };
    const seen = (x: number, y: number, z: number) => {
      const { camera, size } = get();
      camera.updateMatrixWorld();
      const at = new THREE.Vector3(x, y, z).project(camera);
      return { at, x: ((at.x + 1) / 2) * size.width, y: ((1 - at.y) / 2) * size.height };
    };
    publish({
      arrangeSpots: () => boxes.map(b => {
        const { at, x, y } = seen(b.x, (b.bottom + b.top) / 2, b.z);
        const { camera, raycaster } = get();
        raycaster.setFromCamera(new THREE.Vector2(at.x, at.y), camera);
        return { ...b.what, x, y, room: [b.x, b.z], found: pickAlong(raycaster.ray, boxes).what === b.what };
      }),
      arrangePoint: (x: number, y: number, z: number) => { const s = seen(x, y, z); return { x: s.x, y: s.y }; },
      arrangeMarks: () => marks.map(m => [m.at.x, m.at.z]),
    });
    return () => publish({ arrangeSpots: undefined, arrangePoint: undefined, arrangeMarks: undefined });
  }, [boxes, marks, get]);
}

/** The marks as one geometry with the furniture's own material: no shader, no shadow, one draw call. */
function marksBatch(marks: ArrangeSession['marks']): InstanceBatch {
  const shapes = new Map(Object.values(MARKER_MODELS).map(m => {
    const lean = leanGeometry(madeGeometry(m as MarkerModel), m);
    // Merging takes the whole index: without what lies inside, which leanMesh.ts keeps behind the draw range for the shadow only.
    if (lean.index && lean.drawRange.count < lean.index.count) lean.setIndex([...lean.index.array.slice(0, lean.drawRange.count)]);
    lean.setDrawRange(0, Infinity);
    return [m as string, lean];
  }));
  const parts = marks.map(m => shapes.get(m.model)!.clone().applyMatrix4(placeMatrix(m.at.x, m.at.y, m.at.z, (m.at.rotationY * Math.PI) / 180, m.scale)));
  const merged = mergeGeometries(parts, false);
  for (const g of [...parts, ...shapes.values()]) g.dispose();
  if (!merged) throw new Error('office3d: marks could not be merged');
  merged.name = 'arrange-marks';
  merged.computeBoundingSphere();
  return bakedBatch(merged, 1, false);
}

function SelectionMarks({ marks }: { marks: ArrangeSession['marks'] }) {
  const batch = useMemo(() => marksBatch(marks), [marks]);
  useBatch(batch, IDENTITY);
  return <primitive object={batch.object} />;
}
