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
import { BADGE_SHAPES, type BadgeShape } from '../../src/org/badgeShapes.ts';
import { ORG_BADGE_COLOR } from '../../src/org/badges.ts';
import { FIXTURE_ORG_DEMO } from '../../src/org/fixture.ts';
import { officePositionsOf } from '../../src/office3d/logic/positions.ts';
import { BadgeMesh, CARD, MOST_PIECES, badgeGeometry, chestOf, wornBy, type Chest, type Worn } from '../../src/office3d/scene/chestBadge.ts';
import { contrastRatio, hexToRgb } from '../../src/office3d/logic/contrast.ts';
import { PICTURES, pictureOf, type Painted } from '../fixtures/badgePicture.ts';

async function loadModel(modelPath: string) {
  const file = readFileSync(path.join(assets.MODELS_DIR, modelPath.replace(/^\/models\//, '')));
  const loader = new GLTFLoader().register(() => ({ name: 'no-images', loadTexture: () => Promise.resolve(new THREE.Texture()) }));
  return (await loader.parseAsync(file.buffer.slice(file.byteOffset, file.byteOffset + file.byteLength) as ArrayBuffer, '')).scene;
}
const scenes = await Promise.all(CHARACTER_MODELS.map(async m => ({ model: m, scene: await loadModel(m) })));

const RED: Worn = { color: '#e0494d', look: { shape: 'bar', inverse: false } };
const BLUE: Worn = { color: '#3b82e6', look: { shape: 'bars3', inverse: false } };
/** Card, bars, and near by two straps. */
const boxes = (worn: Worn, near: boolean) => 1 + BADGE_SHAPES[worn.look.shape].bars.length + (near ? 2 : 0);

const at = new THREE.Vector3();
const scale = new THREE.Vector3();
const turn = new THREE.Quaternion();
/** `corners` and `front` are of the square as it is drawn; `faces` is how much it faces away from the wearer, who looks along +z. */
function instance(mesh: THREE.InstancedMesh, i: number) {
  const m = new THREE.Matrix4();
  mesh.getMatrixAt(i, m);
  m.decompose(at, turn, scale);
  const { index, attributes: { position } } = mesh.geometry;
  const drawn = Array.from({ length: position.count }, (_, k) => new THREE.Vector3().fromBufferAttribute(position, k).applyMatrix4(m));
  const [a, b, c] = [0, 1, 2].map((k) => drawn[index!.getX(k)]);
  const faces = new THREE.Triangle(a, b, c).getNormal(new THREE.Vector3()).z;
  // A plane's corners go row by row, so the last two change places to go round.
  return { x: at.x, y: at.y, z: at.z, corners: [0, 1, 3, 2].map((k) => drawn[k]), front: Math.max(...drawn.map((v) => v.z)), faces, turn: turn.clone() };
}

test('on every character the card lies on the clothes: in front of them everywhere behind it, and not floating', () => {
  for (const { model, scene } of scenes) {
    const root = cloneSkinned(scene);
    root.updateMatrixWorld(true);
    const mesh = new BadgeMesh({ chests: new Map([['a', chestOf(root)!]]), isNear: () => true }, 1);
    mesh.setWearers(new Map([['a', RED]]));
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
    assert.ok(card.front > front + 0.008, `${model}: the card's face ${card.front} is well in front of the clothes ${front}`);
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
  mesh.setWearers(new Map([['a', RED]]));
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

test('one draw call for everybody, a small one: nothing without a wearer, only the card and its shape from afar, no backs, no shadows', () => {
  const chest = chestOf(cloneSkinned(scenes[0].scene))!;
  const near = new Set(['a']);
  const mesh = new BadgeMesh({ chests: new Map([['a', chest], ['b', chest]]), isNear: id => near.has(id) }, 3);
  mesh.updateMatrixWorld();
  assert.equal(mesh.visible, false);
  mesh.setWearers(new Map([['a', RED], ['b', BLUE], ['not here yet', RED]]));
  mesh.updateMatrixWorld();
  assert.deepEqual([mesh.visible, mesh.count], [true, boxes(RED, true) + boxes(BLUE, false)]);
  assert.equal(mesh.castShadow, false);
  assert.equal(badgeGeometry().index!.count / 3, 2);
  const color = new THREE.Color();
  mesh.getColorAt(boxes(RED, true), color);
  assert.equal(color.getHexString(), '3b82e6', 'the second person\'s own colour');
  near.clear();
  mesh.updateMatrixWorld();
  assert.equal(mesh.count, boxes(RED, false) + boxes(BLUE, false));
  mesh.getColorAt(boxes(RED, false), color);
  assert.equal(color.getHexString(), '3b82e6', 'colours move with the instances');
});

test('every look on the chest is the picture it is on the pages, near by and from afar; the card is larger from afar', () => {
  const chest = chestOf(cloneSkinned(scenes[0].scene))!;
  const color = new THREE.Color();
  const widths: Record<string, number> = {};
  for (const near of [true, false]) for (const inverse of [false, true]) {
    for (const shape of Object.keys(BADGE_SHAPES) as BadgeShape[]) {
      const worn: Worn = { color: '#3b82e6', look: { shape, inverse } };
      const mesh = new BadgeMesh({ chests: new Map([['a', chest]]), isNear: () => near }, 1);
      mesh.setWearers(new Map([['a', worn]]));
      mesh.updateMatrixWorld();
      assert.equal(mesh.count, boxes(worn, near), shape);
      const card = instance(mesh, 0);
      widths[String(near)] = scale.x;
      const square = 0.072 * (scale.x / CARD.width);
      const painted: Painted[] = [];
      const colors: string[] = [];
      for (let i = 0; i <= BADGE_SHAPES[shape].bars.length; i++) {
        const piece = instance(mesh, i);
        assert.ok(piece.faces > 0.99, `${shape}: seen from the front, not only by its wearer`);
        if (i) assert.ok(piece.front > card.front + 0.001, `${shape}: in front of the card, no flicker`);
        mesh.getColorAt(i, color);
        colors.push(color.getHexString());
        painted.push({ points: piece.corners.map((v) => [(v.x - card.x) / square, (v.y - card.y) / square] as const), white: color.getHexString() === 'fbfbf8' });
      }
      assert.deepEqual([...new Set(colors)], inverse ? ['fbfbf8', '3b82e6'] : ['3b82e6', 'fbfbf8'], shape);
      const picture = pictureOf(painted);
      assert.equal(inverse ? picture.replace(/[#.]/g, (c) => (c === '#' ? '.' : '#')) : picture, PICTURES[shape], `${shape}, near: ${near}`);
      if (near) {
        mesh.getColorAt(mesh.count - 1, color);
        assert.equal(color.getHexString(), '3b82e6', 'the lanyard keeps the colour');
      }
      mesh.free();
    }
  }
  assert.ok(widths.false > widths.true * 1.2, JSON.stringify(widths));
});

test('the shape on the chest stands out from its card by brightness, 3:1, in every colour', () => {
  for (const [badge, color] of Object.entries(ORG_BADGE_COLOR)) {
    const ratio = contrastRatio(hexToRgb('#fbfbf8'), hexToRgb(color));
    assert.ok(ratio >= 3, `${badge}: ${ratio.toFixed(2)}`);
  }
});

test('everyone wears the badge of their own position: its colour and its shape', () => {
  const { positions } = officePositionsOf(FIXTURE_ORG_DEMO.members);
  const worn = wornBy([{ id: 'claude' }, { id: 'codex' }, { id: 'nobody' }], positions);
  assert.deepEqual([...worn], [['claude', { color: '#9b62e0', look: { shape: 'diamond', inverse: false } }], ['codex', { color: '#14938a', look: { shape: 'bars2', inverse: false } }]]);
  assert.match(readFileSync(new URL('../../src/office3d/scene/ChestBadges.tsx', import.meta.url), 'utf8'), /wornBy\(people, positions\)[\s\S]*setWearers\(wearers\)/);
});

test('drawn with the shader program of the desk screens: the program count is at its limit in a full office', () => {
  const mesh = new BadgeMesh({ chests: new Map(), isNear: () => true }, 2);
  const screens = screenMaterial();
  assert.equal(mesh.material.customProgramCacheKey(), screens.customProgramCacheKey());
  assert.equal(String(mesh.material.onBeforeCompile), String(screens.onBeforeCompile));
  assert.deepEqual([mesh.material.vertexColors, mesh.material.flatShading, mesh.material.side], [screens.vertexColors, screens.flatShading, screens.side]);
  const glow = mesh.geometry.getAttribute(GLOW_ATTRIBUTE) as THREE.InstancedBufferAttribute;
  assert.ok(glow.isInstancedBufferAttribute && glow.count === 2 * MOST_PIECES && glow.getX(0) > 0);
});

test('a model without a chest wears nothing', () => {
  assert.equal(chestOf(new THREE.Group()), null);
  const odd = cloneSkinned(scenes[0].scene);
  for (const bone of (odd.getObjectByName('body-mesh') as THREE.SkinnedMesh).skeleton.bones) bone.name = 'x';
  assert.equal(chestOf(odd), null);
});
