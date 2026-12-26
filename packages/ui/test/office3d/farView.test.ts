// The simple versions for the usual view of the room: what people wear, hold and keep on the desk (scene/farShapes.ts),
// the characters themselves (scene/simplify.ts, scene/meshCuts.ts) and the change between the two (scene/dress.ts).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { clone as cloneSkinned } from 'three/examples/jsm/utils/SkeletonUtils.js';
import * as assets from '../../../../scripts/assets-notices.mjs';
import { APPEARANCE_REGISTRY } from '../../src/office3d/logic/appearance.ts';
import { CHARACTER_MODELS } from '../../src/office3d/logic/profile.ts';
import { handParts, mergeParts, ornamentParts, wearableParts, type Part } from '../../src/office3d/scene/accessoryShapes.ts';
import { accessoryResourceCount, dressPerson, holdInHand, holdOrnament } from '../../src/office3d/scene/dress.ts';
import { FAR_LIMIT, farHandParts, farOrnamentParts, farWearableParts } from '../../src/office3d/scene/farShapes.ts';
import { cutMesh, farKeep } from '../../src/office3d/scene/meshCuts.ts';
import { shareSkeletons } from '../../src/office3d/scene/personMotion.ts';
import { sharedGeometryCount } from '../../src/office3d/scene/sharedGeometry.ts';
import { coveredTriangles, simplifiedIndex } from '../../src/office3d/scene/simplify.ts';

