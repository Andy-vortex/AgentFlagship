// Leaving out what looks away from the camera (scene/facing.ts): from wherever the camera is, only triangles the graphics
// card would not have drawn are missing, and the shadow map gets all of them.
import assert from 'node:assert/strict';
import test from 'node:test';
import * as THREE from 'three';
import { DEFAULT_DIR } from '../../src/office3d/logic/cameraControl.ts';
import { Facing } from '../../src/office3d/scene/facing.ts';
import { FURNITURE_MODELS } from '../../src/office3d/logic/furniture.ts';
import { bakedBatch, modelBatch } from '../../src/office3d/scene/instancing.ts';
import { makeGlass, whiteCorners } from '../../src/office3d/scene/materials.ts';
import { leaning } from '../../src/office3d/scene/sway.ts';

const HOME = new THREE.Vector3(DEFAULT_DIR.x, DEFAULT_DIR.y, DEFAULT_DIR.z);
const camera = (at: THREE.Vector3): THREE.PerspectiveCamera => {
  const c = new THREE.PerspectiveCamera(30, 1, 0.1, 80);
  c.position.copy(at);
  c.lookAt(0, 0, 0);
  c.updateMatrixWorld();
  return c;
};
/** From all round the room, high and low, near and far. */
const CAMERAS = [20, 45, 65].flatMap(polar => Array.from({ length: 24 }, (_, i) => i * 15).flatMap(around => [1.2, 4, 25].map(far =>
  camera(new THREE.Vector3().setFromSphericalCoords(far, polar * Math.PI / 180, around * Math.PI / 180)))));

type Callback = (...args: unknown[]) => void;
const before = (mesh: THREE.Mesh, c: THREE.Camera) => (mesh.onBeforeRender as unknown as Callback)(null, null, c);
const shadow = (mesh: THREE.Mesh, when: 'onBeforeShadow' | 'onAfterShadow') => ((mesh as unknown as Record<string, Callback>)[when])();
const triangle = (g: THREE.BufferGeometry, i: number) => [0, 1, 2].map(k => new THREE.Vector3().fromBufferAttribute(g.getAttribute('position'), g.index!.getX(i + k)));
const drawn = (mesh: THREE.Mesh) => mesh.geometry.drawRange.count / 3;

/** Every triangle the camera sees the front of, in any instance, has to be in what is drawn; how many are left out. */
function complete(mesh: THREE.InstancedMesh, c: THREE.Camera, what: string): number {
  before(mesh, c);
  const { geometry } = mesh;
  const { start, count } = geometry.drawRange;
  const m = new THREE.Matrix4();
  for (let i = 0; i < geometry.index!.count; i += 3) {
    if (i >= start && i < start + count) continue;
    for (let n = 0; n < mesh.count; n++) {
      mesh.getMatrixAt(n, m);
      const [p, q, r] = triangle(geometry, i).map(v => v.applyMatrix4(m));
      const normal = q.clone().sub(p).cross(r.clone().sub(p)).normalize();
      assert.ok(normal.dot(c.position.clone().sub(p)) <= 1e-6, `${what}: a triangle that looks at the camera is missing`);
    }
  }
  return geometry.index!.count / 3 - count / 3;
}
const thing = () => {
  const box = new THREE.BoxGeometry(1, 0.6, 0.4).toNonIndexed();
  const ball = new THREE.SphereGeometry(0.3, 14, 10).translate(0.7, 0, 0.2).toNonIndexed();
  const g = new THREE.BufferGeometry();
  for (const name of ['position', 'normal', 'uv']) {
    g.setAttribute(name, new THREE.Float32BufferAttribute([...box.getAttribute(name).array, ...ball.getAttribute(name).array], name === 'uv' ? 2 : 3));
  }
  return whiteCorners(g);
};
const at = (x: number, z: number, turn: number) => new THREE.Matrix4().makeRotationY(turn * Math.PI / 180).setPosition(x, 0, z);
const batchOf = (...where: THREE.Matrix4[]) => {
  const batch = bakedBatch(thing(), where.length, true);
  batch.setMatrices(where);
  return batch.meshes[0];
};

test('nothing that looks at the camera is missing, wherever it is and however the things are turned', () => {
  for (const [what, mesh] of [
    ['one', batchOf(at(0, 0, 0))], ['one turned round', batchOf(at(1, -2, 200))],
    ['three turned alike', batchOf(at(-3, 0, 90), at(0, 0, 90), at(3, 2, 90))], ['three each their own way', batchOf(at(-3, 0, 0), at(0, 0, 120), at(3, 2, 240))],
  ] as const) for (const c of CAMERAS) complete(mesh, c, `${what}, from ${c.position.toArray().map(v => v.toFixed(1))}`);
});

