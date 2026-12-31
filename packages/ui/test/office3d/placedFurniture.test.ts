import test from 'node:test';
import { CATALOG_COUNTS } from '../fixtures/catalogCounts.ts';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { FURNITURE_BY_ASSET_KEY } from '../../src/office3d/logic/catalogArt.ts';
import { blockedCells, placementAt } from '../../src/office3d/logic/furnitureGrid.ts';
import { MADE_MODELS, isMadeModel } from '../../src/office3d/logic/furniture.ts';
import { memberZoneOf } from '../../src/office3d/logic/members.ts';
import { createOfficePlanner } from '../../src/office3d/logic/officePlan.ts';
import { FULL_WITHIN } from '../../src/office3d/scene/farFurniture.ts';
import { bakeModel, bulbParts, chairParts, mugParts, placeMatrix, type Part, type PieceView } from '../../src/office3d/scene/instancing.ts';
import { madeScene } from '../../src/office3d/scene/madeFurniture.ts';
import { farViewOf, mergePieces, quarterBatch, SQUARE, squareOf } from '../../src/office3d/scene/placedFurniture.ts';
import { roundedBox } from '../../src/office3d/scene/wingParts.ts';

const triangles = (g: THREE.BufferGeometry) => (g.index?.count ?? g.getAttribute('position').count) / 3;
const corner = (g: THREE.BufferGeometry, i: number) => new THREE.Vector3().fromBufferAttribute(g.getAttribute('position'), g.index ? g.index.getX(i) : i);
const facing = (g: THREE.BufferGeometry, t: number) => {
  const [a, b, c] = [0, 1, 2].map(k => corner(g, t * 3 + k));
  return b.sub(a).cross(c.sub(a)).normalize();
};

async function fileScene(model: string): Promise<THREE.Group> {
  const file = readFileSync(new URL('../../public' + model, import.meta.url));
  return (await new GLTFLoader().parseAsync(file.buffer.slice(file.byteOffset, file.byteOffset + file.byteLength), '')).scene;
}

async function baked(model: string): Promise<THREE.BufferGeometry> {
  const scene = isMadeModel(model) ? madeScene(model) : await fileScene(model);
  const box = new THREE.Box3().setFromObject(scene);
  const middle = box.getCenter(new THREE.Vector3());
  return bakeModel(scene, new THREE.Vector3(-middle.x, -box.min.y, -middle.z));
}

test('P1: every kind of furniture at once is one mesh per square of the floor, with every piece whole and in its place', async () => {
  const kinds = [...new Set(Object.values(FURNITURE_BY_ASSET_KEY))];
  assert.ok(kinds.length >= CATALOG_COUNTS.furniture, String(kinds.length));
  const models = new Map<string, THREE.BufferGeometry>();
  for (const k of kinds) models.set(k, await baked(k));
  const pieces: PieceView[] = kinds.map((model, i) => ({ id: 'p' + i, model, at: { x: (i % 6) * 1.5 - 4, y: i % 5 ? 0 : 0.4, z: Math.floor(i / 6) * 1.5 - 3.5, rotationY: i * 90 }, scale: i % 3 ? 1 : 0.8 }));
  const meshes = mergePieces(pieces, models);
  assert.equal(meshes.reduce((n, g) => n + triangles(g), 0), kinds.reduce((n, k) => n + triangles(models.get(k)!), 0));
  const squares = new Map<string, PieceView[]>();
  for (const p of pieces) squares.set(squareOf(p.at), [...(squares.get(squareOf(p.at)) ?? []), p]);
  assert.equal(meshes.length, squares.size);
  [...squares.keys()].forEach((q, i) => {
    const want = new THREE.Box3();
    let from = 0;
    for (const p of squares.get(q)!) {
      const alone = models.get(p.model)!.clone().applyMatrix4(placeMatrix(p.at.x, p.at.y, p.at.z, (p.at.rotationY * Math.PI) / 180, p.scale));
      alone.computeBoundingBox();
      want.union(alone.boundingBox!);
      const [a, b] = [alone.getAttribute('position'), meshes[i].getAttribute('position')];
      for (let v = 0; v < a.count; v += 7) assert.ok(new THREE.Vector3().fromBufferAttribute(a, v).distanceTo(new THREE.Vector3().fromBufferAttribute(b, from + v)) < 1e-5, p.model);
      from += a.count;
    }
    assert.ok(meshes[i].boundingSphere!.containsPoint(want.getCenter(new THREE.Vector3())));
    assert.ok(meshes[i].getAttribute('color') && meshes[i].getAttribute('normal'));
  });
});

