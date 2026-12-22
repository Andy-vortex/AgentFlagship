// The aids members can be drawn with (block SW-C): what they mean for how somebody moves (logic/aids.ts), their shapes on
// the real models (scene/aids.ts, scene/bodyParts.ts), and that they stay a look.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import test from 'node:test';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { clone as cloneSkinned } from 'three/examples/jsm/utils/SkeletonUtils.js';
import { MEMBER_AIDS } from '@agent-office/shared/world';
import { AID_TEXT, WHEELED_Y, canHop, isHandAid, isWheeled, wheeledSpot } from '../../src/office3d/logic/aids.ts';
import { SEAT_Y, type Spot } from '../../src/office3d/logic/layout.ts';
import { DEFAULT_OFFICE_WORLD, planOfficeRoom, type OfficeLevel } from '../../src/office3d/logic/officePlan.ts';
import { CHARACTER_MODELS, statureOf } from '../../src/office3d/logic/profile.ts';
import { AID_TURN, aidParts, type AidPlace } from '../../src/office3d/scene/aids.ts';
import { accessoryResourceCount, dressPerson, giveAid, keepAid } from '../../src/office3d/scene/dress.ts';
import { chairParts } from '../../src/office3d/scene/instancing.ts';
import { CHEER_SECONDS, CLIPS, HoldingArm, aidSwing, baseClip, emoteClip, hopHeight, shareSkeletons } from '../../src/office3d/scene/personMotion.ts';

const WHEELS = MEMBER_AIDS.filter(isWheeled);
const HELD = MEMBER_AIDS.filter(isHandAid);
const loaded = new Map<string, { scene: THREE.Object3D; animations: THREE.AnimationClip[]; middle: THREE.Vector3 }>();
for (const model of CHARACTER_MODELS) {
  const file = readFileSync(new URL('../../public' + model, import.meta.url));
  const loader = new GLTFLoader().register(() => ({ name: 'no-images', loadTexture: () => Promise.resolve(new THREE.Texture()) }));
  const gltf = await loader.parseAsync(file.buffer.slice(file.byteOffset, file.byteOffset + file.byteLength) as ArrayBuffer, '');
  loaded.set(model, { scene: gltf.scene, animations: gltf.animations, middle: new THREE.Box3().setFromObject(gltf.scene).getCenter(new THREE.Vector3()) });
}
/** Somebody as scene/Person.tsx puts them together: in the middle of their place, in their own build. */
function person(model: string, y = 0) {
  const { scene, animations, middle } = loaded.get(model)!;
  const root = cloneSkinned(scene);
  shareSkeletons(root);
  root.position.set(-middle.x, 0, -middle.z);
  root.scale.set(...statureOf(model));
  const holder = new THREE.Group().add(root);
  holder.position.y = y;
  const body = root.getObjectByName('body-mesh') as THREE.SkinnedMesh;
  const own = body.geometry.getAttribute('position').count;
  const pose = (clip: string, at = 0) => {
    const mixer = new THREE.AnimationMixer(root);
    mixer.clipAction(animations.find(a => a.name === clip)!).play();
    mixer.setTime(at);
  };
  /** Where the parts that were added to the body are now. */
  const added = () => {
    holder.updateMatrixWorld(true);
    body.skeleton.update();
    const box = new THREE.Box3();
    const v = new THREE.Vector3();
    for (let i = own; i < body.geometry.getAttribute('position').count; i++) box.expandByPoint(body.getVertexPosition(i, v).applyMatrix4(body.matrixWorld));
    return box;
  };
  return { root, body, pose, added, bone: (name: string) => body.skeleton.bones.find(b => b.name === name)! };
}
const triangles = (g: THREE.BufferGeometry) => (g.index?.count ?? g.getAttribute('position').count) / 3;
const LOOK = { top: 'top.shirt.sky', bottom: 'bottom.pants.navy', head: null, face: null };

