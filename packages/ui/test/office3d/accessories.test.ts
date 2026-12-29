import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { clone as cloneSkinned } from 'three/examples/jsm/utils/SkeletonUtils.js';
import * as assets from '../../../../scripts/assets-notices.mjs';
import { APPEARANCE_REGISTRY, skinToneOf, type AppearanceEntry, type SkinTone } from '../../src/office3d/logic/appearance.ts';
import { contrastRatio, hexToRgb } from '../../src/office3d/logic/contrast.ts';
import { ACCESSORY_MODELS } from '../../src/office3d/logic/furniture.ts';
import { SEAT_Y } from '../../src/office3d/logic/layout.ts';
import { CHARACTER_MODELS } from '../../src/office3d/logic/profile.ts';
import { DEFAULT_POLAR } from '../../src/office3d/logic/cameraControl.ts';
import { EYE_X, EYE_Y, FACE_Z, handParts, mergeParts, modelPart, wearableParts } from '../../src/office3d/scene/accessoryShapes.ts';
import { accessoryResourceCount, dressMounted, dressPerson, holdInHand, keepHeld, loadAccessoryParts, wearOnHead, type AccessoryParts } from '../../src/office3d/scene/dress.ts';
import { farWearableParts } from '../../src/office3d/scene/farShapes.ts';
import { SKULL_Y } from '../../src/office3d/scene/hiddenPieces.ts';
import { DESK_TOP, chairParts } from '../../src/office3d/scene/instancing.ts';
import { CLIPS, HOLD_TURN, HoldingArm, WORK_LEAN, shareSkeletons } from '../../src/office3d/scene/personMotion.ts';

