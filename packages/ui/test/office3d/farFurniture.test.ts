// scene/farFurniture.ts: furniture people put out is drawn simpler from the usual distance and in full close by.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { FURNITURE_BY_ASSET_KEY } from '../../src/office3d/logic/catalogArt.ts';
import { FURNITURE_MODELS, isMadeModel, SEASON_MODELS } from '../../src/office3d/logic/furniture.ts';
import { farIndex, FULL_WITHIN } from '../../src/office3d/scene/farFurniture.ts';
import { bakedBatch, bakeModel, type PieceView } from '../../src/office3d/scene/instancing.ts';
import { leanGeometry } from '../../src/office3d/scene/leanMesh.ts';
import { madeScene } from '../../src/office3d/scene/madeFurniture.ts';
import { farViewOf, mergePieces, quarterBatch } from '../../src/office3d/scene/placedFurniture.ts';
import { leanRanges, type PlantRange } from '../../src/office3d/scene/sway.ts';

async function lean(model: string): Promise<THREE.BufferGeometry> {
  if (isMadeModel(model)) return leanGeometry(bakeModel(madeScene(model), new THREE.Vector3()), model);
  const file = readFileSync(new URL('../../public' + model, import.meta.url));
  const { scene } = await new GLTFLoader().parseAsync(file.buffer.slice(file.byteOffset, file.byteOffset + file.byteLength), '');
  return leanGeometry(bakeModel(scene, new THREE.Vector3()), model);
}

const boxOf = (g: THREE.BufferGeometry, corners: Iterable<number>) => {
  const box = new THREE.Box3();
  for (const i of corners) box.expandByPoint(new THREE.Vector3().fromBufferAttribute(g.getAttribute('position'), i));
  return box;
};
const coloursOf = (g: THREE.BufferGeometry, corners: Iterable<number>) => {
  const c = g.getAttribute('color');
  return new Set([...corners].map(i => [c.getX(i), c.getY(i), c.getZ(i)].map(v => v.toFixed(3)).join()));
};

/** How far the middle of a triangle of the full piece is from the simple one at most, as a share of the piece's size. */
function strays(g: THREE.BufferGeometry, own: readonly number[], far: readonly number[], size: number): number {
  const p = g.getAttribute('position');
  const faces = (list: readonly number[]) => Array.from({ length: list.length / 3 }, (_, t) =>
    new THREE.Triangle(...([0, 1, 2].map(k => new THREE.Vector3().fromBufferAttribute(p, list[t * 3 + k])) as [THREE.Vector3, THREE.Vector3, THREE.Vector3])));
  const kept = faces(far);
  const [middle, near] = [new THREE.Vector3(), new THREE.Vector3()];
  let most = 0;
  for (const f of faces(own)) {
    // What looks down is not drawn from far away.
    if (f.getNormal(near).y < -0.9) continue;
    f.getMidpoint(middle);
    most = Math.max(most, Math.min(...kept.map(k => k.closestPointToPoint(middle, near).distanceTo(middle))));
  }
  return most / size;
}

test('from far away every piece keeps its size and all its colours, and all of them together lose three triangles in ten', async () => {
  let [before, after] = [0, 0];
  for (const model of new Set(Object.values(FURNITURE_BY_ASSET_KEY))) {
    const g = await lean(model);
    // What it draws; what nobody can see (scene/unseen.ts) stands behind that and is there for the shadow.
    const own = [...g.index!.array].slice(0, Math.min(g.index!.count, g.drawRange.count));
    const whole = [...g.index!.array];
    const far = farIndex(g);
    assert.deepEqual([...g.index!.array], whole, `${model}: the piece itself is not changed`);
    assert.ok(far.length > 0 && far.length <= own.length && far.length % 3 === 0, `${model}: ${own.length / 3} -> ${far.length / 3}`);
    const [a, b] = [boxOf(g, own), boxOf(g, far)];
    const size = a.min.distanceTo(a.max);
    const off = Math.max(a.min.distanceTo(b.min), a.max.distanceTo(b.max)) / size;
    assert.ok(off < 0.06, `${model}: its box is ${(off * 100).toFixed(1)} % off`);
    const stray = strays(g, own, far, size);
    assert.ok(stray < 0.04, `${model}: a part of it is ${(stray * 100).toFixed(1)} % of its size away`);
    // An underside is not in the picture; its colour may be.
    assert.deepEqual([...coloursOf(g, far)].sort(), [...coloursOf(g, own)].sort(), `${model}: a colour is gone`);
    assert.equal(farIndex(g), far, 'worked out once');
    before += own.length / 3;
    after += far.length / 3;
  }
  assert.ok(after < before * 0.7, `${before} -> ${after}`);
});

