// Who sits on a chair of their own wears any hat without it going into the back of the chair (scene/gearShapes.ts).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { clone as cloneSkinned } from 'three/examples/jsm/utils/SkeletonUtils.js';
import * as assets from '../../../../scripts/assets-notices.mjs';
import { APPEARANCE_REGISTRY } from '../../src/office3d/logic/appearance.ts';
import type { GearShape } from '../../src/office3d/logic/gear.ts';
import { SEAT_Y } from '../../src/office3d/logic/layout.ts';
import { CHARACTER_MODELS } from '../../src/office3d/logic/profile.ts';
import { wearOnHead } from '../../src/office3d/scene/dress.ts';
import { gearGeometry } from '../../src/office3d/scene/gearShapes.ts';
import { CLIPS, WORK_LEAN, shareSkeletons } from '../../src/office3d/scene/personMotion.ts';

const SEAT = SEAT_Y + 0.09;
const HIGH: GearShape[] = ['chair-ergonomic', 'chair-gaming'];
const CHAIRS: GearShape[] = ['chair-cushion', 'chair-modern', ...HIGH];
type Triangle = [THREE.Vector3, THREE.Vector3, THREE.Vector3];

function trianglesOf(g: THREE.BufferGeometry, m = new THREE.Matrix4()): Triangle[] {
  const at = g.getAttribute('position');
  const v = (i: number) => new THREE.Vector3().fromBufferAttribute(at, g.index ? g.index.getX(i) : i).applyMatrix4(m);
  return Array.from({ length: (g.index?.count ?? at.count) / 3 }, (_, t): Triangle => [v(t * 3), v(t * 3 + 1), v(t * 3 + 2)]);
}

/** The back of a chair, as a box: all that stands behind the person and higher than the arm rests. */
function backOf(shape: GearShape): THREE.Box3 {
  const box = new THREE.Box3();
  for (const t of trianglesOf(gearGeometry(shape))) if (t.every(p => p.z < -0.12) && t.some(p => p.y > SEAT + 0.15)) box.expandByPoint(t[0]).expandByPoint(t[1]).expandByPoint(t[2]);
  assert.ok(!box.isEmpty(), shape);
  return box;
}

/**
 * A straw hat with the widest brim there is, in the frame of a head: 0.318 to either side, 0.31 in front, 0.245 behind
 * where it turns up by 0.034, all of it tipped back by 0.2 and lifted by 0.042; the crown within it.
 */
function strawHat(): THREE.BufferGeometry {
  const n = 24;
  const ring = (rx: number, front: number, behind: number, y: number, up: number) => Array.from({ length: n }, (_, i) => {
    const a = (i / n) * Math.PI * 2;
    const k = 1 / Math.pow(Math.sin(a) ** 4 + Math.cos(a) ** 4, 1 / 4);
    const [x, z] = [Math.sin(a) * k, Math.cos(a) * k];
    return new THREE.Vector3(x * rx, y + up * Math.max(0, -z) ** 2, 0.01 + z * (z > 0 ? front : behind));
  });
  const rings = [ring(0.318, 0.31, 0.245, 0.04, 0.034), ring(0.186, 0.2, 0.2, 0.056, 0), ring(0.167, 0.179, 0.179, 0.185, 0)];
  const out: number[] = [];
  for (let r = 0; r + 1 < rings.length; r++) for (let i = 0; i < n; i++) {
    const [a, b, c, d] = [rings[r][i], rings[r][(i + 1) % n], rings[r + 1][(i + 1) % n], rings[r + 1][i]];
    for (const p of [a, b, c, a, c, d]) out.push(p.x, p.y, p.z);
  }
  const g = new THREE.BufferGeometry().setAttribute('position', new THREE.Float32BufferAttribute(out, 3));
  return g.applyMatrix4(new THREE.Matrix4().makeRotationX(-0.2).setPosition(0, 0.042, 0));
}