/** A shipped model; the colour texture is not needed (and Node has no image decoder), so it loads as an empty one. */
function loadModel(modelPath: string) {
  const file = readFileSync(path.join(assets.MODELS_DIR, modelPath.replace(/^\/models\//, '')));
  const loader = new GLTFLoader().register(() => ({ name: 'no-images', loadTexture: () => Promise.resolve(new THREE.Texture()) }));
  return loader.parseAsync(file.buffer.slice(file.byteOffset, file.byteOffset + file.byteLength) as ArrayBuffer, '');
}

const scenes = new Map<string, THREE.Object3D>();
const sitting = new Map<string, THREE.AnimationClip>();
for (const model of CHARACTER_MODELS) {
  const { scene, animations } = await loadModel(model);
  scenes.set(model, scene);
  sitting.set(model, animations.find(a => a.name === CLIPS.sit)!);
}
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
  assert.equal(worn.length, 25 + 14 + 16);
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

test('the model of the character pack is coloured by its parts: dark lenses in a darker frame', () => {
  const colours = (key: string) => {
    const e = worn.find(w => w.key === key)!;
    const c = geometryOf(e).getAttribute('color');
    return new Set(Array.from({ length: c.count }, (_, i) => new THREE.Color().fromBufferAttribute(c, i).getHexString()));
  };
  assert.deepEqual([...colours('face.sunglasses.black')].sort(), ['22252c', '3c4a63']);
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
    const hats = entries.filter(e => e.kind === 'procedural' && e.place === 'head' && ['cap', 'beanie', 'bucket-hat', 'beret', 'chef-hat', 'santa-hat', 'pumpkin-hat', 'crown', 'tiger-hat', 'straw-hat'].includes(e.shape));
    assert.equal(hats.length, 16);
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
      // Everything from the eyes down, ears and cheeks included, is where it was: a hat squeezes nobody's face.
      const own = full.getAttribute('position');
      for (let i = 0; i < own.count; i++) {
        if (own.getY(i) <= 0.5) assert.ok(position.getX(i) === own.getX(i) && position.getY(i) === own.getY(i) && position.getZ(i) === own.getZ(i), `${hat.key} on ${nameOf(model)}: corner ${i} at ${own.getX(i)}, ${own.getY(i)}`);
      }
      let face = 0;
      for (let t = 0; t < index.count; t += 3) {
        const at = [0, 1, 2].map(k => index.getX(t + k));
        if (at.every(i => Math.abs(position.getZ(i) - 0.16) < 0.002 && position.getY(i) > 0.4 && position.getY(i) < 0.515 && Math.abs(position.getX(i)) < 0.12)) face++;
      }
      // male-f came with simpler eyes and a mouth that reaches lower: 15 is all this counts of his.
      assert.ok(face >= (nameOf(model) === 'male-f' ? 15 : 20), `${hat.key} on ${nameOf(model)}: ${face} triangles of the face`);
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
  // Police cap 28 + 16 + 10, hair band 14, helmet 58 + 48 + 26, aerial 120 + 16; everybody else keeps everything, the buns and pigtails too.
  assert.deepEqual(CHARACTER_MODELS.map(m => [nameOf(m), left(nameOf(m), band)]).filter(([, n]) => n !== 0).sort(), [['female-b', 14], ['female-c', 14], ['male-c', 54], ['robot', 136], ['worker', 132]]);
  const glasses: [null, string] = [null, 'face.glasses.round'];
  // Their own glasses: two lenses of 9, two arms of 14, the bridge of 6. The eye patch 16 + 7, its band 6 + 6.
  assert.deepEqual(CHARACTER_MODELS.map(m => [nameOf(m), left(nameOf(m), glasses)]).filter(([, n]) => n !== 0), [['male-a', 52], ['male-e', 52], ['male-g', 35]]);
  const mask: [null, string] = [null, 'face.mask.blue'];
  // Beard 50 + 14 and moustache 28; the other moustache is 24; the slate beard is 64 and its moustache 28.
  assert.deepEqual(CHARACTER_MODELS.map(m => [nameOf(m), left(nameOf(m), mask)]).filter(([, n]) => n !== 0).sort(), [['male-b', 92], ['male-c', 24], ['male-g', 92]]);
  assert.equal(left('male-a', [null, 'face.blush.pink']), 0, 'a blush hides nothing');
});

test('from the usual view the eyes, and the star glasses of the same set, look out from under the straw hat', () => {
  const { shape, color, accent } = worn.find(e => e.key.startsWith('head.straw-hat')) as Extract<Worn, { place: 'head' }>;
  const glasses = geometryOf(worn.find(e => e.key === 'face.glasses.star')!);
  const spots = [-1, 1].flatMap(s => [-0.03, 0, 0.03].map(dy => new THREE.Vector3(s * EYE_X, EYE_Y + dy, FACE_Z + 0.002)));
  const at = glasses.getAttribute('position');
  for (let i = 0; i < at.count; i += 3) {
    const p = new THREE.Vector3().fromBufferAttribute(at, i);
    if (p.z > FACE_Z) spots.push(p);
  }
  for (const parts of [wearableParts(shape, color, accent), farWearableParts(shape, color, accent, 'light')]) {
    const hat = new THREE.Mesh(mergeParts(parts), new THREE.MeshBasicMaterial({ side: THREE.DoubleSide }));
    // Whoever faces the front of the room, or half to either side, is seen like this.
    for (const turn of [-0.65, -0.3, 0, 0.3, 0.65]) {
      const towards = new THREE.Vector3().setFromSphericalCoords(1, DEFAULT_POLAR, turn);
      const hidden = spots.filter(p => new THREE.Raycaster(p, towards).intersectObject(hat).length > 0);
      assert.equal(hidden.length, 0, `${hidden.length} of ${spots.length} spots behind the brim, turned by ${turn}`);
    }
  }
});

for (const detail of ['near', 'far'] as const) {
  test(`the ${detail} straw hat stays clear of the back of the chair its owner sits on, and is still a wide hat`, () => {
    const back = chairParts()[1].geometry.clone();
    back.computeBoundingBox();
    // The person's feet are at 0 here. A little more on top: a padded chair has a slightly higher back.
    const chair = back.boundingBox!.clone().translate(new THREE.Vector3(0, -SEAT_Y, 0));
    chair.max.y += 0.02;
    for (const model of CHARACTER_MODELS) {
      const { root } = person(model);
      // Placed as in the room (scene/modelCache.ts): the middle of the model on the seat.
      const box = new THREE.Box3().setFromObject(root);
      const middle = box.getCenter(new THREE.Vector3());
      root.position.set(-middle.x, -box.min.y, -middle.z);
      const holder = new THREE.Group().add(root);
      const off = wearOnHead(root, 'head.straw-hat.natural', null, {}, { model, detail })!;
      const hat = root.getObjectByName('ao-wearable') as THREE.Mesh;
      const mixer = new THREE.AnimationMixer(root);
      mixer.clipAction(sitting.get(model)!).play();
      mixer.setTime(0);
      for (const lean of [0, WORK_LEAN / 2, WORK_LEAN]) {
        holder.rotation.x = lean;
        holder.updateMatrixWorld(true);
        const at = hat.geometry.getAttribute('position');
        const corner = (i: number) => new THREE.Vector3().fromBufferAttribute(at, i).applyMatrix4(hat.matrixWorld);
        let through = 0;
        for (let i = 0; i < at.count; i += 3) if (chair.intersectsTriangle(new THREE.Triangle(corner(i), corner(i + 1), corner(i + 2)))) through++;
        assert.equal(through, 0, `${nameOf(model)} leaning ${lean}: ${through} triangles of the hat in the back of the chair`);
      }
      hat.geometry.computeBoundingBox();
      const size = hat.geometry.boundingBox!.getSize(new THREE.Vector3());
      assert.ok(size.x > 0.6 && size.z > 0.5, `${size.x} x ${size.z}`);
      off();
    }
  });
}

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

test('an unknown key is simply not worn; sunglasses whose file is not there are worn in their simple version', async () => {
  const { root } = person(modelOf('male-d'));
  const simple = () => {
    const mesh = root.getObjectByName('ao-wearable') as THREE.Mesh;
    return [...mesh.geometry.getAttribute('position').array];
  };
  const alone = wearOnHead(root, null, 'face.sunglasses.black', {}, { detail: 'far' })!;
  const want = simple();
  alone();
  const near = wearOnHead(root, null, 'face.sunglasses.black')!;
  assert.deepEqual(simple(), want);
  near();
  assert.equal(wearOnHead(root, 'head.halo.gold', null), null);
  assert.equal(holdInHand(root, modelOf('male-d'), 'desk.duck.yellow'), null);
  assert.deepEqual(await loadAccessoryParts({ face: 'face.sunglasses.black' }, { load: () => Promise.reject(new Error('offline')) }), {});
  let asked = 0;
  assert.deepEqual(await loadAccessoryParts({ face: 'face.glasses.round' }, { load: () => { asked++; return Promise.reject(new Error('no')); } }), {});
  assert.equal(asked, 0, 'things drawn by code load nothing');
  assert.deepEqual(accessoryResourceCount(), { geometries: 0, materials: 0 });
});

test('somebody sitting at a desk has put the thing down; walking or elsewhere it is in the hand, and a gesture keeps the arm', () => {
  const model = modelOf('male-b');
  const { root, body } = person(model);
  const owner = new THREE.Group().add(root);
  const bone = body.skeleton.bones.find(b => b.name === 'arm-right')!;
  const { item, undo } = holdInHand(root, model, 'hand.mug.coffee')!;
  const parentFor = (spot: { kind: 'desk' | 'lounge'; pose: 'sit' | 'stand' }, walking = false, gesturing = false) => {
    const arm = new HoldingArm(bone);
    const clip = bone.quaternion.clone();
    keepHeld(item, arm, owner, spot, { walking, gesturing });
    const raised = bone.quaternion.angleTo(HOLD_TURN) < 1e-6;
    arm.reset();
    assert.ok(bone.quaternion.angleTo(clip) < 1e-6);
    return [item.mesh.parent === owner ? 'desk' : item.mesh.parent === bone ? 'hand' : 'lost', raised];
  };
  assert.deepEqual(parentFor({ kind: 'desk', pose: 'sit' }), ['desk', false]);
  assert.deepEqual(parentFor({ kind: 'desk', pose: 'sit' }, true), ['hand', true]);
  assert.deepEqual(parentFor({ kind: 'desk', pose: 'stand' }), ['hand', true]);
  assert.deepEqual(parentFor({ kind: 'lounge', pose: 'sit' }), ['hand', true]);
  assert.deepEqual(parentFor({ kind: 'lounge', pose: 'sit' }, false, true), ['hand', false]);
  undo();
});

test('when the model of what is worn has loaded the person is dressed anew, not twice; nobody is dressed after leaving', async () => {
  const model = modelOf('female-b');
  const look = { top: 'top.shirt.red', bottom: 'bottom.pants.navy', head: 'head.beanie.red', face: 'face.sunglasses.black' };
  const models = { load: async (p: string) => ({ gltf: { scene: new THREE.Group().add(new THREE.Mesh(loaded[p as (typeof ACCESSORY_MODELS)[number]])) } }) as never };
  const worn = (root: THREE.Object3D) => {
    const out: THREE.Mesh[] = [];
    root.traverse(o => { if (o.name === 'ao-wearable') out.push(o as THREE.Mesh); });
    return out;
  };
  const { root, head } = person(model);
  const full = head.geometry;
  let changes = 0;
  const undo = dressMounted(root, model, look, 'near', models, () => changes++);
  // From the first frame on the simple sunglasses are there.
  const first = worn(root)[0].geometry;
  const other = person(model).root;
  const beanie = wearOnHead(other, look.head, null)!;
  assert.ok(triangles(first) > triangles(worn(other)[0].geometry), 'the sunglasses are there before their file is');
  beanie();
  await new Promise(done => setTimeout(done, 5));
  assert.equal(worn(root).length, 1, 'one set of things on the head');
  assert.notEqual(worn(root)[0].geometry, first, 'now the full sunglasses');
  assert.equal(changes, 2);
  undo();
  assert.equal(worn(root).length, 0);
  assert.equal(head.geometry, full);
  assert.deepEqual(accessoryResourceCount(), { geometries: 0, materials: 0 });
  // Gone before the file is there.
  dressMounted(root, model, look, 'near', models, () => {})();
  await new Promise(done => setTimeout(done, 5));
  assert.equal(worn(root).length, 0);
  assert.deepEqual(accessoryResourceCount(), { geometries: 0, materials: 0 });
});

test('a balloon stands straight up over its owner whatever the arm does, and stays out of the face', () => {
  for (const model of CHARACTER_MODELS) {
    for (const detail of ['near', 'far'] as const) {
      const { root, body } = person(model);
      const owner = new THREE.Group().add(root);
      owner.rotation.y = 0.7;
      const bone = body.skeleton.bones.find(b => b.name === 'arm-right')!;
      const { item, undo } = holdInHand(root, model, 'hand.balloon.red', detail)!;
      const arm = new HoldingArm(bone);
      for (const swing of [0, 0.5, -0.9]) {
        const clip = bone.quaternion.clone();
        bone.rotateY(swing);
        bone.rotateX(swing);
        keepHeld(item, arm, owner, { kind: 'lounge', pose: 'stand' }, { walking: false, gesturing: true });
        owner.updateMatrixWorld(true);
        const up = new THREE.Vector3(0, 1, 0).transformDirection(item.mesh.matrixWorld);
        assert.ok(up.y > 0.9999, `${nameOf(model)} ${detail}: ${up.toArray()}`);
        bone.quaternion.copy(clip);
      }
      // Standing with the arm up: the round part is higher than the eyes (0.47) and beside the head (0.2 wide).
      keepHeld(item, arm, owner, { kind: 'lounge', pose: 'stand' }, { walking: false, gesturing: false });
      owner.updateMatrixWorld(true);
      const toOwner = owner.matrixWorld.clone().invert().multiply(item.mesh.matrixWorld);
      const position = item.mesh.geometry.getAttribute('position');
      const round = new THREE.Box3();
      for (let i = 0; i < position.count; i++) {
        const v = new THREE.Vector3().fromBufferAttribute(position, i);
        if (Math.abs(v.x) > 0.03) round.expandByPoint(v.applyMatrix4(toOwner));
      }
      assert.ok(round.min.y > 0.72, `${nameOf(model)} ${detail}: the round part starts at ${round.min.y}`);
      undo();
    }
  }
});

test('a mask goes round the outside of every face and hair, and its loops end at the ears', () => {
  const mask = mergeParts(wearableParts('face-mask', '#a9d3df', '#ffffff'));
  const at = mask.getAttribute('position');
  for (const model of CHARACTER_MODELS) {
    const { root, head } = person(model);
    const off = wearOnHead(root, null, 'face.mask.blue')!;
    const { position } = head.geometry.attributes;
    const index = head.geometry.index!;
    // How far head and hair stick out at the height of the mask, at its front and at its sides.
    let [front, side] = [0, 0];
    for (let i = 0; i < index.count; i++) {
      const [x, y, z] = [position.getX(index.getX(i)), position.getY(index.getX(i)) - SKULL_Y, position.getZ(index.getX(i))];
      if (y < -0.13 || y > -0.05) continue;
      if (Math.abs(x) < 0.08) front = Math.max(front, z);
      if (z > 0.06 && z < 0.12) side = Math.max(side, Math.abs(x));
    }
    let [maskFront, maskSide, back] = [0, 0, 1];
    for (let i = 0; i < at.count; i++) {
      maskFront = Math.max(maskFront, at.getZ(i));
      if (at.getZ(i) > 0.06 && at.getZ(i) < 0.12) maskSide = Math.max(maskSide, Math.abs(at.getX(i)));
      back = Math.min(back, at.getZ(i));
    }
    assert.ok(maskFront > front && maskSide > side, `${nameOf(model)}: face ${front} and ${side}, mask ${maskFront} and ${maskSide}`);
    assert.ok(back < 0, 'the loops go back to the ears (z -0.04..0.04)');
    off();
  }
});

test('freckles are told from the skin they are on, dark and light', () => {
  const skin: Record<SkinTone, string> = { light: '#e8a878', tan: '#c86a32', dark: '#8f4318' };
  for (const model of CHARACTER_MODELS) {
    const tone = skinToneOf(model);
    const color = mergeParts(wearableParts('freckles', '#a8541f', '#a8541f', tone)).getAttribute('color');
    const freckle = new THREE.Color().fromBufferAttribute(color, 0).getHexString();
    const ratio = contrastRatio(hexToRgb('#' + freckle), hexToRgb(skin[tone]));
    assert.ok(ratio >= 1.8, `${nameOf(model)} (${tone}): ${ratio.toFixed(2)}`);
  }
});