const scenes = new Map<string, THREE.Object3D>();
for (const model of CHARACTER_MODELS) {
  const file = readFileSync(path.join(assets.MODELS_DIR, model.replace(/^\/models\//, '')));
  const loader = new GLTFLoader().register(() => ({ name: 'no-images', loadTexture: () => Promise.resolve(new THREE.Texture()) }));
  scenes.set(model, (await loader.parseAsync(file.buffer.slice(file.byteOffset, file.byteOffset + file.byteLength) as ArrayBuffer, '')).scene);
}
function person(model: string) {
  const root = cloneSkinned(scenes.get(model)!);
  shareSkeletons(root);
  const mesh = (name: string) => root.getObjectByName(name) as THREE.SkinnedMesh;
  return { root, head: mesh('head-mesh'), body: mesh('body-mesh') };
}
const triangles = (g: THREE.BufferGeometry) => (g.index?.count ?? g.getAttribute('position').count) / 3;
const boxOf = (g: THREE.BufferGeometry) => new THREE.Box3().setFromBufferAttribute(g.getAttribute('position') as THREE.BufferAttribute);
const drawnBox = (g: THREE.BufferGeometry) => {
  const box = new THREE.Box3();
  for (let i = 0; i < g.index!.count; i++) box.expandByPoint(new THREE.Vector3().fromBufferAttribute(g.getAttribute('position'), g.index!.getX(i)));
  return box;
};

type Pair = { key: string; place: keyof typeof FAR_LIMIT; near: Part[] | null; far: Part[] };
const pairs: Pair[] = Object.values(APPEARANCE_REGISTRY).flatMap((e): Pair[] => {
  if (e.kind === 'accessory-model') return [{ key: e.key, place: 'face', near: null, far: farWearableParts('sunglasses', e.color, e.accent) }];
  if (e.kind !== 'procedural') return [];
  if (e.place === 'desk') return [{ key: e.key, place: 'desk', near: ornamentParts(e.shape, e.color), far: farOrnamentParts(e.shape, e.color) }];
  if (e.place === 'hand') return [{ key: e.key, place: 'hand', near: handParts(e.shape, e.color, e.accent), far: farHandParts(e.shape, e.color, e.accent) }];
  return [{ key: e.key, place: e.place, near: wearableParts(e.shape, e.color, e.accent), far: farWearableParts(e.shape, e.color, e.accent) }];
});

test('a whole outfit in the simple version adds at most 104 triangles: 48 on the head, 16 in the face, 24 in the hand, 16 on the desk', () => {
  assert.equal(Object.values(FAR_LIMIT).reduce((a, b) => a + b, 0), 104);
  assert.equal(pairs.length, 25 + 14 + 16 + 9);
  for (const { key, place, far } of pairs) {
    const n = triangles(mergeParts(far));
    assert.ok(n >= 2 && n <= FAR_LIMIT[place], `${key}: ${n} triangles, ${FAR_LIMIT[place]} allowed`);
  }
});

test('the simple version has the size, the place and the main colours of the full one', () => {
  for (const { key, near, far } of pairs) {
    if (!near) continue;
    const [a, b] = [mergeParts(near), mergeParts(far)];
    const [full, simple] = [boxOf(a), boxOf(b)];
    for (const axis of ['x', 'y', 'z'] as const) {
      // The underside of a hat is inside the head, and loops behind the cheeks are thinner than a pixel: both may be missing.
      const below = (axis === 'y' && key.startsWith('head.')) || (axis === 'z' && key.startsWith('face.')) ? 0.1 : 0.06;
      assert.ok(Math.abs(full.min[axis] - simple.min[axis]) < below && Math.abs(full.max[axis] - simple.max[axis]) < 0.06,
        `${key} ${axis}: ${full.min[axis].toFixed(3)}..${full.max[axis].toFixed(3)} and ${simple.min[axis].toFixed(3)}..${simple.max[axis].toFixed(3)}`);
    }
    // The colour that covers most of the full version is the main hue of the simple one too.
    const mean = (g: THREE.BufferGeometry) => {
      const [sum, p, c] = [new THREE.Color(0, 0, 0), g.getAttribute('position'), g.getAttribute('color')];
      let area = 0;
      const at = (i: number) => new THREE.Vector3().fromBufferAttribute(p, i);
      for (let i = 0; i < p.count; i += 3) {
        const w = at(i + 1).sub(at(i)).cross(at(i + 2).sub(at(i))).length();
        area += w;
        sum.add(new THREE.Color().fromBufferAttribute(c, i).multiplyScalar(w));
      }
      return sum.multiplyScalar(1 / area);
    };
    const [m, n] = [mean(a), mean(b)];
    assert.ok(Math.hypot(m.r - n.r, m.g - n.g, m.b - n.b) < 0.35, `${key}: ${m.getHexString()} and ${n.getHexString()}`);
  }
});

test('every character is drawn with at most 56% of its triangles from far away, as large as before, in all its colours, with eyes and mouth whole', () => {
  let [all, left] = [0, 0];
  for (const model of CHARACTER_MODELS) {
    const { root, head, body } = person(model);
    const undo = dressPerson(root, model, { top: 'top.shirt.sky', bottom: 'bottom.pants.navy', head: null, face: null }, {}, 'far');
    for (const mesh of [head, body]) {
      const full = scenes.get(model)!.getObjectByName(mesh.name) as THREE.SkinnedMesh;
      const [before, after] = [triangles(full.geometry), triangles(mesh.geometry)];
      all += before;
      left += after;
      assert.ok(after <= before * 0.56, `${model} ${mesh.name}: ${before} -> ${after}`);
      const [a, b] = [drawnBox(full.geometry), drawnBox(mesh.geometry)];
      assert.ok(a.min.distanceTo(b.min) < 0.03 && a.max.distanceTo(b.max) < 0.03, `${model} ${mesh.name}: ${JSON.stringify([a, b])}`);
      const cells = (g: THREE.BufferGeometry) => new Set(Array.from(g.index!.array, i => `${Math.floor(g.getAttribute('uv').getX(i) * 16)}`));
      assert.deepEqual([...cells(mesh.geometry)].sort(), [...cells(full.geometry)].sort(), `${model} ${mesh.name}: colours`);
    }
    const face = (g: THREE.BufferGeometry) => {
      const p = g.getAttribute('position');
      let n = 0;
      for (let t = 0; t < g.index!.count; t += 3) {
        if ([0, 1, 2].map(k => g.index!.getX(t + k)).every(i => Math.abs(p.getZ(i) - 0.16) < 0.002 && p.getY(i) > 0.4 && p.getY(i) < 0.515 && Math.abs(p.getX(i)) < 0.12)) n++;
      }
      return n;
    };
    // male-a and male-e wear glasses of their own, male-g an eye patch, male-b, male-c and male-g a moustache: what is wholly behind
    // them is left out until they are taken off. male-f has simpler eyes (15 is all of his).
    assert.ok(face(head.geometry) >= (/-male-[ae]\.glb$/.test(model) ? 8 : /-male-g\.glb$/.test(model) ? 12 : /-male-f\.glb$/.test(model) ? 15 : /-male-[bc]\.glb$/.test(model) ? 18 : 20), `${model}: ${face(head.geometry)} triangles of eyes and mouth`);
    undo();
  }
  assert.ok(left <= all * 0.54, `${all} -> ${left}`);
});

test('no skin shows through the hair from far away: nothing under the hair sticks out of it', () => {
  // Seen from every side, the first thing hit is the same colour cell in both versions almost everywhere.
  const dirs = [[0, 0.5, 1], [1, 0.5, 0], [-1, 0.5, 0], [0, 0.5, -1], [0, 1, 0.1]].map(d => new THREE.Vector3(...(d as [number, number, number])).normalize());
  for (const model of CHARACTER_MODELS) {
    const full = (scenes.get(model)!.getObjectByName('head-mesh') as THREE.SkinnedMesh).geometry;
    const simple = full.clone();
    simple.setIndex(new THREE.BufferAttribute(simplifiedIndex(full, farKeep('head', triangles(full))), 1));
    const cell = (g: THREE.BufferGeometry, ray: THREE.Raycaster) => {
      const hit = ray.intersectObject(new THREE.Mesh(g, new THREE.MeshBasicMaterial()))[0];
      return hit ? Math.floor(hit.uv!.x * 16) : null;
    };
    let [same, seen] = [0, 0];
    for (const d of dirs) {
      const right = new THREE.Vector3(0, 1, 0).cross(d).normalize();
      const up = d.clone().cross(right);
      for (let i = -9; i <= 9; i++) for (let j = -9; j <= 9; j++) {
        const from = new THREE.Vector3(0, 0.52, 0).addScaledVector(d, 2).addScaledVector(right, i * 0.02).addScaledVector(up, j * 0.02);
        const ray = new THREE.Raycaster(from, d.clone().negate());
        const before = cell(full, ray);
        if (before === null) continue;
        seen++;
        if (cell(simple, ray) === before) same++;
      }
    }
    assert.ok(same / seen > 0.93, `${model}: ${(100 * same / seen).toFixed(1)}% as before`);
  }
});

test('from the front the simple head of every character has the same colour in the same place: beard, fringe and eye patch are still there', () => {
  const ahead = new THREE.Vector3(0, 0, -1);
  for (const model of CHARACTER_MODELS) {
    const full = (scenes.get(model)!.getObjectByName('head-mesh') as THREE.SkinnedMesh).geometry;
    const simple = full.clone().setIndex(new THREE.BufferAttribute(simplifiedIndex(full, farKeep('head', triangles(full))), 1));
    const heads = [full, simple].map(g => new THREE.Mesh(g, new THREE.MeshBasicMaterial()));
    let [seen, same] = [0, 0];
    for (let x = -0.16; x <= 0.16; x += 0.01) {
      for (let y = 0.34; y <= 0.66; y += 0.01) {
        const ray = new THREE.Raycaster(new THREE.Vector3(x, y, 2), ahead);
        const [a, b] = heads.map(h => ray.intersectObject(h)[0]?.uv).map(uv => uv && Math.floor(uv.x * 8) + 8 * Math.floor(uv.y * 4));
        if (a === undefined) continue;
        seen++;
        if (a === b) same++;
      }
    }
    assert.ok(seen > 300 && same / seen >= 0.9, `${model}: ${same} of ${seen}`);
  }
});

test('from all four sides the simple body has nearly the same outline and colours: sleeves, belt, hands and shoes keep their size', () => {
  const sides = [[0, 0, 1], [1, 0, 0], [-1, 0, 0], [0, 0, -1]].map(d => new THREE.Vector3(...(d as [number, number, number])));
  for (const model of CHARACTER_MODELS) {
    const { body } = person(model);
    const full = body.geometry;
    const undo = cutMesh(body, { far: true });
    const both = [full, body.geometry].map(g => new THREE.Mesh(g, new THREE.MeshBasicMaterial()));
    let [seen, same] = [0, 0];
    for (const d of sides) {
      const right = new THREE.Vector3(0, 1, 0).cross(d);
      for (let i = -25; i <= 25; i++) for (let y = 0.01; y < 0.4; y += 0.015) {
        const ray = new THREE.Raycaster(new THREE.Vector3(0, y, 0).addScaledVector(d, 2).addScaledVector(right, i * 0.012), d.clone().negate());
        const [a, b] = both.map(m => ray.intersectObject(m)[0]?.uv).map(uv => (uv ? Math.floor(uv.x * 8) + 8 * Math.floor(uv.y * 4) : -1));
        if (a < 0 && b < 0) continue;
        seen++;
        if (a === b) same++;
      }
    }
    // female-a, with two crutches, has the most corners to lose; everybody else is above 88%.
    assert.ok(seen > 800 && same / seen >= (model.endsWith('-female-a.glb') ? 0.84 : 0.88), `${model}: ${(100 * same / seen).toFixed(1)}% as before`);
    undo();
  }
});

test('nobody costs more than about 180 triangles of head and 225 of body from far away, however finely they were made', () => {
  const most = { head: 0, body: 0 };
  for (const model of CHARACTER_MODELS) {
    const { head, body } = person(model);
    const undo = [head, body].map(mesh => cutMesh(mesh, { far: true }));
    assert.ok(triangles(head.geometry) <= 183 && triangles(body.geometry) <= 226, `${model}: ${triangles(head.geometry)} and ${triangles(body.geometry)}`);
    most.head = Math.max(most.head, triangles(head.geometry));
    most.body = Math.max(most.body, triangles(body.geometry));
    undo.forEach(u => u());
  }
  assert.ok(most.head > 170 && most.body > 220, `and the finest ones use what they may: ${JSON.stringify(most)}`);
});

test('the skull under the hair is found, the hair and the face are not', () => {
  const box = (size: number, x = 0) => new THREE.BoxGeometry(size, size, size).translate(x, 0, 0);
  const [inner, outer] = [box(1), box(1.05)];
  const position = new Float32Array([...inner.getAttribute('position').array, ...outer.getAttribute('position').array]);
  const g = new THREE.BufferGeometry();
  g.setAttribute('position', new THREE.BufferAttribute(position, 3));
  g.setIndex([...inner.index!.array, ...Array.from(outer.index!.array, i => i + inner.getAttribute('position').count)]);
  const covered = coveredTriangles(g);
  assert.deepEqual([...covered].sort((a, b) => a - b), Array.from({ length: 12 }, (_, i) => i));
});

test('going near and far again swaps everything and leaves nothing behind; the parts can be taken off in any order', () => {
  assert.deepEqual(accessoryResourceCount(), { geometries: 0, materials: 0 });
  const model = CHARACTER_MODELS[3];
  const { root, head, body } = person(model);
  const [fullHead, fullBody] = [head.geometry, body.geometry];
  const look = { top: 'top.shirt.sky', bottom: 'bottom.pants.navy', head: 'head.santa-hat.red', face: 'face.glasses.round' };
  const wornTriangles = () => triangles((root.getObjectByName('ao-wearable') as THREE.Mesh).geometry);
  const seen: number[][] = [];
  for (const detail of ['far', 'near', 'far', 'near'] as const) {
    const undo = [dressPerson(root, model, look, {}, detail), holdInHand(root, model, 'hand.book.red', detail)!.undo];
    const ornament = new THREE.Mesh();
    undo.push(holdOrnament(ornament, 'desk.duck.yellow', detail)!);
    seen.push([triangles(head.geometry), triangles(body.geometry), wornTriangles(), triangles(ornament.geometry)]);
    (detail === 'far' ? undo : undo.reverse()).forEach(u => u());
    assert.deepEqual(accessoryResourceCount(), { geometries: 0, materials: 0 }, detail);
    assert.equal(sharedGeometryCount(), 0);
    assert.equal(head.geometry, fullHead);
    assert.ok(body.geometry === fullBody);
  }
  assert.deepEqual(seen[0], seen[2]);
  assert.deepEqual(seen[1], seen[3]);
  seen[0].forEach((n, i) => assert.ok(n < seen[1][i], `part ${i}: ${n} from far, ${seen[1][i]} close by`));
});

test('cuts of one mesh add up and come off one by one', () => {
  const { body } = person(CHARACTER_MODELS.find(m => m.includes('female-a'))!);
  const full = body.geometry;
  const far = cutMesh(body, { far: true });
  const onlyFar = triangles(body.geometry);
  const hand = cutMesh(body, { freeHand: CHARACTER_MODELS.find(m => m.includes('female-a'))! });
  assert.ok(triangles(body.geometry) < onlyFar, 'without the crutch of that arm');
  far();
  assert.equal(triangles(full) - triangles(body.geometry), 66);
  far();
  assert.equal(triangles(full) - triangles(body.geometry), 66, 'undone twice is undone once');
  hand();
  assert.equal(body.geometry, full);
  assert.equal(sharedGeometryCount(), 0);
});