test('every aid has words, and is a wheelchair, something held, or a hearing aid; only the last leaves jumping alone', () => {
  assert.deepEqual(Object.keys(AID_TEXT), [...MEMBER_AIDS]);
  for (const aid of MEMBER_AIDS) assert.ok(AID_TEXT[aid].name.length >= 2 && AID_TEXT[aid].note.length >= 4, aid);
  assert.deepEqual([WHEELS.length, HELD], [3, ['cane', 'white-cane', 'crutch']]);
  assert.deepEqual(MEMBER_AIDS.filter(canHop), ['hearing-aid']);
  assert.ok(canHop(null) && canHop(undefined) && !isWheeled(null) && !isHandAid(undefined));
});

test('in a wheelchair one sits, still and on the way, nods instead of jumping, and never leaves the floor; everybody else moves as before', () => {
  for (const pose of ['sit', 'stand'] as const) {
    for (const aid of WHEELS) {
      assert.equal(baseClip(false, pose, aid), CLIPS.wheelSit);
      assert.equal(baseClip(true, pose, aid), aid === 'wheelchair-power' ? CLIPS.wheelSit : CLIPS.wheelMove);
    }
    for (const aid of [...WHEELS, ...HELD]) {
      assert.equal(emoteClip(CLIPS.jump, pose, aid), CLIPS.yes);
      for (let t = 0; t <= CHEER_SECONDS; t += 0.05) assert.equal(hopHeight(t, pose, aid), 0);
    }
    for (const aid of [null, undefined, 'hearing-aid'] as const) {
      assert.equal(baseClip(true, pose, aid), CLIPS.walk);
      assert.equal(baseClip(false, pose, aid), pose === 'sit' ? CLIPS.sit : CLIPS.idle);
      assert.equal(emoteClip(CLIPS.jump, pose, aid), pose === 'sit' ? CLIPS.yes : CLIPS.jump);
    }
  }
  assert.ok(hopHeight(0.2, 'stand') > 0);
  assert.deepEqual(aidSwing('cane', false, 0.3), { forward: 0, aside: 0 }, 'still while standing');
  assert.ok(aidSwing('cane', true, 0.1).forward > 0 && aidSwing('white-cane', true, 0.1).aside > 0);
});

test('a wheelchair takes the place of the chair at a desk or a table, and stops in front of a sofa', () => {
  const desk: Spot = { x: 1, z: 2, kind: 'desk', rotationY: Math.PI, pose: 'sit', way: [{ x: 1, z: 1.6 }] };
  assert.equal(wheeledSpot(desk), desk);
  const board: Spot = { ...desk, kind: 'waiting', pose: 'stand' };
  assert.deepEqual(wheeledSpot(board), { ...board, pose: 'sit' });
  const sofa: Spot = { x: 0, z: 0, kind: 'lounge', rotationY: Math.PI / 2, pose: 'sit', way: [{ x: 1.4, z: 0 }] };
  const stop = wheeledSpot(sofa);
  assert.ok(Math.abs(stop.x - 0.5) < 1e-9 && Math.abs(stop.z) < 1e-9);
  assert.deepEqual([stop.way, stop.rotationY, stop.pose], [sofa.way, sofa.rotationY, 'sit']);
  // Every place of every room size, wherever the plan keeps it.
  const places = (value: unknown): Spot[] => !value || typeof value !== 'object' ? []
    : 'pose' in value && 'way' in value ? [value as Spot] : Object.values(value).flatMap(places);
  let moved = 0;
  for (let level = 0; level <= 6; level++) {
    const all = places(planOfficeRoom({ ...DEFAULT_OFFICE_WORLD, level: level as OfficeLevel }, 3));
    assert.ok(all.length > 5, `level ${level}: ${all.length}`);
    for (const spot of all) {
      const at = wheeledSpot(spot);
      assert.equal(at.pose, 'sit');
      const far = Math.hypot(at.x - spot.x, at.z - spot.z);
      assert.ok(far <= 0.5 + 1e-9);
      if (far > 0) moved++;
    }
  }
  assert.ok(moved >= 6, `${moved} seats are stopped in front of`);
});

