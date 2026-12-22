import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { clone as cloneSkinned } from 'three/examples/jsm/utils/SkeletonUtils.js';
import * as assets from '../../../../scripts/assets-notices.mjs';
import { APPEARANCE_REGISTRY, type AppearanceEntry } from '../../src/office3d/logic/appearance.ts';
import { ACCESSORY_MODELS } from '../../src/office3d/logic/furniture.ts';
import { SEAT_Y } from '../../src/office3d/logic/layout.ts';
import { CHARACTER_MODELS } from '../../src/office3d/logic/profile.ts';
import { handParts, mergeParts, modelPart, wearableParts } from '../../src/office3d/scene/accessoryShapes.ts';
import { accessoryResourceCount, dressPerson, holdInHand, loadAccessoryParts, wearOnHead, type AccessoryParts } from '../../src/office3d/scene/dress.ts';
import { SKULL_Y } from '../../src/office3d/scene/hiddenPieces.ts';
import { DESK_TOP } from '../../src/office3d/scene/instancing.ts';
import { HOLD_TURN, HoldingArm, shareSkeletons } from '../../src/office3d/scene/personMotion.ts';

/** A shipped model; the colour texture is not needed (and Node has no image decoder), so it loads as an empty one. */
function loadModel(modelPath: string) {
  const file = readFileSync(path.join(assets.MODELS_DIR, modelPath.replace(/^\/models\//, '')));
  const loader = new GLTFLoader().register(() => ({ name: 'no-images', loadTexture: () => Promise.resolve(new THREE.Texture()) }));
  return loader.parseAsync(file.buffer.slice(file.byteOffset, file.byteOffset + file.byteLength) as ArrayBuffer, '');
}

const scenes = new Map<string, THREE.Object3D>();
for (const model of CHARACTER_MODELS) scenes.set(model, (await loadModel(model)).scene);
function person(model: string) {
  const root = cloneSkinned(scenes.get(model)!);
  shareSkeletons(root);
  const mesh = (name: string) => root.getObjectByName(name) as THREE.SkinnedMesh;
  return { root, head: mesh('head-mesh'), body: mesh('body-mesh') };
}
const nameOf = (model: string) => model.slice(model.lastIndexOf('/') + 'character-'.length + 1).replace('.glb', '');
const modelOf = (name: string) => CHARACTER_MODELS.find(m => nameOf(m) === name)!;

const loaded: AccessoryParts = {};
for (const model of ACCESSORY_MODELS) {
  (await loadModel(model)).scene.traverse(o => { if ((o as THREE.Mesh).isMesh) loaded[model] = (o as THREE.Mesh).geometry; });
}

const entries = Object.values(APPEARANCE_REGISTRY);
type Worn = Extract<AppearanceEntry, { place: 'head' | 'face' | 'hand' }>;
const worn = entries.filter((e): e is Worn => e.place === 'head' || e.place === 'face' || e.place === 'hand');
function geometryOf(e: Worn): THREE.BufferGeometry {
  if (e.kind === 'accessory-model') return mergeParts([modelPart(e.model, loaded[e.model]!, e.color, e.accent)]);
  return mergeParts(e.place === 'hand' ? handParts(e.shape, e.color, e.accent) : wearableParts(e.shape, e.color, e.accent));
}
const triangles = (g: THREE.BufferGeometry) => (g.index?.count ?? g.getAttribute('position').count) / 3;

test('everything worn or held is at most 300 triangles, coloured per vertex, without a texture, and fits a head or a hand', () => {
  assert.equal(worn.length, 22 + 13 + 8);
  for (const e of worn) {
    const g = geometryOf(e);
    assert.ok(triangles(g) >= 20 && triangles(g) <= 300, `${e.key}: ${triangles(g)} triangles`);
    assert.deepEqual(Object.keys(g.attributes).sort(), ['color', 'normal', 'position'], e.key);
    for (const name of ['position', 'normal', 'color']) {
      for (const v of g.getAttribute(name).array) if (!Number.isFinite(v)) assert.fail(`${e.key}: ${name} is not a number`);
    }
    g.computeBoundingBox();
    const { min, max } = g.boundingBox!;
    if (e.place === 'head') {
      // Never over the mouth, wide enough to go round the head or stand on it, not taller than half a person.
      assert.ok(min.y > -0.12 && max.y > 0.14 && max.y < 0.45, `${e.key}: ${min.y}..${max.y}`);
      assert.ok(max.x < 0.33 && min.x > -0.33 && max.z < 0.36 && min.z > -0.33, e.key);
    } else if (e.place === 'face') {
      assert.ok(max.z > 0.163, `${e.key} is in front of the face`);
      assert.ok(max.y < 0.06, `${e.key} stays below the hair`);
    } else {
      assert.ok(min.y > -0.1 && Math.abs(max.x) < 0.14, e.key);
    }
  }
});

test('the two models of the character pack are coloured by their parts: dark lenses in a darker frame, a mask with straps and hose', () => {
  const colours = (key: string) => {
    const e = worn.find(w => w.key === key)!;
    const c = geometryOf(e).getAttribute('color');
    return new Set(Array.from({ length: c.count }, (_, i) => new THREE.Color().fromBufferAttribute(c, i).getHexString()));
  };
  assert.deepEqual([...colours('face.sunglasses.black')].sort(), ['22252c', '3c4a63']);
  assert.equal(colours('face.breathing-mask.mint').size, 3);
});

/** Bounding box of the triangles a mesh draws, at bind pose. */
function drawnBox(mesh: THREE.SkinnedMesh): THREE.Box3 {
  const box = new THREE.Box3();
  const { position } = mesh.geometry.attributes;
  const index = mesh.geometry.index!;
  for (let i = 0; i < index.count; i++) box.expandByPoint(new THREE.Vector3().fromBufferAttribute(position, index.getX(i)));
  return box;
}
const drawn = (mesh: THREE.SkinnedMesh) => mesh.geometry.index!.count / 3;

test('a hat hides the hair above its rim on every character, buns and the police cap included, and keeps the face', () => {
  for (const model of CHARACTER_MODELS) {
    const { root, head } = person(model);
    const before = drawnBox(head);
    const full = head.geometry;
    const hats = entries.filter(e => e.kind === 'procedural' && e.place === 'head' && ['cap', 'beanie', 'bucket-hat', 'beret', 'chef-hat', 'santa-hat', 'pumpkin-hat', 'crown'].includes(e.shape));
    assert.equal(hats.length, 14);
    for (const hat of hats) {
      const off = wearOnHead(root, hat.key, null)!;
      const after = drawnBox(head);
      assert.ok(after.max.y <= 0.6 + 1e-6, `${hat.key} on ${nameOf(model)}: hair up to ${after.max.y}`);
      assert.equal(after.min.y, before.min.y, 'chin or beard as before');
      // The mouth (8 triangles) and both eyes (6 each) lie just in front of the skin and are never touched.
      const { position } = head.geometry.attributes;
      const index = head.geometry.index!;
      for (let k = 0; k < index.count; k++) {
        const [x, y, z] = [position.getX(index.getX(k)), position.getY(index.getX(k)), position.getZ(index.getX(k))];
        // Hair just under the rim lies against the skull: no fringe, bun or pigtail stands out of the hat.
        if (y > 0.51) assert.ok(Math.abs(x) < 0.175 && Math.abs(z) < 0.175, `${hat.key} on ${nameOf(model)}: ${x}, ${y}, ${z}`);
      }
      let face = 0;
      for (let t = 0; t < index.count; t += 3) {
        const at = [0, 1, 2].map(k => index.getX(t + k));
        if (at.every(i => Math.abs(position.getZ(i) - 0.16) < 0.002 && position.getY(i) > 0.4 && position.getY(i) < 0.515 && Math.abs(position.getX(i)) < 0.12)) face++;
      }
      assert.ok(face >= 20, `${hat.key} on ${nameOf(model)}: ${face} triangles of the face`);
      off();
      assert.equal(head.geometry, full);
    }
  }
});

test('hair bands and headphones take off the police cap and the hair band but leave the hair, glasses replace built-in ones, masks hide the beard', () => {
  const left = (name: string, look: [head: string | null, face: string | null]) => {
    const { root, head } = person(modelOf(name));
    const all = drawn(head);
    const off = wearOnHead(root, ...look)!;
    const hidden = all - drawn(head);
    off();
    return hidden;
  };
  const band: [string, null] = ['head.headphones.black', null];
  // Police cap 28 + 16 + 10, hair band 14; everybody else keeps everything, the buns and pigtails too.
  assert.deepEqual(CHARACTER_MODELS.map(m => [nameOf(m), left(nameOf(m), band)]).filter(([, n]) => n !== 0).sort(), [['female-b', 14], ['female-c', 14], ['male-c', 54]]);
  const glasses: [null, string] = [null, 'face.glasses.round'];
  // His own glasses: two lenses of 9, two arms of 14, the bridge of 6.
  assert.deepEqual(CHARACTER_MODELS.map(m => [nameOf(m), left(nameOf(m), glasses)]).filter(([, n]) => n !== 0), [['male-a', 52]]);
  const mask: [null, string] = [null, 'face.mask.blue'];
  // Beard 50 + 14 and moustache 28; the other moustache is 24.
  assert.deepEqual(CHARACTER_MODELS.map(m => [nameOf(m), left(nameOf(m), mask)]).filter(([, n]) => n !== 0).sort(), [['male-b', 92], ['male-c', 24]]);
  assert.equal(left('male-a', [null, 'face.blush.pink']), 0, 'a blush hides nothing');
});

test('what is worn sits on the head: the head frame follows the head bone through a nod', () => {
  for (const model of CHARACTER_MODELS) {
    const { root, head } = person(model);
    const off = wearOnHead(root, 'head.party-hat.yellow', null)!;
    const hat = root.getObjectByName('ao-wearable') as THREE.Mesh;
    assert.equal(hat.castShadow, false);
    root.updateMatrixWorld(true);
    const middle = new THREE.Vector3().setFromMatrixPosition(hat.matrixWorld);
    assert.ok(middle.distanceTo(new THREE.Vector3(0, SKULL_Y, 0)) < 1e-4, `${nameOf(model)}: ${middle.toArray()}`);
    const bone = head.skeleton.bones.find(b => b.name === 'head')!;
    bone.rotateX(0.4);
    root.updateMatrixWorld(true);
    assert.ok(new THREE.Vector3().setFromMatrixPosition(hat.matrixWorld).z > 0.04, 'nods forward with the head');
    off();
    assert.equal(root.getObjectByName('ao-wearable'), undefined);
  }
});

const HAND_KEYS = entries.filter(e => e.place === 'hand').map(e => e.key);

test('a held thing is upright in front of the chest with the arm in HOLD_TURN, and stands on the desk top when put down', () => {
  for (const model of CHARACTER_MODELS) {
    for (const key of HAND_KEYS) {
      const { root, body } = person(model);
      const owner = new THREE.Group().add(root);
      const arm = body.skeleton.bones.find(b => b.name === 'arm-right')!;
      const holding = holdInHand(root, model, key)!;
      const mesh = holding.item.mesh;
      new HoldingArm(arm).apply();
      owner.updateMatrixWorld(true);
      const [at, turn] = [new THREE.Vector3(), new THREE.Quaternion()];
      mesh.matrixWorld.decompose(at, turn, new THREE.Vector3());
      assert.ok(new THREE.Vector3(0, 1, 0).applyQuaternion(turn).y > 0.999, `${key}: upright`);
      assert.ok(at.z > 0.2 && at.z < 0.35 && at.x < -0.1 && at.x > -0.3 && at.y > 0.2 && at.y < 0.32, `${key} on ${nameOf(model)}: ${at.toArray()}`);

      holding.item.place(owner);
      assert.equal(mesh.parent, owner);
      owner.updateMatrixWorld(true);
      const box = new THREE.Box3().setFromObject(mesh, true);
      assert.ok(Math.abs(box.min.y - (DESK_TOP - SEAT_Y)) < 0.004, `${key}: stands at ${box.min.y}`);
      // Right of the mouse (0.22), on the desk (0.365 to each side), in front of what stands at the back (0.62).
      if (!key.startsWith('hand.balloon')) assert.ok(box.min.x > 0.23 && box.max.x < 0.385 && box.min.z > 0.36 && box.max.z < 0.6, `${key}: ${JSON.stringify(box)}`);
      holding.item.place(null);
      assert.equal(mesh.parent, arm);
      holding.undo();
      assert.equal(mesh.parent, null);
    }
  }
});

test('holding something takes the crutch off that arm only, and the clip gets its arm back every frame', () => {
  for (const model of CHARACTER_MODELS) {
    const { root, body } = person(model);
    const [full, all] = [body.geometry, drawn(body)];
    const before = drawnBox(body);
    const holding = holdInHand(root, model, 'hand.mug.coffee')!;
    const after = drawnBox(body);
    assert.equal(all - drawn(body), nameOf(model) === 'female-a' ? 66 : 0, nameOf(model));
    assert.ok(after.min.x > -0.4, 'the right hand is the end of the right arm');
    assert.equal(after.max.x, before.max.x, 'the left side is untouched');
    holding.undo();
    assert.equal(body.geometry, full);

    const arm = body.skeleton.bones.find(b => b.name === 'arm-right')!;
    const clip = arm.quaternion.clone();
    const still = new HoldingArm(arm);
    still.apply();
    still.apply();
    assert.ok(arm.quaternion.angleTo(HOLD_TURN) < 1e-6);
    still.reset();
    assert.ok(arm.quaternion.angleTo(clip) < 1e-6);
  }
});

test('people share one material and one geometry per look, the models stay as loaded, and nothing is left when the last one undresses', async () => {
  assert.deepEqual(accessoryResourceCount(), { geometries: 0, materials: 0 });
  const model = modelOf('male-c');
  const source = scenes.get(model)!.getObjectByName('head-mesh') as THREE.SkinnedMesh;
  const [sourceIndex, sourcePositions] = [source.geometry.index!.array.slice(), source.geometry.getAttribute('position').array.slice()];
  const look = { top: 'top.shirt.red', bottom: 'bottom.pants.navy', head: 'head.santa-hat.red', face: 'face.sunglasses.black' };
  const parts = await loadAccessoryParts(look, { load: async p => ({ gltf: { scene: new THREE.Group().add(new THREE.Mesh(loaded[p as (typeof ACCESSORY_MODELS)[number]])) } }) as never });
  assert.deepEqual(Object.keys(parts), ['/models/characters/aid-sunglasses.glb']);
  const people = [person(model), person(model), person(modelOf('male-a'))];
  const undo = people.flatMap(p => {
    const held = holdInHand(p.root, model, 'hand.mug.coffee')!;
    return [dressPerson(p.root, model, look, parts), held.undo];
  });
  // One hat with glasses, one mug, and a trimmed head for each of the two models.
  assert.deepEqual(accessoryResourceCount(), { geometries: 4, materials: 1 });
  assert.equal(people[0].head.geometry, people[1].head.geometry);
  assert.notEqual(people[0].head.geometry, people[2].head.geometry);
  let disposed = 0;
  people[0].head.geometry.addEventListener('dispose', () => disposed++);
  undo.slice(0, 2).forEach(u => u());
  assert.equal(disposed, 0, 'still worn by the second person');
  undo.slice(2).forEach(u => u());
  assert.equal(disposed, 1);
  assert.deepEqual(accessoryResourceCount(), { geometries: 0, materials: 0 });
  assert.deepEqual(source.geometry.index!.array, sourceIndex);
  assert.deepEqual(source.geometry.getAttribute('position').array, sourcePositions);
});

test('a model that is not loaded, or an unknown key, is simply not worn', async () => {
  const { root } = person(modelOf('male-d'));
  assert.equal(wearOnHead(root, null, 'face.sunglasses.black'), null);
  assert.equal(wearOnHead(root, 'head.halo.gold', null), null);
  assert.equal(holdInHand(root, modelOf('male-d'), 'desk.duck.yellow'), null);
  assert.deepEqual(await loadAccessoryParts({ face: 'face.sunglasses.black' }, { load: () => Promise.reject(new Error('offline')) }), {});
  let asked = 0;
  assert.deepEqual(await loadAccessoryParts({ face: 'face.glasses.round' }, { load: () => { asked++; return Promise.reject(new Error('no')); } }), {});
  assert.equal(asked, 0, 'things drawn by code load nothing');
  assert.deepEqual(accessoryResourceCount(), { geometries: 0, materials: 0 });
});
