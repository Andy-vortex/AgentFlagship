// Who may do what with which aid (logic/aids.ts MOVES), played on the real people of the scene (scene/Person.tsx, the
// real character models): every gesture, every act and every clip, for every aid, standing and seated, with the feet, the
// wheels and the cane measured in every frame. Nobody whose aid is a chair or a stick leaves the floor, and everybody
// shows something all the same.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test, { after } from 'node:test';
import { createElement } from 'react';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { MEMBER_AIDS } from '@agent-office/shared/world';
import type { MemberAid, WorldMemberProfile } from '@agent-office/shared';
import { mountScene } from '../fixtures/mountScene.ts';
import { MOVES, footingOf, howTo, isHandAid, isWheeled, type Footing, type Move } from '../../src/office3d/logic/aids.ts';
import { PLAN, type Spot } from '../../src/office3d/logic/layout.ts';
import { CHARACTER_MODELS } from '../../src/office3d/logic/profile.ts';
import type { ScenePerson } from '../../src/office3d/scene/OfficeCanvas.tsx';
import type { Act } from '../../src/office3d/scene/acts.ts';
import { GESTURES, GESTURE_SECONDS, playGesture } from '../../src/office3d/scene/gestures.ts';
import { CHEER_SECONDS, CLIPS, EMOTES, playEmote } from '../../src/office3d/scene/personMotion.ts';

const { Person } = await import('../../src/office3d/scene/Person.tsx');
const { SceneContext, SceneRuntime } = await import('../../src/office3d/scene/sceneContext.ts');
const { setWorldLooks, clearWorldLooks } = await import('../../src/office3d/hooks/useMemberProfile.ts');

const MODEL = CHARACTER_MODELS[0];
const file = readFileSync(new URL('../../public' + MODEL, import.meta.url));
const gltf = await new GLTFLoader().register(() => ({ name: 'no-images', loadTexture: () => Promise.resolve(new THREE.Texture()) }))
  .parseAsync(file.buffer.slice(file.byteOffset, file.byteOffset + file.byteLength) as ArrayBuffer, '');
const models = { load: (path: string) => (path === MODEL ? Promise.resolve({ gltf, offset: new THREE.Vector3(), size: new THREE.Vector3(1, 1, 1) }) : new Promise(() => {})) };

/** Nobody has an aid of the first one, everybody else one of their own. */
const AIDS: ReadonlyArray<MemberAid | null> = [null, ...MEMBER_AIDS];
const idOf = (aid: MemberAid | null) => aid ?? 'none';
setWorldLooks(AIDS.map(aid => ({ agentId: idOf(aid), equipment: {}, ...(aid ? { aid } : {}) })) as unknown as WorldMemberProfile[]);

type Pose = Spot['pose'];
const spotOf = (i: number, pose: Pose): Spot => (pose === 'sit' ? { x: i * 2, z: PLAN.seat, kind: 'lounge', rotationY: 0, pose, way: [] } : { x: i * 2, z: 0, kind: 'waiting', rotationY: 0, pose, way: [] });

interface Seen { feet: number; aid: number; arms: { left: THREE.Quaternion; right: THREE.Quaternion }; head: THREE.Quaternion; body: number }

/** All the acts there are: one that is new does not compile without its place here. */
const ACTS: Readonly<Record<Act, true>> = { stretch: true, doze: true, nap: true, sip: true, read: true, play: true, run: true, lift: true, sway: true, water: true };

const camera = new THREE.PerspectiveCamera(30, 4 / 3, 0.1, 80);
camera.position.set(8, 7, 9);
camera.updateMatrixWorld();
const runtime = new SceneRuntime(models as never, false);
const show = (pose: Pose, act?: Act, more: Partial<ScenePerson> = {}) => createElement(SceneContext.Provider, { value: runtime }, AIDS.map((aid, i) => {
  const p: ScenePerson = { id: idOf(aid), model: MODEL, spot: spotOf(i, pose), working: false, act, ...more };
  return createElement(Person, { key: p.id, ...p, selected: false, onPick: () => {} });
}));
const stage = await mountScene(show('stand'), { width: 800, height: 600, camera });
after(async () => { await stage.unmount(); clearWorldLooks(); });