test('P5: a square is as wide as it says, everywhere on the floor, also left of and behind the middle', () => {
  for (const x of [-2 * SQUARE, -SQUARE, 0, SQUARE]) for (const z of [-SQUARE, 0]) {
    const [first, last] = [{ x, z }, { x: x + SQUARE * 0.99, z: z + SQUARE * 0.99 }];
    assert.equal(squareOf(first), squareOf(last));
    assert.notEqual(squareOf(first), squareOf({ x: x + SQUARE, z }));
    assert.notEqual(squareOf(first), squareOf({ x, z: z + SQUARE }));
  }
  assert.equal(squareOf({ x: -0, z: -0 }), squareOf({ x: 0, z: 0 }));
});

test('P5b: the squares are as small as was measured: two pieces three apart are two meshes, two pieces one apart are one', async () => {
  // 5 and 7.5 wide cost what this saves (the table at SQUARE); the triangle cap alone would let that through.
  assert.equal(SQUARE, 2.5);
  const model = '/models/furniture/trashcan.glb';
  const models = new Map([[model, await baked(model)]]);
  const at = (x: number, z: number): PieceView => ({ id: `${x} ${z}`, model, at: { x, y: 0, z, rotationY: 0 }, scale: 1 });
  assert.equal(mergePieces([at(1, 1), at(4, 1)], models).length, 2);
  assert.equal(mergePieces([at(1, 1), at(1, 4)], models).length, 2);
  assert.equal(mergePieces([at(1, 1), at(2, 1)], models).length, 1);
});

test('P6: the camera close to one piece has its square drawn in full and the rest of that half of the room not', async () => {
  const model = '/models/furniture/trashcan.glb';
  const models = new Map([[model, await baked(model)]]);
  // Four squares in a row on one side of the middle: one mesh of quarters would draw all of them in full.
  const pieces: PieceView[] = [0, 1, 2, 3].map(i => ({ id: 'p' + i, model, at: { x: (i + 0.5) * SQUARE, y: 0, z: 1, rotationY: 0 }, scale: 1 }));
  const camera = new THREE.PerspectiveCamera();
  camera.position.set(pieces[0].at.x, 1, 1);
  camera.updateMatrixWorld();
  const meshes = mergePieces(pieces, models);
  assert.equal(meshes.length, 4);
  const inFull = meshes.map(merged => {
    const simple = farViewOf(merged).index.length;
    const batch = quarterBatch(merged);
    const [mesh] = batch.meshes;
    (mesh.onBeforeRender as unknown as (...a: unknown[]) => void)(null, null, camera, mesh.geometry, mesh.material, null);
    const full = mesh.geometry.drawRange.start === simple;
    batch.dispose();
    return full;
  });
  assert.deepEqual(inFull, pieces.map(p => Math.hypot(p.at.x - pieces[0].at.x, 1) < FULL_WITHIN));
  assert.ok(inFull[0] && !inFull[3]);
});

