// One person, one mesh (scene/onePerson.ts): it has every triangle of the parts it is made of, each where the part's own mesh
// has it in every pose, in the part's own colours; and three.js draws it once, with one program for everybody.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import * as THREE from 'three';
import { GLTFLoader, type GLTF } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { clone as cloneSkinned } from 'three/examples/jsm/utils/SkeletonUtils.js';
import * as assets from '../../../../scripts/assets-notices.mjs';
import { APPEARANCE_REGISTRY } from '../../src/office3d/logic/appearance.ts';
import { CHARACTER_MODELS } from '../../src/office3d/logic/profile.ts';
import { chestOf } from '../../src/office3d/scene/chestBadge.ts';
import { dressPerson, holdInHand, type HeldItem } from '../../src/office3d/scene/dress.ts';
import { OnePerson } from '../../src/office3d/scene/onePerson.ts';
import { PAINT_ATTRIBUTE, REGION, REGION_ATTRIBUTE } from '../../src/office3d/scene/palette.ts';
import { CLIPS, HoldingArm, shareSkeletons } from '../../src/office3d/scene/personMotion.ts';
import { HandProp } from '../../src/office3d/scene/routineHand.ts';
import { sharedGeometryCount } from '../../src/office3d/scene/sharedGeometry.ts';
import { notingContext } from './notingContext.ts';