const people = await Promise.all(CHARACTER_MODELS.map(async model => {
  const file = readFileSync(path.join(assets.MODELS_DIR, model.replace(/^\/models\//, '')));
  const loader = new GLTFLoader().register(() => ({ name: 'no-images', loadTexture: () => Promise.resolve(new THREE.Texture()) }));
  const { scene, animations } = await loader.parseAsync(file.buffer.slice(file.byteOffset, file.byteOffset + file.byteLength) as ArrayBuffer, '');
  return { model, scene, sit: animations.find(a => a.name === CLIPS.sit)! };
}));

/** Every triangle of a hat in the frame of the chair, on every character, sitting upright and leaning to the desk. */
function* wornSitting(key: string, detail: 'near' | 'far', other?: THREE.BufferGeometry): Generator<{ who: string; hat: Triangle[] }> {
  for (const { model, scene, sit } of people) {
    const root = cloneSkinned(scene);
    shareSkeletons(root);
    // Placed as in the room (scene/modelCache.ts): the middle of the model on the seat.
    const box = new THREE.Box3().setFromObject(root);
    const middle = box.getCenter(new THREE.Vector3());
    root.position.set(-middle.x, -box.min.y, -middle.z);
    const holder = new THREE.Group().add(root);
    holder.position.y = SEAT_Y;
    const off = wearOnHead(root, key, null, {}, { model, detail })!;
    const hat = root.getObjectByName('ao-wearable') as THREE.Mesh;
    const mixer = new THREE.AnimationMixer(root);
    mixer.clipAction(sit).play();
    mixer.setTime(0);
    for (const lean of [0, WORK_LEAN / 2, WORK_LEAN]) {
      holder.rotation.x = lean;
      holder.updateMatrixWorld(true);
      yield { who: `${model} leaning ${lean}`, hat: trianglesOf(other ?? hat.geometry, hat.matrixWorld) };
    }
    off();
  }
}
const through = (box: THREE.Box3, hat: Triangle[]) => hat.filter(t => box.intersectsTriangle(new THREE.Triangle(...t))).length;

const HATS = Object.values(APPEARANCE_REGISTRY).filter(e => e.place === 'head' && e.kind === 'procedural').map(e => e.key);

test('a straw hat with a wide brim stays clear of the back of every chair, of the two high ones by 2 cm', () => {
  const straw = strawHat();
  straw.computeBoundingBox();
  const size = straw.boundingBox!.getSize(new THREE.Vector3());
  assert.ok(size.x > 0.63 && size.z > 0.53, `${size.x} x ${size.z}`);
  const backs = CHAIRS.map(shape => ({ shape, box: backOf(shape) }));
  for (const b of backs) if (HIGH.includes(b.shape)) b.box.max.y += 0.02;
  let seen = 0;
  let behind = 0;
  for (const { who, hat } of wornSitting(HATS[0], 'near', straw)) {
    seen++;
    behind = Math.min(behind, ...hat.flat().map(p => p.z));
    for (const b of backs) assert.equal(through(b.box, hat), 0, `${b.shape}: the brim is in its back, ${who}`);
  }
  assert.equal(seen, people.length * 3);
  // On those who sit furthest back the brim reaches over the back: a hat that ends before it would be no proof.
  assert.ok(behind < -0.28, `${behind}`);
});

test('no hat, cap or headphones of the shop goes into the back of the ergonomic or the gaming chair', () => {
  const backs = HIGH.map(shape => ({ shape, box: backOf(shape) }));
  assert.ok(HATS.length >= 10);
  for (const key of HATS) for (const detail of ['near', 'far'] as const) for (const { who, hat } of wornSitting(key, detail)) {
    for (const b of backs) assert.equal(through(b.box, hat), 0, `${b.shape}: ${key} (${detail}), ${who}`);
  }
});

test('the two chairs still have a back, arm rests at the height of the elbows and nothing further behind or below', () => {
  const most = { 'chair-ergonomic': 452, 'chair-gaming': 477 } as Record<GearShape, number>;
  for (const shape of HIGH) {
    const g = gearGeometry(shape);
    assert.ok(g.getAttribute('position').count / 3 <= most[shape], `${shape}: triangles`);
    g.computeBoundingBox();
    const { min, max } = g.boundingBox!;
    const back = backOf(shape);
    assert.ok(back.max.y >= SEAT + 0.27, `${shape}: a back as high as the shoulders, ${back.max.y - SEAT}`);
    // The upright faces the person as before, and the chair takes no more of the way behind it nor of the room below the desk.
    assert.ok(back.max.z > -0.21 && back.max.z < -0.16, `${shape}: ${back.max.z}`);
    assert.ok(min.z > -0.29 && max.z < 0.16, `${shape}: ${min.z} .. ${max.z}`);
    const arms = trianglesOf(g).flat().filter(p => Math.abs(p.x) > 0.17 && p.z > -0.1 && p.y > SEAT + 0.06);
    const top = Math.max(...arms.map(p => p.y)) - SEAT;
    assert.ok(top > 0.125 && top < 0.15, `${shape}: arm rests at ${top}`);
  }
});