test('a wheelchair stands on the floor, is the same for everybody whatever their build, and its cushions swallow the desk chair', () => {
  const [seat, back] = chairParts().map(p => { p.geometry.computeBoundingBox(); return p.geometry.boundingBox!; });
  for (const aid of WHEELS) {
    let first: THREE.Box3 | null = null;
    for (const model of CHARACTER_MODELS) {
      const p = person(model, WHEELED_Y * statureOf(model)[1]);
      const undress = dressPerson(p.root, model, LOOK);
      const worn = giveAid(p.root, model, aid)!;
      p.pose(CLIPS.wheelSit);
      const box = p.added();
      first ??= box;
      assert.ok(Math.abs(box.min.y) < 2e-3, `${aid} ${model}: ${box.min.y}`);
      assert.ok(box.min.distanceTo(first.min) < 2e-3 && box.max.distanceTo(first.max) < 2e-3, `${aid} ${model}`);
      worn.remove();
      undress();
    }
    for (const detail of ['near', 'far'] as const) {
      const [cushion, rest] = aidParts(aid, 'use', detail).map(({ geometry }) => { geometry.computeBoundingBox(); return geometry.boundingBox!.translate(new THREE.Vector3(0, SEAT_Y - 0.15, 0)); });
      assert.ok(cushion.max.y > seat.max.y && cushion.min.y < seat.min.y && cushion.max.x > seat.max.x && cushion.max.z > seat.max.z, `${aid} ${detail}`);
      assert.ok(rest.min.z < back.min.z && rest.max.z > back.max.z && rest.max.x > back.max.x && rest.max.y > back.max.y, `${aid} ${detail}`);
    }
  }
});

test('a cane, a white cane and a crutch reach the floor from the left hand, and stand on it when put aside', () => {
  for (const model of CHARACTER_MODELS) {
    const tall = statureOf(model)[1];
    for (const aid of HELD) {
      const p = person(model);
      const worn = giveAid(p.root, model, aid)!;
      p.pose(CLIPS.idle);
      new HoldingArm(p.bone('arm-left'), AID_TURN).apply();
      const used = p.added();
      assert.ok(Math.abs(used.min.y) < 0.025, `${aid} on ${model}: ${used.min.y}`);
      assert.ok(used.max.y < 0.5 * tall && used.min.x > 0.05, `${aid} on ${model}: at the side, not in the face`);
      if (aid === 'white-cane') assert.ok(used.max.z > 0.4, 'feels its way ahead');
      const sitting = person(model, SEAT_Y);
      const aside = giveAid(sitting.root, model, aid)!;
      for (const place of ['desk', 'knees'] as const) {
        aside.place(place);
        sitting.pose(CLIPS.sit);
        const box = sitting.added();
        assert.ok(Math.abs(box.min.y) < 0.03, `${aid} ${place} ${model}: ${box.min.y}`);
        assert.ok(box.min.x > 0.15 || box.max.x < -0.15, `${aid} ${place}: beside the person`);
      }
      worn.remove();
      aside.remove();
    }
  }
  assert.deepEqual(accessoryResourceCount(), { geometries: 0, materials: 0 });
});

