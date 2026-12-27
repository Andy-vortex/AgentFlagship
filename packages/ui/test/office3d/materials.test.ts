// The office's materials come from one place (scene/materials.ts), so things that look alike share a shader program.
// The first test looks for materials made anywhere else; the others draw one of everything with the real three.js
// renderer into a WebGL context that only takes notes, and count the programs it makes.
// The other way round, from what is drawn back to where it was made: materialTable.test.ts.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import { setFlagsFromString } from 'node:v8';
import { runInNewContext } from 'node:vm';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import * as THREE from 'three';
import { screenBatch, partsBatch, glassParts, bakedBatch, type InstanceBatch, type Part } from '../../src/office3d/scene/instancing.ts';
import { badgeGeometry } from '../../src/office3d/scene/chestBadge.ts';
import { GLOW_ATTRIBUTE } from '../../src/office3d/scene/materials.ts';
import * as M from '../../src/office3d/scene/materials.ts';
import { notingContext } from './notingContext.ts';

const office3d = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../src/office3d');

/** Where a material is made or its shader patched outside scene/materials.ts, how often, and why that may be. */
const ELSEWHERE: Readonly<Record<string, { times: number; why: string }>> = {
  'scene/palette.ts onBeforeCompile': { times: 1, why: 'the clothes painted on a copy of the character\'s own material; one program for everybody, by its key' },
  'scene/decorParts.ts new ShaderMaterial': { times: 1, why: 'rain and snow are points with a shader written for them; nothing else could share it' },
  'scene/chestBadge.ts new MeshBasicMaterial': { times: 1, why: 'only for a ray to hit both sides of the clothes; never drawn, so never compiled' },
};