/** The lowest point of what is bound to these bones now. */
function lowest(body: THREE.SkinnedMesh, bones: ReadonlySet<number>): number {
  const { position, skinIndex } = body.geometry.attributes;
  const v = new THREE.Vector3();
  let low = Infinity;
  for (let i = 0; i < position.count; i++) if (bones.has(skinIndex.getX(i))) low = Math.min(low, body.getVertexPosition(i, v).applyMatrix4(body.matrixWorld).y);
  return low;
}

function look(aid: MemberAid | null, pose: Pose): Seen {
  const group = stage.scene.getObjectByName('person:' + idOf(aid))!;
  group.updateMatrixWorld(true);
  const body = group.getObjectByName('body-mesh') as THREE.SkinnedMesh;
  const index = (name: string) => body.skeleton.bones.findIndex(b => b.name === name);
  const bone = (name: string) => group.getObjectByName(name)!.getWorldQuaternion(new THREE.Quaternion());
  // Wheels and what is put aside hang on the root, a cane in use on the left arm.
  const holds = isHandAid(aid) && pose === 'stand' ? 'arm-left' : 'root';
  return {
    feet: Math.min(lowest(body, new Set([index('leg-left')])), lowest(body, new Set([index('leg-right')]))),
    aid: isWheeled(aid) || isHandAid(aid) ? lowest(body, new Set([index(holds)])) : 0,
    arms: { left: bone('arm-left'), right: bone('arm-right') }, head: bone('head'), body: group.position.y,
  };
}

/** How far feet and aids came off the floor in `seconds`, and how far arms and head moved, at most. */
async function watch(pose: Pose, seconds: number, start: () => unknown) {
  const rest = new Map(AIDS.map(aid => [aid, look(aid, pose)]));
  const most = new Map(AIDS.map(aid => [aid, { feet: 0, aid: 0, arm: 0, head: 0 }]));
  await start();
  for (let t = 0; t < seconds; t += 0.05) {
    await stage.play(0.05);
    for (const aid of AIDS) {
      const [a, b, m] = [rest.get(aid)!, look(aid, pose), most.get(aid)!];
      m.feet = Math.max(m.feet, b.feet - a.feet);
      m.aid = Math.max(m.aid, Math.abs(b.aid - a.aid));
      m.arm = Math.max(m.arm, a.arms.left.angleTo(b.arms.left), a.arms.right.angleTo(b.arms.right));
      m.head = Math.max(m.head, a.head.angleTo(b.head));
    }
  }
  return most;
}

/** Half a centimetre of somebody two feet high: what breathing does. */
const FLOOR = 0.005;
const POSES: readonly Pose[] = ['stand', 'sit'];
const everybody = (play: (id: string) => void) => () => { for (const aid of AIDS) play(idOf(aid)); };
const settle = async (pose: Pose) => { await stage.render(show(pose)); await stage.play(6); };

/** One line of the table: `move` for every aid in this pose, and what is to be seen of it. */
async function line(move: Move, pose: Pose, seconds: number, start: () => unknown, shown: (m: { arm: number; head: number }) => boolean) {
  const most = await watch(pose, seconds, start);
  for (const aid of AIDS) {
    const footing: Footing = footingOf(aid, pose === 'sit');
    const m = most.get(aid)!;
    const cell = `${move}, ${pose}, ${idOf(aid)} (${footing}: ${howTo(move, footing)}): ${JSON.stringify(m)}`;
    if (footing !== 'feet') assert.ok(m.feet <= FLOOR && m.aid <= FLOOR, `stays on the floor: ${cell}`);
    if (howTo(move, footing) !== 'not') assert.ok(shown(m), `something is seen of it: ${cell}`);
    // Breathing goes on.
    else assert.ok(m.arm < 0.35 && m.head < 0.35, `left alone: ${cell}`);
  }
  return most;
}