const files = new Map<string, GLTF>();
for (const model of CHARACTER_MODELS) {
  const file = readFileSync(path.join(assets.MODELS_DIR, model.replace(/^\/models\//, '')));
  const loader = new GLTFLoader().register(() => ({ name: 'no-images', loadTexture: () => Promise.resolve(new THREE.Texture()) }));
  const gltf = await loader.parseAsync(file.buffer.slice(file.byteOffset, file.byteOffset + file.byteLength) as ArrayBuffer, '');
  // As the scene's own cache hands them out (scene/modelCache.ts).
  gltf.scene.traverse(o => { if ((o as THREE.Mesh).isMesh) o.castShadow = o.receiveShadow = true; });
  files.set(model, gltf);
}

const keyOf = (place: string, shape: string) => Object.values(APPEARANCE_REGISTRY).find(e => e.kind === 'procedural' && e.place === place && e.shape === shape)!.key;
const [RED, BLUE] = Object.values(APPEARANCE_REGISTRY).filter(e => e.place === 'top').map(e => e.key);
const BOTTOM = Object.values(APPEARANCE_REGISTRY).find(e => e.place === 'bottom')!.key;
const LOOK = { top: RED, bottom: BOTTOM, head: keyOf('head', 'cap'), face: keyOf('face', 'glasses-round') };

/** A person as Person.tsx has them: a group in the room, the character in it. */
function person(model: string = CHARACTER_MODELS[0]) {
  const gltf = files.get(model)!;
  const root = cloneSkinned(gltf.scene);
  shareSkeletons(root);
  const group = new THREE.Group();
  group.position.set(1.5, 0.2, -2);
  group.rotation.y = 0.7;
  group.add(root);
  const mesh = (name: string) => root.getObjectByName(name) as THREE.SkinnedMesh;
  const one = OnePerson.of(root)!;
  const pose = (clip: string, at = 0.3) => {
    const mixer = new THREE.AnimationMixer(root);
    mixer.clipAction(gltf.animations.find(a => a.name === clip)!).play();
    mixer.update(at);
  };
  return { model, root, group, one, body: mesh('body-mesh'), head: mesh('head-mesh'), pose };
}
type P = ReturnType<typeof person>;

const partsOf = (p: P): THREE.Mesh[] => {
  const found: THREE.Mesh[] = [];
  for (const name of ['body-mesh', 'head-mesh', 'ao-wearable', 'ao-held']) {
    const mesh = p.group.getObjectByName(name) as THREE.Mesh | undefined;
    if (mesh) found.push(mesh);
  }
  return found;
};
const corners = (g: THREE.BufferGeometry) => g.index?.count ?? g.getAttribute('position').count;
/** Where the renderer puts the corner of each triangle, in the room. */
function drawnAt(mesh: THREE.Mesh): number[][] {
  const g = mesh.geometry;
  if ((mesh as THREE.SkinnedMesh).isSkinnedMesh) (mesh as THREE.SkinnedMesh).skeleton.update();
  return Array.from({ length: corners(g) }, (_, i) => mesh.getVertexPosition(g.index ? g.index.getX(i) : i, new THREE.Vector3()).applyMatrix4(mesh.matrixWorld).toArray());
}
function assertSamePlaces(p: P, what: string): void {
  p.group.updateMatrixWorld(true);
  const want = partsOf(p).flatMap(drawnAt);
  const got = drawnAt(p.one.mesh);
  assert.equal(got.length, want.length, `${what}: corners of triangles`);
  const off = want.findIndex((w, i) => Math.hypot(w[0] - got[i][0], w[1] - got[i][1], w[2] - got[i][2]) > 1e-5);
  assert.equal(off, -1, `${what}: corner ${off} is at ${got[off]} instead of ${want[off]}`);
}

test('every character, plain or dressed, near or far, is one mesh with all triangles where its parts have them', () => {
  for (const model of CHARACTER_MODELS) {
    for (const detail of ['near', 'far'] as const) {
      const p = person(model);
      p.one.update(p.group);
      assertSamePlaces(p, `${model} plain`);
      const undress = dressPerson(p.root, model, LOOK, {}, detail);
      const held = holdInHand(p.root, model, keyOf('hand', 'mug'), detail)!;
      for (const clip of [CLIPS.sit, CLIPS.walk]) {
        p.pose(clip);
        p.one.update(p.group);
        assert.equal(partsOf(p).length, 4);
        assertSamePlaces(p, `${model} ${detail} ${clip}`);
      }
      held.undo();
      undress();
      p.one.update(p.group);
      assertSamePlaces(p, `${model} undressed`);
      p.one.dispose();
    }
  }
  assert.equal(sharedGeometryCount(), 0);
});

test('what is held goes to the desk and back, and a balloon floats, without another geometry', () => {
  for (const shape of ['mug', 'book', 'balloon']) {
    const p = person();
    const { item, undo } = holdInHand(p.root, p.model, keyOf('hand', shape)) as { item: HeldItem; undo: () => void };
    p.one.update(p.group);
    const { geometry } = p.one.mesh;
    assertSamePlaces(p, `${shape} in the hand`);
    item.place(p.group);
    p.one.update(p.group);
    assertSamePlaces(p, `${shape} on the desk`);
    item.place(null);
    p.pose(CLIPS.walk);
    new HoldingArm(p.root.getObjectByName('arm-right') as THREE.Bone).apply(1);
    p.group.updateMatrixWorld(true);
    item.follow(p.group);
    p.one.update(p.group);
    assertSamePlaces(p, `${shape} on a walk`);
    assert.equal(p.one.mesh.geometry, geometry);
    undo();
    p.one.dispose();
  }
});

test('the shader is told what each corner is: head, clothes, thing; and a thing keeps its own colours', () => {
  const p = person();
  const undress = dressPerson(p.root, p.model, LOOK);
  const held = holdInHand(p.root, p.model, keyOf('hand', 'mug'))!;
  p.one.update(p.group);
  const g = p.one.mesh.geometry;
  const region = g.getAttribute(REGION_ATTRIBUTE);
  const paint = g.getAttribute(PAINT_ATTRIBUTE);
  const seen = new Map<number, number>();
  let at = 0;
  for (const part of partsOf(p)) {
    const own = part.geometry.getAttribute(REGION_ATTRIBUTE);
    const color = part.geometry.getAttribute('color');
    for (let i = 0; i < corners(part.geometry); i++, at++) {
      const v = part.geometry.index ? part.geometry.index.getX(i) : i;
      const w = g.index!.getX(at);
      const want = part === p.body ? own.getX(v) : part === p.head ? REGION.head : REGION.worn;
      assert.equal(region.getX(w), want, `${part.name} ${i}`);
      if (want === REGION.worn) assert.deepEqual([paint.getX(w), paint.getY(w), paint.getZ(w)], [color.getX(v), color.getY(v), color.getZ(v)]);
      seen.set(want, (seen.get(want) ?? 0) + 1);
    }
  }
  assert.deepEqual([...seen.keys()].sort(), [REGION.head, REGION.other, REGION.top, REGION.bottom, REGION.worn].sort());
  held.undo();
  undress();
  p.one.update(p.group);
  // As the model came: no clothes to paint, though the geometry they share with the dressed knows them.
  const plain = p.one.mesh.geometry.getAttribute(REGION_ATTRIBUTE);
  assert.ok(Array.from({ length: plain.count }, (_, i) => plain.getX(i)).every(r => r <= 0));
  p.one.dispose();
});

test('another shirt is another colour and the same geometry; another hat leaves the body alone', () => {
  const p = person();
  let undress = dressPerson(p.root, p.model, LOOK);
  p.one.update(p.group);
  const { geometry } = p.one.mesh;
  const top = () => (p.one.mesh.material as THREE.Material).userData.outfit.uTop.value.getHex() as number;
  const red = top();
  undress();
  undress = dressPerson(p.root, p.model, { ...LOOK, top: BLUE });
  p.one.update(p.group);
  assert.equal(p.one.mesh.geometry, geometry);
  assert.equal(p.one.mesh.material, p.body.material);
  assert.notEqual(top(), red);

  let read = 0;
  const own = p.body.geometry.getAttribute.bind(p.body.geometry);
  p.body.geometry.getAttribute = ((name: string) => { read += 1; return own(name); }) as typeof own;
  undress();
  undress = dressPerson(p.root, p.model, { ...LOOK, head: keyOf('head', 'crown') });
  const before = read;
  p.one.update(p.group);
  assert.notEqual(p.one.mesh.geometry, geometry);
  assert.equal(read, before, 'the body was read again');
  assertSamePlaces(p, 'a crown');
  undress();
  p.one.dispose();
});

test('people who look the same share the geometry; the last one frees it and leaves the parts to be drawn', () => {
  const [a, b] = [person(), person()];
  const undress = [a, b].map(p => dressPerson(p.root, p.model, LOOK));
  a.one.update(a.group);
  b.one.update(b.group);
  assert.equal(a.one.mesh.geometry, b.one.mesh.geometry);
  const { geometry } = a.one.mesh;
  let freed = 0;
  geometry.addEventListener('dispose', () => { freed += 1; });
  a.one.dispose();
  assert.equal(freed, 0);
  assert.ok(partsOf(a).every(m => m.layers.mask === 1) && !a.one.mesh.parent);
  // React may run the effects of a person twice: the next frame begins anew.
  a.one.update(a.group);
  assert.ok(partsOf(a).every(m => m.layers.mask === 0) && a.one.mesh.parent);
  assertSamePlaces(a, 'begun anew');
  a.one.dispose();
  b.one.dispose();
  assert.equal(freed, 1);
  for (const u of undress) u();
  assert.equal(sharedGeometryCount(), 0);
});

test('a thing that is hidden is not drawn, and what looks for the body still finds it', () => {
  const p = person();
  const before = chestOf(p.root)!;
  const held = holdInHand(p.root, p.model, keyOf('hand', 'mug'))!;
  p.one.update(p.group);
  const all = corners(p.one.mesh.geometry);
  held.item.mesh.visible = false;
  p.one.update(p.group);
  assert.equal(corners(p.one.mesh.geometry), all - corners(held.item.mesh.geometry));
  held.undo();
  p.one.update(p.group);
  assert.deepEqual(chestOf(p.root)!.front.elements, before.front.elements);
  const prop = new HandProp(new THREE.BoxGeometry(), new THREE.Material());
  assert.equal(prop.attach(p.group), true);
  prop.dispose();
  p.one.dispose();
});

test('the ball the renderer looks for in the picture holds the whole person in every pose', () => {
  for (const shape of ['mug', 'balloon', 'tablet']) {
    const p = person();
    const undress = dressPerson(p.root, p.model, { ...LOOK, head: keyOf('head', 'bunny-ears') });
    const { item, undo } = holdInHand(p.root, p.model, keyOf('hand', shape))!;
    for (const clip of Object.values(CLIPS)) {
      for (const desk of [null, p.group]) {
        p.pose(clip);
        item.place(desk);
        p.group.updateMatrixWorld(true);
        item.follow(p.group);
        p.one.update(p.group);
        p.group.updateMatrixWorld(true);
        const ball = p.one.mesh.boundingSphere!.clone().applyMatrix4(p.one.mesh.matrixWorld);
        const out = Math.max(...drawnAt(p.one.mesh).map(c => ball.center.distanceTo(new THREE.Vector3(...c)))) - ball.radius;
        assert.ok(out <= 0, `${shape}, ${clip}: ${out.toFixed(3)} outside`);
      }
    }
    undo();
    undress();
    p.one.dispose();
  }
});

test('three.js draws a person once, and once for the shadow without what they wear; one program for everybody', () => {
  const { context, programs } = notingContext();
  const canvas = { width: 64, height: 64, style: {}, addEventListener() {}, removeEventListener() {} } as unknown as HTMLCanvasElement;
  const gl = new THREE.WebGLRenderer({ canvas, context });
  gl.shadowMap.enabled = true;
  gl.info.autoReset = false;
  const sun = new THREE.DirectionalLight();
  sun.castShadow = true;
  sun.position.set(0, 5, 5);
  const scene = new THREE.Scene();
  scene.add(sun);
  const camera = new THREE.PerspectiveCamera(60, 1, 0.1, 80);
  camera.position.set(0, 1, 8);
  camera.lookAt(0, 0, 0);
  const plain = person(CHARACTER_MODELS[1]);
  const dressed = [person(), person(CHARACTER_MODELS[2])];
  const undo = dressed.flatMap(p => [dressPerson(p.root, p.model, LOOK), holdInHand(p.root, p.model, keyOf('hand', 'mug'))!.undo]);
  const people = [plain, ...dressed];
  for (const p of people) {
    p.one.update(p.group);
    scene.add(p.group);
  }
  for (let i = 0; i < 3; i++) {
    gl.info.reset();
    gl.render(scene, camera);
  }
  assert.equal(gl.info.render.calls, 2 * people.length);
  const main = people.flatMap(partsOf).reduce((n, m) => n + corners(m.geometry) / 3, 0);
  const shadow = people.flatMap(p => [p.body, p.head]).reduce((n, m) => n + corners(m.geometry) / 3, 0);
  assert.equal(gl.info.render.triangles, main + shadow);
  const lit = programs.filter(sources => sources.some(s => /#define SHADER_TYPE MeshStandardMaterial/.test(s)));
  // Again without the shadow map: from the first frame, before there is one.
  assert.equal(new Set(lit.map(s => s.join())).size, lit.length);
  assert.equal(lit.filter(sources => sources.some(s => /#define USE_SHADOWMAP/.test(s))).length, 1);
  const fragment = lit[0].find(s => /gl_FragColor|pc_fragColor/.test(s) && /isWorn/.test(s))!;
  for (const line of ['if ( isWorn && ! gl_FrontFacing ) discard;', 'diffuseColor.rgb = diffuse * vPaint', 'roughnessFactor = 0.62', 'normal = nonPerturbedNormal = wornFace', 'receiveShadow && ! isWorn']) {
    assert.ok(fragment.includes(line), line);
  }
  for (const u of undo) u();
  for (const p of people) p.one.dispose();
});

test('Person.tsx puts the person together at the end of every frame, after the thing held has its place', () => {
  const source = readFileSync(new URL('../../src/office3d/scene/Person.tsx', import.meta.url), 'utf8');
  const frame = source.slice(source.indexOf('useFrame((_, rawDelta)'), source.indexOf('const handleClick'));
  assert.ok(frame.indexOf('rig.one?.update(g)') > frame.indexOf('keepHeld(item'));
  // The zone that is clicked goes where the group goes, as the one mesh does.
  const start = source.indexOf('<group ref={group}');
  const drawn = source.slice(start, source.indexOf('</group>', start));
  assert.ok(drawn.includes("name={'hit:' + id}") && drawn.includes('object={rig.holder}') && drawn.includes('onClick={handleClick}'));
  assert.match(frame, /g\.position\.set\(s\.pos\.x, s\.y, s\.pos\.z\)/);
  assert.match(source, /one: OnePerson\.of\(root\)/);
  assert.match(source, /rig\.one\?\.dispose\(\)/);
});