test('sitting down puts the cane aside and frees the arm, getting up takes it again; the person on screen is drawn by this rule', () => {
  const model = CHARACTER_MODELS[0];
  const walking = { walking: true, swing: true, elapsed: 0.1 };
  const still = { walking: false, swing: true, elapsed: 0 };
  for (const aid of HELD) {
    const p = person(model, SEAT_Y);
    const worn = giveAid(p.root, model, aid)!;
    const arm = new HoldingArm(p.bone('arm-left'), AID_TURN);
    p.pose(CLIPS.sit);
    const rest = p.bone('arm-left').quaternion.clone();
    const frame = (spot: Pick<Spot, 'kind' | 'pose'>, how: typeof still) => {
      arm.reset();
      const places: AidPlace[] = [];
      keepAid({ place: at => { places.push(at); worn.place(at); } }, aid, arm, spot, how);
      return { places, stand: p.added().min.x, armFree: p.bone('arm-left').quaternion.angleTo(rest) < 1e-6 };
    };
    const inHand = p.added().min.x;
    const seated = frame({ kind: 'desk', pose: 'sit' }, still);
    assert.ok(seated.places.join() === 'desk' && seated.armFree && Math.abs(seated.stand - inHand) > 0.01, `${aid}: beside the desk`);
    const sofa = frame({ kind: 'lounge', pose: 'sit' }, still);
    assert.ok(sofa.places.join() === 'knees' && sofa.armFree, `${aid}: beside the knees`);
    for (const [spot, how] of [[{ kind: 'desk', pose: 'sit' }, walking], [{ kind: 'waiting', pose: 'stand' }, still]] as const) {
      const used = frame(spot, how);
      assert.ok(used.places.join() === 'use' && !used.armFree, `${aid}: in the hand, the arm on it`);
    }
    arm.reset();
    worn.remove();
  }
  const source = readFileSync(new URL('../../src/office3d/scene/Person.tsx', import.meta.url), 'utf8');
  assert.match(source, /if \(isHandAid\(aid\)\) \{\s*keepAid\(wornAid\.current, aid, rig\.leaning, target, \{ walking: !!s\.walk,/);
});

test('an aid is part of the body: no mesh of its own, few triangles from far away, shared, and gone without a trace', () => {
  const places: AidPlace[] = ['use', 'desk', 'knees'];
  const most = { near: 0, far: 0 };
  for (const aid of MEMBER_AIDS) for (const place of places) for (const detail of ['near', 'far'] as const) {
    const n = aidParts(aid, place, detail).reduce((sum, p) => sum + triangles(p.geometry), 0);
    most[detail] = Math.max(most[detail], n);
  }
  assert.ok(most.near <= 1000 && most.far <= 140, JSON.stringify(most));

  const model = CHARACTER_MODELS[1];
  const [a, b] = [person(model), person(model)];
  const own = a.body.geometry;
  const before = a.root.children.length;
  const undress = dressPerson(a.root, model, { ...LOOK, top: 'top.hoodie.blue' }, {}, 'far');
  const worn = [giveAid(a.root, model, 'cane')!, giveAid(b.root, model, 'cane')!];
  assert.equal(a.root.children.length, before);
  assert.ok(a.body.geometry !== b.body.geometry, 'one has a hoodie and is far away');
  undress();
  assert.ok(a.body.geometry === b.body.geometry, 'the same cane on the same body is one geometry');
  // She came with two crutches of her own: with another aid they are left at home.
  assert.equal(triangles(own) - (triangles(a.body.geometry) - aidParts('cane', 'use', 'near').reduce((n, p) => n + triangles(p.geometry), 0)), 132);
  worn.forEach(w => w.remove());
  assert.ok(a.body.geometry === own);
  assert.equal(giveAid(a.root, model, null), null);
  const heard = giveAid(a.root, model, 'hearing-aid')!;
  assert.ok(triangles(a.body.geometry) > triangles(own), 'a hearing aid takes nothing away');
  heard.remove();
  assert.deepEqual(accessoryResourceCount(), { geometries: 0, materials: 0 });
});

test('an aid is a look: nothing outside the 3D office, the world data and the panels that choose it knows about it', () => {
  const found: string[] = [];
  const scan = (dir: URL, names: RegExp, words: RegExp) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      if (entry.isDirectory()) scan(new URL(entry.name + '/', dir), names, words);
      else if (names.test(entry.name) && words.test(readFileSync(new URL(entry.name, dir), 'utf8'))) found.push(new URL(entry.name, dir).pathname.replace(/^.*?\/(packages|crates)\//, '$1/'));
    }
  };
  scan(new URL('../../src/', import.meta.url), /\.tsx?$/, /MEMBER_AIDS|[mM]emberAid\b|\.aid\b/);
  scan(new URL('../../../../crates/kernel/src/', import.meta.url), /\.rs$/, /MEMBER_AIDS|world_member_aid|is_member_aid/);
  assert.ok(found.length > 5);
  assert.deepEqual(found.filter(f => !/^packages\/ui\/src\/(office3d|world|components\/world)\/|^crates\/kernel\/src\/world\/(profile|validate)\.rs$/.test(f)), []);
});