test('what each aid means for how somebody stands, and that every movement has an answer for each', () => {
  assert.deepEqual(AIDS.map(aid => [footingOf(aid, false), footingOf(aid, true)].join()), [
    'feet,feet', 'wheels,wheels', 'wheels,wheels', 'wheels,wheels', 'cane,seat', 'cane,seat', 'cane,seat', 'feet,feet',
  ]);
  for (const move of Object.keys(MOVES) as Move[]) assert.equal(howTo(move, 'feet'), 'do', move);
  for (const g of GESTURES) assert.ok(MOVES[g] && !Object.values(MOVES[g]).includes('not'), `${g}: nobody is left out of a gesture`);
});

for (const pose of POSES) test(`every gesture with every aid, ${pose}: feet, wheels and cane stay on the floor, and it is seen`, async () => {
  await settle(pose);
  for (const gesture of GESTURES) {
    const quiet = gesture === 'nod' || gesture === 'glance';
    const most = await line(gesture, pose, GESTURE_SECONDS[gesture] + 0.2, everybody(id => assert.ok(playGesture(id, { gesture, at: 'user' }))), m => (quiet ? m.head > 0.25 : m.arm > 1));
    const free = most.get(null)!;
    if (['pump', 'cheer', 'hop'].includes(gesture)) assert.ok(free.feet > (pose === 'stand' ? 0.1 : 0.04) && most.get('hearing-aid')!.feet > 0.04, `${gesture}: everybody else jumps`);
    await stage.play(1.5);
  }
});

for (const pose of POSES) test(`every clip with every aid, ${pose}: a jump, a hand-over and picking something up leave the cane where it is`, async () => {
  await settle(pose);
  for (const emote of EMOTES) {
    const move: Move = emote === CLIPS.jump ? 'jump' : emote === CLIPS.pickUp ? 'pick' : emote === CLIPS.wave ? 'wave' : 'nod';
    const most = await line(move, pose, CHEER_SECONDS + 0.4, everybody(id => assert.ok(playEmote(id, emote))), m => (move === 'jump' ? m.arm > 1 : m.arm > 0.6 || m.head > 0.15));
    if (move === 'jump') assert.ok(most.get(null)!.feet > 0.04);
    await stage.play(2);
  }
});

for (const pose of POSES) test(`every act with every aid, ${pose}`, async () => {
  for (const act of Object.keys(ACTS) as Act[]) {
    await settle(pose);
    const quiet = act === 'doze' || act === 'nap' || act === 'sway';
    await line(act, pose, 5, () => stage.render(show(pose, act)), m => (quiet ? m.head > 0.15 : m.arm > 0.5));
  }
});

test('at work everybody leans to and fro a little, but a wheelchair does not rock on its wheels', async () => {
  await settle('sit');
  // The lean goes by the clock of the page.
  const real = performance.now.bind(performance);
  let t = 0;
  performance.now = () => (t += 20);
  try {
    const tipped = new Map(AIDS.map(aid => [aid, 0]));
    const most = await watch('sit', 4, async () => { await stage.render(show('sit', undefined, { working: true })); });
    for (let i = 0; i < 40; i++) {
      await stage.play(0.05);
      for (const aid of AIDS) tipped.set(aid, Math.max(tipped.get(aid)!, stage.scene.getObjectByName('person:' + idOf(aid))!.getObjectByName('person-body')!.rotation.x));
    }
    for (const aid of AIDS) {
      const how = howTo('lean', footingOf(aid, true));
      assert.equal(how, isWheeled(aid) ? 'not' : 'do');
      assert.ok(how === 'not' ? tipped.get(aid) === 0 && most.get(aid)!.aid <= FLOOR : tipped.get(aid)! > 0.03, `${idOf(aid)}: ${tipped.get(aid)} ${JSON.stringify(most.get(aid))}`);
      assert.ok(most.get(aid)!.arm > 0.05, `${idOf(aid)} types`);
    }
  } finally {
    performance.now = real;
  }
});