test('a square of the floor draws the simple version until the camera comes near a piece, stays full a little longer, and throws the whole shadow', async () => {
  const models = new Map<string, THREE.BufferGeometry>();
  for (const m of [SEASON_MODELS.pool, SEASON_MODELS.christmasTree]) models.set(m, await lean(m));
  const pieces: PieceView[] = [...models.keys()].map((model, i) => ({ id: 'p' + i, model, at: { x: 1 + i * 1.2, y: 0, z: 1, rotationY: 90 }, scale: 1 }));
  const [merged] = mergePieces(pieces, models);
  const view = farViewOf(merged);
  // Each piece's simple version stands where the piece does.
  let [corner, at] = [0, 0];
  for (const p of pieces) {
    const model = models.get(p.model)!;
    const mine = view.index.slice(at, at += farIndex(model).length);
    const all = Array.from({ length: model.getAttribute('position').count }, (_, i) => corner + i);
    corner += all.length;
    assert.ok(boxOf(merged, all).expandByScalar(1e-6).containsBox(boxOf(merged, mine)), p.model);
  }
  assert.equal(at, view.index.length);

  const whole = merged.index!.count;
  const plain = bakedBatch(merged.clone(), 1, true);
  const seen = Math.min(whole, plain.meshes[0].geometry.drawRange.count);
  plain.dispose();
  // As the room makes it: with the far version already on.
  const batch = quarterBatch(merged);
  const [mesh] = batch.meshes;
  const g = mesh.geometry;
  const camera = new THREE.PerspectiveCamera();
  const drawnFrom = (away: number) => {
    camera.position.set(pieces[1].at.x, 0, pieces[1].at.z + away);
    camera.updateMatrixWorld();
    (mesh.onBeforeRender as unknown as (...a: unknown[]) => void)(null, null, camera, g, mesh.material, null);
    return [g.drawRange.start, g.drawRange.count];
  };
  const [simple, full] = [[0, view.index.length], [view.index.length, seen]];
  assert.ok(simple[1] < full[1]);
  assert.deepEqual([g.drawRange.start, g.drawRange.count], simple, 'before the first picture');
  assert.deepEqual(drawnFrom(FULL_WITHIN * 1.05), simple);
  assert.deepEqual(drawnFrom(FULL_WITHIN * 0.99), full);
  assert.deepEqual(drawnFrom(FULL_WITHIN * 1.05), full, 'no flicker at the limit');
  assert.deepEqual(drawnFrom(FULL_WITHIN * 1.2), simple);
  const shadow = (hook: 'onBeforeShadow' | 'onAfterShadow') => (mesh[hook] as unknown as (...a: unknown[]) => void)(null, mesh, null, null, g, null, null);
  shadow('onBeforeShadow');
  assert.deepEqual([g.drawRange.start, g.drawRange.count], [view.index.length, whole], 'the whole thing, undersides too');
  shadow('onAfterShadow');
  assert.deepEqual([g.drawRange.start, g.drawRange.count], simple);
  batch.dispose();
});

test('a square with a plant that sways is cut in every picture like one at rest, and the plant is never cut', async () => {
  const models = new Map<string, THREE.BufferGeometry>();
  for (const m of [SEASON_MODELS.christmasTree, FURNITURE_MODELS.pottedPlant]) models.set(m, await lean(m));
  const pieces: PieceView[] = [...models.keys()].map((model, i) => ({ id: 'p' + i, model, at: { x: 1 + i, y: 0, z: 1, rotationY: 90 }, scale: 1 }));
  const [merged] = mergePieces(pieces, models);
  const plants = merged.userData.plants as readonly PlantRange[];
  assert.equal(plants.length, 1);
  const [{ start, count }] = plants;
  const batch = quarterBatch(merged);
  batch.setMatrices([new THREE.Matrix4()]);
  const [{ geometry: g, material, onBeforeRender }] = batch.meshes;
  const position = g.getAttribute('position') as THREE.BufferAttribute;
  const rest = Float32Array.from(position.array);
  const { length } = farViewOf(merged).index;
  const camera = new THREE.PerspectiveCamera();
  for (const [away, from, end] of [[4, length, g.index!.count], [30, 0, length]]) {
    camera.position.set(1 + away * 0.6, away * 0.5, 1 + away * 0.6);
    camera.updateMatrixWorld();
    const ranges = Array.from({ length: 12 }, (_, i) => {
      leanRanges(position, rest, plants, i / 3);
      (onBeforeRender as unknown as (...a: unknown[]) => void)(null, null, camera, g, material, null);
      const { start: first, count: n } = g.drawRange;
      // The undersides at the end of the list are for the shadow only.
      if (away > 10) for (let c = from; c < end; c++) {
        const isPlant = g.index!.getX(c) >= start && g.index!.getX(c) < start + count;
        assert.ok(!isPlant || (c >= first && c < first + n), 'a leaf is missing');
      }
      return `${first} ${n}`;
    });
    assert.equal(new Set(ranges).size, 1, `${away} m away: ${[...new Set(ranges)].join(', ')}`);
    assert.ok(g.drawRange.count < end - from, 'what does not sway is cut');
  }
  batch.dispose();
});

test('the room draws every square that way: nothing else makes a mesh of placed furniture', () => {
  const source = readFileSync(new URL('../../src/office3d/scene/InstancedFurniture.tsx', import.meta.url), 'utf8');
  assert.match(source, /function PlacedQuarter\([^]*?quarterBatch\(geometry\)[^]*?<primitive object=\{batch\.object\} \/>/);
  assert.match(source, /mergePieces\([^]*?geometries\.map\(g => <PlacedQuarter key=\{g\.uuid\} geometry=\{g\} sway=\{sway\} \/>\)/);
});

test('close by means close by: from where a piece fills a third of the picture it is drawn in full', () => {
  // The picture is 30 degrees high: a tree of 0.93 is a third of it from 5.2 away.
  const third = (0.93 * 3) / (2 * Math.tan((15 * Math.PI) / 180));
  assert.ok(FULL_WITHIN >= third, `in full within ${FULL_WITHIN}, a third of the picture at ${third.toFixed(1)}`);
  // Further out than half as far again it would be drawn in full in the usual view, which has no triangles to spare.
  assert.ok(FULL_WITHIN <= third * 1.5, `${FULL_WITHIN}`);
});
