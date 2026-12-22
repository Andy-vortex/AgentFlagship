// The position badge on the chest (scene/chestBadge.ts), on the real character models.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { clone as cloneSkinned } from 'three/examples/jsm/utils/SkeletonUtils.js';
import * as assets from '../../../../scripts/assets-notices.mjs';
import { CHARACTER_MODELS } from '../../src/office3d/logic/profile.ts';
import { GLOW_ATTRIBUTE, screenMaterial } from '../../src/office3d/scene/instancing.ts';
import { BadgeMesh, CARD, PIECES_PER_BADGE, badgeGeometry, chestOf, type Chest } from '../../src/office3d/scene/chestBadge.ts';

async function loadModel(modelPath: string) {
  const file = readFileSync(path.join(assets.MODELS_DIR, modelPath.replace(/^\/models\//, '')));
  const loader = new GLTFLoader().register(() => ({ name: 'no-images', loadTexture: () => Promise.resolve(new THREE.Texture()) }));
  return (await loader.parseAsync(file.buffer.slice(file.byteOffset, file.byteOffset + file.byteLength) as ArrayBuffer, '')).scene;
}
const scenes = await Promise.all(CHARACTER_MODELS.map(async m => ({ model: m, scene: await loadModel(m) })));

const at = new THREE.Vector3();
const scale = new THREE.Vector3();
const turn = new THREE.Quaternion();
function instance(mesh: THREE.InstancedMesh, i: number) {
  const m = new THREE.Matrix4();
  mesh.getMatrixAt(i, m);
  m.decompose(at, turn, scale);
  return { x: at.x, y: at.y, z: at.z, front: at.z + scale.z / 2, turn: turn.clone() };
}

test('on every character the card lies on the clothes: in front of them everywhere behind it, and not floating', () => {
  for (const { model, scene } of scenes) {
    const root = cloneSkinned(scene);
    root.updateMatrixWorld(true);
    const mesh = new BadgeMesh({ chests: new Map([['a', chestOf(root)!]]), isNear: () => true }, 1);
    mesh.setWearers(new Map([['a', '#e0494d']]));
    mesh.updateMatrixWorld();
    const card = instance(mesh, 0);
    const body = root.getObjectByName('body-mesh') as THREE.SkinnedMesh;
    const plain = new THREE.Mesh(body.geometry, new THREE.MeshBasicMaterial({ side: THREE.DoubleSide }));
    const ray = new THREE.Raycaster();
    let front = -Infinity;
    for (let i = 0; i <= 4; i++) {
      for (let j = 0; j <= 4; j++) {
        ray.set(new THREE.Vector3(CARD.x + CARD.width * (i / 4 - 0.5), CARD.y + CARD.height * (j / 4 - 0.5), 1), new THREE.Vector3(0, 0, -1));
        front = Math.max(front, ray.intersectObject(plain)[0]?.point.z ?? -Infinity);
      }
    }
    assert.ok(card.front > front, `${model}: the card's face ${card.front} is in front of the clothes ${front}`);
    assert.ok(card.front - front < 0.03, `${model}: the card hangs ${card.front - front} in front`);
    mesh.free();
  }
});

test('the badge follows the chest in the same frame, through the person\'s own turn and the pose', () => {
  const root = cloneSkinned(scenes[0].scene);
  const person = new THREE.Group();
  person.add(root);
  const chests = new Map<string, Chest>([['a', chestOf(root)!]]);
  const mesh = new BadgeMesh({ chests, isNear: () => true }, 1);
  mesh.setWearers(new Map([['a', '#e0494d']]));
  mesh.updateMatrixWorld();
  const before = instance(mesh, 0);
  person.position.set(3, 0, 1);
  person.rotation.y = Math.PI / 2;
  mesh.updateMatrixWorld();
  const after = instance(mesh, 0);
  assert.ok(Math.abs(after.x - (3 + before.z)) < 1e-6 && Math.abs(after.z - (1 - before.x)) < 1e-6, JSON.stringify(after));
  chests.get('a')!.bone.rotation.x += 0.4;
  mesh.updateMatrixWorld();
  assert.ok(instance(mesh, 0).turn.angleTo(after.turn) > 0.39, 'leans with the chest');
});

test('one draw call for everybody, a small one: nothing without a wearer, two boxes from afar, no backs, no shadows', () => {
  const chest = chestOf(cloneSkinned(scenes[0].scene))!;
  const near = new Set(['a']);
  const mesh = new BadgeMesh({ chests: new Map([['a', chest], ['b', chest]]), isNear: id => near.has(id) }, 3);
  mesh.updateMatrixWorld();
  assert.equal(mesh.visible, false);
  mesh.setWearers(new Map([['a', '#e0494d'], ['b', '#3b82e6'], ['not here yet', '#2f9a56']]));
  mesh.updateMatrixWorld();
  assert.deepEqual([mesh.visible, mesh.count], [true, PIECES_PER_BADGE + 2]);
  assert.equal(mesh.castShadow, false);
  assert.equal(badgeGeometry().index!.count / 3, 10);
  const color = new THREE.Color();
  mesh.getColorAt(PIECES_PER_BADGE, color);
  assert.equal(color.getHexString(), '3b82e6', 'the second person\'s own colour');
  near.clear();
  mesh.updateMatrixWorld();
  assert.equal(mesh.count, 4);
  mesh.getColorAt(2, color);
  assert.equal(color.getHexString(), '3b82e6', 'colours move with the instances');
});

test('drawn with the shader program of the desk screens: the program count is at its limit in a full office', () => {
  const mesh = new BadgeMesh({ chests: new Map(), isNear: () => true }, 2);
  const screens = screenMaterial();
  assert.equal(mesh.material.customProgramCacheKey(), screens.customProgramCacheKey());
  assert.equal(String(mesh.material.onBeforeCompile), String(screens.onBeforeCompile));
  assert.deepEqual([mesh.material.vertexColors, mesh.material.flatShading, mesh.material.side], [screens.vertexColors, screens.flatShading, screens.side]);
  const glow = mesh.geometry.getAttribute(GLOW_ATTRIBUTE) as THREE.InstancedBufferAttribute;
  assert.ok(glow.isInstancedBufferAttribute && glow.count === 2 * PIECES_PER_BADGE && glow.getX(0) > 0);
});

test('a model without a chest wears nothing', () => {
  assert.equal(chestOf(new THREE.Group()), null);
  const odd = cloneSkinned(scenes[0].scene);
  for (const bone of (odd.getObjectByName('body-mesh') as THREE.SkinnedMesh).skeleton.bones) bone.name = 'x';
  assert.equal(chestOf(odd), null);
});