test('from the usual side about a third or more is left out, for one turned round as well', () => {
  for (const turn of [0, 90, 200]) {
    const mesh = batchOf(at(0, 0, turn));
    const all = mesh.geometry.index!.count / 3;
    const gone = complete(mesh, camera(HOME.clone().multiplyScalar(20)), `turned by ${turn}`);
    assert.ok(gone >= all * 0.3, `turned by ${turn}: ${gone} of ${all} left out`);
  }
});

test('each picture is cut for its own camera, not for the one before', () => {
  const mesh = batchOf(at(0, 0, 0));
  const front = camera(HOME.clone().multiplyScalar(20));
  const back = camera(new THREE.Vector3(-HOME.x, HOME.y, -HOME.z).multiplyScalar(20));
  complete(mesh, front, 'front');
  const range = { ...mesh.geometry.drawRange };
  complete(mesh, back, 'then the back');
  complete(mesh, front, 'and the front again');
  assert.deepEqual({ ...mesh.geometry.drawRange }, range);
});

test('the shadow map gets everything, whatever the picture before it left out', () => {
  const mesh = batchOf(at(0, 0, 0));
  before(mesh, camera(HOME.clone().multiplyScalar(20)));
  assert.ok(drawn(mesh) < mesh.geometry.index!.count / 3);
  shadow(mesh, 'onBeforeShadow');
  assert.equal(mesh.geometry.drawRange.start, 0);
  assert.ok(mesh.geometry.drawRange.count >= mesh.geometry.index!.count);
  shadow(mesh, 'onAfterShadow');
  complete(mesh, camera(HOME.clone().multiplyScalar(20)), 'after the shadow');
});

test('the triangles are the same ones as before, only in another order', () => {
  const key = (g: THREE.BufferGeometry) => Array.from({ length: (g.index?.count ?? g.getAttribute('position').count) / 3 }, (_, t) =>
    [0, 1, 2].map(k => { const v = g.index ? g.index.getX(t * 3 + k) : t * 3 + k; return new THREE.Vector3().fromBufferAttribute(g.getAttribute('position'), v).toArray().map(n => n.toFixed(5)).join(); }).join('/')).sort();
  const was = key(thing());
  // Its underside is last in the list and never in the picture (scene/unseen.ts), but it is there.
  assert.deepEqual(key(batchOf(at(0, 0, 0)).geometry), was);
});

test('of what lies in one plane the first still comes first: a border on the back of a cupboard stays on top of it', () => {
  // Boards of all sizes on one wall, somewhere in the room and turned any way: rounding puts each a hair before or behind.
  const boards = Array.from({ length: 40 }, (_, i) => new THREE.PlaneGeometry(0.1 + (i % 7) * 0.13, 0.05 + (i % 5) * 0.21).translate((i % 11) * 0.17, (i % 3) * 0.3, 0));
  for (const turn of [110, 143, 200, 251, 300]) {
    const placed = new THREE.Matrix4().makeRotationY(turn * Math.PI / 180).setPosition(5.3, 0.7, -4.1);
    const parts = boards.map(b => b.clone().applyMatrix4(placed).toNonIndexed());
    const g = new THREE.BufferGeometry();
    for (const name of ['position', 'normal', 'uv']) g.setAttribute(name, new THREE.Float32BufferAttribute(parts.flatMap(p => [...p.getAttribute(name).array]), name === 'uv' ? 2 : 3));
    const batch = bakedBatch(whiteCorners(g), 1, true);
    batch.setMatrices([new THREE.Matrix4()]);
    const firsts = [...batch.meshes[0].geometry.index!.array].filter((_, i) => i % 3 === 0);
    assert.deepEqual(firsts, [...firsts].sort((x, y) => x - y), `turned by ${turn}`);
  }
});

test('glass, whose far side shows through, is drawn whole', () => {
  const batch = bakedBatch(thing(), 1, true);
  makeGlass(batch.owned.materials, 0.35);
  batch.setMatrices([at(0, 0, 0)]);
  const [mesh] = batch.meshes;
  const seen = drawn(mesh);
  for (const c of CAMERAS) {
    before(mesh, c);
    assert.equal(drawn(mesh), seen);
  }
});

test('a new order is sent to the graphics card, or it would draw the old one cut as if it were the new one', () => {
  const batch = bakedBatch(thing(), 1, true);
  const [mesh] = batch.meshes;
  const index = mesh.geometry.index!;
  batch.setMatrices([at(0, 0, 0)]);
  const [sent, order] = [index.version, [...index.array]];
  batch.setMatrices([at(1, 2, 0)]);
  assert.equal(index.version, sent, 'only moved along: the same order, nothing to send');
  batch.setMatrices([at(1, 2, 90)]);
  assert.notDeepEqual([...index.array], order);
  assert.ok(index.version > sent, 'the turned one has its new order sent');
});