/** Every place in a source file that makes a material or patches a shader, comments left out. */
function madeIn(source: string): string[] {
  const code = source.replace(/\/\*[\s\S]*?\*\//g, '').replace(/^\s*\/\/.*$/gm, '');
  return [
    ...[...code.matchAll(/\bnew\s+(?:\w+\.)?(\w*Material)\b/g)].map(m => 'new ' + m[1]),
    ...[...code.matchAll(/<(\w+Material)\b/g)].map(m => `<${m[1]}>`),
    ...[...code.matchAll(/\bonBeforeCompile\b/g)].map(() => 'onBeforeCompile'),
  ];
}

test('materials are made in scene/materials.ts and nowhere else, but for the ones listed here with their reason', () => {
  const found = new Map<string, number>();
  for (const file of readdirSync(office3d, { recursive: true, encoding: 'utf8' }).map(f => f.replaceAll('\\', '/')).sort()) {
    if (!/\.tsx?$/.test(file) || file === 'scene/materials.ts') continue;
    for (const what of madeIn(readFileSync(path.join(office3d, file), 'utf8'))) found.set(`${file} ${what}`, (found.get(`${file} ${what}`) ?? 0) + 1);
  }
  assert.deepEqual(Object.fromEntries(found), Object.fromEntries(Object.entries(ELSEWHERE).map(([k, v]) => [k, v.times])));
  // The search itself finds the ways there are to write one.
  assert.deepEqual(madeIn('new THREE.MeshStandardMaterial({}); new SpriteMaterial(); <meshBasicMaterial map={x} />; m.onBeforeCompile = f; // new THREE.X\n/* new PointsMaterial() */'),
    ['new MeshStandardMaterial', 'new SpriteMaterial', '<meshBasicMaterial>', 'onBeforeCompile']);
});

test('nobody turns a switch of a finished material that makes it another program', () => {
  const switched = /(?<!shadow)\.(?:map|emissiveMap|flatShading|vertexColors|transparent|side|blending|alphaTest|onBeforeCompile)\s*=(?!=)/;
  assert.ok(switched.test('m.transparent = true;') && !switched.test('light.shadow.map = null;') && !switched.test('if (m.map === x)'));
  for (const file of readdirSync(office3d, { recursive: true, encoding: 'utf8' }).map(f => f.replaceAll('\\', '/'))) {
    if (!/\.tsx?$/.test(file) || file === 'scene/materials.ts' || file === 'scene/palette.ts') continue;
    readFileSync(path.join(office3d, file), 'utf8').split('\n').forEach((line, i) => assert.ok(!switched.test(line), `${file}:${i + 1} ${line.trim()}`));
  }
});

const picture = () => new THREE.DataTexture(new Uint8Array(4), 1, 1);
const plane = () => new THREE.PlaneGeometry(1, 1);
const box = (more: Partial<Part> = {}): Part => ({ geometry: new THREE.BoxGeometry(), color: '#ffffff', roughness: 0.9, cast: true, receive: true, ...more });
const placed = <B extends InstanceBatch>(batch: B): THREE.Object3D => {
  batch.setMatrices([new THREE.Matrix4()]);
  return batch.object;
};
const drawnAs = <T extends THREE.Object3D>(mesh: T, more: Partial<THREE.Mesh> = {}): T => Object.assign(mesh, more);

/** One of each thing of a kind, the way the scene makes them. */
const KINDS: Readonly<Record<string, () => THREE.Object3D[]>> = {
  lit: () => [
    placed(partsBatch([box()], 1)),
    placed(partsBatch([box({ emissive: '#ffcc88', emissiveIntensity: 2 })], 3)),
    placed(bakedBatch(M.whiteCorners(new THREE.BoxGeometry()), 1, true)),
    M.oneInstance(M.whiteCorners(new THREE.BoxGeometry()), M.litMaterial({ roughness: 0.8 })),
  ],
  glass: () => {
    const batch = partsBatch([box()], 1);
    M.makeGlass(batch.owned.materials, 0.35);
    return [placed(batch)];
  },
  'both sides': () => [new THREE.Mesh(M.whiteCorners(plane()), M.litBothSides(0.7))],
  picture: () => {
    const windows = partsBatch(glassParts({ windows: [0], halfD: 2, halfW: 2 } as unknown as Parameters<typeof glassParts>[0]), 1);
    M.makePicture(windows.owned.materials, picture());
    windows.setLook({ color: '#b9c0d6', emissive: '#b9c0d6', emissiveIntensity: 0.6 });
    const floor = M.pictureMaterial(picture(), 0.85);
    const wall = M.pictureMaterial(picture(), 0.95);
    M.setSurface(wall, { color: '#8899aa' });
    return [placed(windows), ...[floor, wall].map(m => drawnAs(M.oneInstance(M.whiteCorners(plane()), m), { receiveShadow: true }))];
  },
  light: () => {
    const ring = M.lightMaterial('over');
    M.setLight(ring, { color: '#0284c7', opacity: 0.55 });
    const bulbs = M.lightMaterial('solid');
    M.setLight(bulbs, { color: [2, 2, 2] });
    const lamps = Object.assign(M.lightMaterial('solid'), { polygonOffset: true, polygonOffsetFactor: -2, polygonOffsetUnits: -4 });
    return [ring, bulbs, lamps, M.lightMaterial('over', picture()), M.lightMaterial('added', picture())].map(m => new THREE.Mesh(M.whiteCorners(plane()), m));
  },
  worn: () => [M.wornMaterial(), M.wornMaterial({ emissive: '#ffb95e' }), M.wornMaterial({ rim: true })].map(m => new THREE.Mesh(M.whiteCorners(new THREE.BoxGeometry()), m)),
  screen: () => {
    const screens = screenBatch(1);
    screens.setLooks([{ color: '#88aaff', intensity: 1 }]);
    const badge = badgeGeometry();
    badge.setAttribute(GLOW_ATTRIBUTE, new THREE.InstancedBufferAttribute(new Float32Array(1), 1));
    const badges = M.oneInstance(badge, M.screenMaterial());
    badges.setColorAt(0, new THREE.Color());
    return [placed(screens), badges];
  },
};

/** The programs three frames of `things` take, without the shadow pass. */
function programsOf(things: readonly THREE.Object3D[]): number {
  const { context, programs } = notingContext();
  const canvas = { width: 64, height: 64, style: {}, addEventListener() {}, removeEventListener() {} } as unknown as HTMLCanvasElement;
  const gl = new THREE.WebGLRenderer({ canvas, context });
  const scene = new THREE.Scene();
  scene.add(new THREE.DirectionalLight(), ...things);
  for (const t of things) t.traverse(o => { o.frustumCulled = false; });
  const camera = new THREE.PerspectiveCamera(30, 1, 0.1, 80);
  camera.position.set(0, 0, 8);
  for (let i = 0; i < 3; i++) gl.render(scene, camera);
  for (const t of things) t.traverse(o => ((o as THREE.Mesh).material as THREE.Material | undefined)?.dispose());
  return programs.length;
}

for (const [kind, make] of Object.entries(KINDS)) {
  test(`everything of the kind "${kind}" is drawn by one program`, () => {
    const things = make();
    assert.equal(programsOf(things), 1);
  });
}

test('the kinds of materials.ts are seven programs together', () => {
  assert.equal(programsOf(Object.values(KINDS).flatMap(make => make())), 7);
  assert.equal(Object.keys(KINDS).length, 7);
});

test('a solid light covers what is behind it and is drawn among the opaque things; the others are laid over them', () => {
  const [solid, over, added] = (['solid', 'over', 'added'] as const).map(kind => M.lightMaterial(kind));
  assert.deepEqual([solid.transparent, solid.depthWrite, solid.blending, solid.blendSrc, solid.blendDst, solid.blendSrcAlpha, solid.blendDstAlpha],
    [false, true, THREE.CustomBlending, THREE.OneFactor, THREE.ZeroFactor, null, null]);
  assert.deepEqual([over.transparent, over.depthWrite, over.blending], [true, false, THREE.NormalBlending]);
  assert.deepEqual([added.transparent, added.depthWrite, added.blendSrc, added.blendDst, added.blendSrcAlpha, added.blendDstAlpha],
    [true, false, THREE.SrcAlphaFactor, THREE.OneFactor, THREE.ZeroFactor, THREE.OneFactor]);
  for (const m of [solid, over, added]) m.dispose();
});

test('only what glows shows the picture as a glow: a floor or a wall has none', () => {
  const shown = picture();
  const floor = M.pictureMaterial(shown, 0.85);
  assert.equal(floor.map, shown);
  assert.equal(floor.emissive.getHex(), 0);
});

test('the white point is one texture for everybody without a picture, and goes with the last of them', () => {
  assert.equal(M.whiteUsers(), 0);
  const [a, b] = [M.lightMaterial('over'), M.lightMaterial('solid')];
  assert.equal(a.map, b.map);
  assert.deepEqual([...(a.map!.image as { data: Uint8Array }).data], [255, 255, 255, 255]);
  let freed = 0;
  a.map!.addEventListener('dispose', () => { freed += 1; });
  assert.equal(M.lightMaterial('over', picture()).map === a.map, false);
  a.dispose();
  a.dispose();
  assert.deepEqual([freed, M.whiteUsers()], [0, 1]);
  b.dispose();
  assert.deepEqual([freed, M.whiteUsers()], [1, 0]);
});

test('a material nobody uses any more is not kept by the list of those that are around', async () => {
  setFlagsFromString('--expose-gc');
  const gc = runInNewContext('gc') as () => void;
  const kept = M.litMaterial();
  const refs = Array.from({ length: 50 }, () => new WeakRef(M.litMaterial()));
  assert.ok(refs.every(r => r.deref()), 'they are there at first');
  // What was made or looked at stays until the turn it happened in is over.
  await new Promise(done => setImmediate(done));
  gc();
  assert.equal(refs.filter(r => r.deref()).length, 0);
  // The list goes on with those that are left.
  let times = 0;
  kept.addEventListener('dispose', () => { times++; });
  M.letGoOfPrograms();
  assert.equal(times, 1);
});