test('P7: the fullest room, pieces on every spot of the floor, is few enough meshes for the draw calls there are', () => {
  // 96 draw calls in the picture and 39 for the shadow with one mesh per quarter, of 160 and 100 (scripts/office3d-budget.json).
  for (const level of [0, 1, 2, 3, 4, 5, 6] as const) {
    const { plan } = createOfficePlanner(memberZoneOf)({ level, facilities: new Set() }, [], new Map());
    const blocked = blockedCells(plan);
    const keys = new Set<string>();
    for (let row = 0; row < plan.gridRows; row++) for (let col = 0; col < plan.gridCols; col++) {
      if (!blocked[row * plan.gridCols + col]) keys.add(squareOf(placementAt(plan, { ownedId: 'x', col, row, turns: 0 }, { w: 1, d: 1 })));
    }
    assert.ok(keys.size >= 4 && keys.size <= 32, `level ${level}: ${keys.size}`);
  }
});

test('P2: a model that is not loaded is left out, and an empty room has no mesh', async () => {
  const [bear, desk] = [MADE_MODELS.teddy, '/models/furniture/trashcan.glb'];
  const at = { x: 1, y: 0, z: 1, rotationY: 0 };
  const models = new Map([[bear, await baked(bear)]]);
  const before = triangles(models.get(bear)!);
  const places = [...models.get(bear)!.getAttribute('position').array];
  assert.deepEqual(mergePieces([{ id: 'a', model: bear, at, scale: 1 }, { id: 'b', model: desk, at, scale: 1 }], models).map(triangles), [before]);
  assert.deepEqual(mergePieces([{ id: 'b', model: desk, at, scale: 1 }], models), []);
  assert.deepEqual(mergePieces([], models), []);
  assert.deepEqual([...models.get(bear)!.getAttribute('position').array], places, 'the baked model itself is not moved');
});

test('P3: a bevelled box has 44 triangles, the size asked for, no hole, and every face looks outwards', () => {
  for (const [w, h, d, r] of [[0.8, 0.06, 0.4, 0.015], [0.5, 0.42, 0.3, 0.02], [0.6, 0.006, 0.4, 0.002], [0.1, 0.004, 0.1, 0.05]]) {
    const g = roundedBox(w, h, d, r);
    assert.equal(triangles(g), 44);
    g.computeBoundingBox();
    const size = g.boundingBox!.getSize(new THREE.Vector3());
    assert.ok(Math.abs(size.x - w) + Math.abs(size.y - h) + Math.abs(size.z - d) < 1e-6, size.toArray().join());
    const key = (i: number) => corner(g, i).toArray().map(v => v.toFixed(5)).join();
    const edges = new Map<string, number>();
    for (let t = 0; t < 44; t++) {
      const middle = corner(g, t * 3).add(corner(g, t * 3 + 1)).add(corner(g, t * 3 + 2));
      assert.ok(facing(g, t).dot(middle) > 0, `triangle ${t} looks inwards`);
      for (let k = 0; k < 3; k++) edges.set(key(t * 3 + k) + '>' + key(t * 3 + ((k + 1) % 3)), 1);
    }
    for (const e of edges.keys()) assert.ok(edges.has(e.split('>').reverse().join('>')), 'an open edge: ' + e);
  }
});

test('P4: what stands on every desk is cheap: a chair at most 90 triangles, a mug 110, a bulb 120, and nothing faces the floor that has no shadow to cast', () => {
  const count = (parts: Part[]) => parts.reduce((n, p) => n + triangles(p.geometry), 0);
  assert.ok(count(chairParts()) <= 90, String(count(chairParts())));
  assert.ok(count(mugParts()) <= 110, String(count(mugParts())));
  assert.ok(count(bulbParts()) <= 120, String(count(bulbParts())));
  const [foot, cup] = [chairParts().filter(p => !p.cast)[0], mugParts()[0]];
  for (const p of [foot, cup]) {
    let up = 0;
    for (let t = 0; t < triangles(p.geometry); t++) {
      const y = facing(p.geometry, t).y;
      assert.ok(y > -0.9, 'an underside');
      if (y > 0.9) up++;
    }
    assert.ok(up >= 12, 'the top is there');
  }
});