test('one put down as its own mirror image is drawn whole, and what stands beside it with it', () => {
  const mirrored = at(2, 1, 40).multiply(new THREE.Matrix4().makeScale(-1, 1, 1));
  for (const where of [[mirrored], [at(0, 0, 0), mirrored]]) {
    const mesh = batchOf(...where);
    const all = mesh.geometry.drawRange.count;
    for (const c of CAMERAS) {
      before(mesh, c);
      assert.equal(mesh.geometry.drawRange.count, all, `from ${c.position.toArray().map(v => v.toFixed(1))}`);
    }
  }
});

test('what shows both its sides is drawn whole', () => {
  const batch = bakedBatch(thing(), 1, true);
  for (const m of batch.owned.materials) m.side = THREE.DoubleSide;
  batch.setMatrices([at(0, 0, 0)]);
  const [mesh] = batch.meshes;
  const all = drawn(mesh);
  for (const c of CAMERAS) {
    before(mesh, c);
    assert.equal(drawn(mesh), all);
  }
});

test('things turned after they were put down, or moved corner by corner, are never cut by where they were', () => {
  const batch = bakedBatch(thing(), 1, true);
  const [mesh] = batch.meshes;
  for (const turn of [0, 25, 80, 170, 290]) {
    batch.setMatrices([at(0, 0, turn)]);
    for (const c of CAMERAS) complete(mesh, c, `turned to ${turn}`);
  }
  // A chair that rolls has its corners written anew (scene/gearChairs.ts).
  const position = mesh.geometry.getAttribute('position') as THREE.BufferAttribute;
  const from = camera(HOME.clone().multiplyScalar(6));
  for (let step = 1; step <= 6; step++) {
    if (step <= 3) {
      const turn = new THREE.Matrix4().makeRotationY(0.9);
      for (let i = 0; i < position.count; i++) new THREE.Vector3().fromBufferAttribute(position, i).applyMatrix4(turn).toArray(position.array, i * 3);
      position.needsUpdate = true;
    }
    complete(mesh, from, `rolled, picture ${step}`);
  }
  assert.ok(drawn(mesh) < mesh.geometry.index!.count / 3, 'at rest it is cut again');
});

test('what is left out depends on how things stand now, not on how they stood before', () => {
  const same = batchOf(at(0, 0, 25));
  for (const past of [[0], [0, 10], [45, 60], [100, 350, 5]]) {
    const batch = bakedBatch(thing(), 1, true);
    for (const turn of [...past, 25]) batch.setMatrices([at(0, 0, turn)]);
    const [mesh] = batch.meshes;
    for (const c of CAMERAS) {
      before(same, c);
      before(mesh, c);
      assert.equal(drawn(mesh), drawn(same), `turned by ${past} before, from ${c.position.toArray().map(v => v.toFixed(1))}`);
    }
    assert.deepEqual([...mesh.geometry.index!.array], [...same.geometry.index!.array]);
  }
});

test('a plant of its own sways without a triangle more or less from one picture to the next, a cupboard is cut', () => {
  const model = new THREE.Group().add(new THREE.Mesh(thing(), new THREE.MeshStandardMaterial()));
  const counts = (name: string) => {
    const batch = modelBatch(model, new THREE.Vector3(), 2, true, name);
    const [mesh] = batch.meshes;
    return new Set(Array.from({ length: 60 }, (_, i) => {
      batch.setMatrices([at(0, 0, 30), at(2, 1, 75)].map((m, k) => leaning(m, i / 5, k * 1.9)));
      if (mesh.onBeforeRender !== THREE.Mesh.prototype.onBeforeRender) before(mesh, CAMERAS[100]);
      return drawn(mesh);
    }));
  };
  const plant = counts(FURNITURE_MODELS.pottedPlant);
  assert.equal(plant.size, 1);
  assert.ok(Math.max(...counts(FURNITURE_MODELS.desk)) < Math.max(...plant), 'what is no plant is cut');
});

test('a plant that sways in a quarter of the room is drawn whole, what stands beside it is cut', () => {
  const geometry = thing();
  geometry.setIndex(Array.from({ length: geometry.getAttribute('position').count }, (_, i) => i));
  const mesh = new THREE.InstancedMesh(geometry, new THREE.MeshStandardMaterial(), 1);
  mesh.setMatrixAt(0, at(0, 0, 0));
  // The first 36 corners are the box, the ball is the plant.
  const [boxCorners, all] = [36, geometry.index!.count];
  const sways = (i: number) => geometry.index!.getX(i) >= boxCorners;
  const facing = new Facing(mesh, [{ start: 0, count: all }], [{ start: boxCorners, count: all - boxCorners }]);
  facing.arrange();
  for (const c of CAMERAS) {
    facing.cut(0, c);
    const { start, count } = geometry.drawRange;
    for (let i = 0; i < all; i++) assert.ok(!sways(i) || (i >= start && i < start + count), 'a leaf is missing');
  }
  facing.cut(0, camera(HOME.clone().multiplyScalar(20)));
  assert.ok(geometry.drawRange.count < all, 'the box is cut');
});
