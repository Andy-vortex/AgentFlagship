// PERF2-D: per-frame work counts for the 3D office — zero signature/ray/skinning/reset work
// for 20 static members with no pointer, 1 pickAlong per pointer move in ArrangePicker,
// throttled hover bounds with exact current-frame click bounds for moving people, and
// immediate wake-up when any member's state changes.
import assert from 'node:assert/strict';
import test, { type TestContext } from 'node:test';
import { createElement, useEffect } from 'react';
import * as THREE from 'three';
import { mountScene } from '../fixtures/mountScene.ts';
import {
  setArrangeSession, type ArrangeSession, type PickBox, type Picked,
} from '../../src/office3d/logic/arrangePick.ts';
import { DEFAULT_DIR } from '../../src/office3d/logic/cameraControl.ts';
import { SEAT_Y, type Spot } from '../../src/office3d/logic/layout.ts';
import { planOffice } from '../../src/office3d/logic/officePlan.ts';
import {
  MOVING_BOUNDS_STRIDE, MovingBoundsCache, PersonBoundsCache,
} from '../../src/office3d/logic/personPick.ts';
import { GestureRig, playGesture } from '../../src/office3d/scene/gestures.ts';
import { ModelCache, type LoadedModel } from '../../src/office3d/scene/modelCache.ts';
import { OnePerson } from '../../src/office3d/scene/onePerson.ts';
import { measurePersonLocalBounds } from '../../src/office3d/scene/personBounds.ts';
import { CLIPS, HoldingArm, TypingArms } from '../../src/office3d/scene/personMotion.ts';
import { SceneContext, SceneRuntime } from '../../src/office3d/scene/sceneContext.ts';

const body = { style: { cursor: '' } };
Object.assign(globalThis, {
  document: { body, documentElement: { dataset: {}, classList: { toggle: () => {} }, style: { colorScheme: '' } } },
  window: {
    matchMedia: () => ({ matches: false, addEventListener: () => {}, removeEventListener: () => {} }),
    addEventListener: () => {},
    removeEventListener: () => {},
  },
  HTMLElement: class {},
});
const { act } = await import('@react-three/fiber');
const { ArrangePicker } = await import('../../src/office3d/scene/ArrangePicker.tsx');
const { PeopleDriver, Person } = await import('../../src/office3d/scene/Person.tsx');
const { PersonPicker } = await import('../../src/office3d/scene/PersonPicker.tsx');

const SIZE = { width: 800, height: 600 };

function makeBoxPerson(offsetX = 0): THREE.Group {
  const g = new THREE.Group();
  const mat = new THREE.MeshBasicMaterial();
  const mesh = new THREE.Mesh(new THREE.BoxGeometry(0.24, 0.72, 0.18), mat);
  mesh.position.set(offsetX, 0.36, 0);
  g.add(mesh);
  return g;
}

/** Minimal skinned character matching Person.tsx's expected bone and clip names. */
function makeLoadedCharacter(): LoadedModel {
  const root = new THREE.Group();
  const rootBone = new THREE.Bone();
  rootBone.name = 'root';
  const torso = new THREE.Bone();
  torso.name = 'torso';
  const head = new THREE.Bone();
  head.name = 'head';
  const armLeft = new THREE.Bone();
  armLeft.name = 'arm-left';
  const armRight = new THREE.Bone();
  armRight.name = 'arm-right';
  const legLeft = new THREE.Bone();
  legLeft.name = 'leg-left';
  const legRight = new THREE.Bone();
  legRight.name = 'leg-right';
  rootBone.add(torso, legLeft, legRight);
  torso.add(head, armLeft, armRight);
  root.add(rootBone);

  const bones = [rootBone, torso, head, armLeft, armRight, legLeft, legRight];
  const makeSkinned = (name: string) => {
    const geom = new THREE.BoxGeometry(0.2, 0.2, 0.2);
    const count = geom.attributes.position.count;
    const skinIndices = new Uint16Array(count * 4);
    const skinWeights = new Float32Array(count * 4);
    for (let i = 0; i < count; i++) skinWeights[i * 4] = 1;
    geom.setAttribute('skinIndex', new THREE.Uint16BufferAttribute(skinIndices, 4));
    geom.setAttribute('skinWeight', new THREE.Float32BufferAttribute(skinWeights, 4));
    const mesh = new THREE.SkinnedMesh(geom, new THREE.MeshStandardMaterial());
    mesh.name = name;
    mesh.bind(new THREE.Skeleton(bones));
    return mesh;
  };
  const bodyMesh = makeSkinned('body-mesh');
  const headMesh = makeSkinned('head-mesh');
  headMesh.material = bodyMesh.material;
  root.add(bodyMesh, headMesh);

  const track = new THREE.QuaternionKeyframeTrack('torso.quaternion', [0, 1], [0, 0, 0, 1, 0, 0.05, 0, 0.9987]);
  const animations = [CLIPS.idle, CLIPS.sit, CLIPS.walk, CLIPS.yes, CLIPS.no, CLIPS.wave, CLIPS.waveLeft, CLIPS.pickUp, CLIPS.jump]
    .map(name => new THREE.AnimationClip(name, 1, [track.clone()]));

  return {
    gltf: { scene: root, animations } as unknown as LoadedModel['gltf'],
    offset: new THREE.Vector3(0, 0, 0),
    size: new THREE.Vector3(0.3, 0.72, 0.2),
  };
}

function makeStubModelCache(loaded: LoadedModel): ModelCache {
  return {
    load: () => Promise.resolve(loaded),
    dispose: () => {},
  } as unknown as ModelCache;
}

test('PERF2-D: PersonPicker does 0 signature and 0 skinning computations across idle frames with 20 static members', async (t: TestContext) => {
  const { plan } = planOffice({ level: 3 }, []);
  const camera = new THREE.PerspectiveCamera(30, SIZE.width / SIZE.height, 0.1, 80);
  camera.position.set(6, 7, 8);
  camera.lookAt(0, 0.4, 0);
  camera.updateMatrixWorld();

  const runtime = new SceneRuntime(new ModelCache('http://localhost'), true);
  let poseCalls = 0;
  let versionCalls = 0;
  let boundsCalls = 0;

  function TwentyStaticPeople() {
    useEffect(() => {
      for (let i = 0; i < 20; i++) {
        const id = `m${i}`;
        const g = makeBoxPerson(0);
        const desk = plan.desks[i % plan.desks.length];
        g.position.set(desk.x + (i >= plan.desks.length ? 0.5 : 0), SEAT_Y, desk.z);
        const cache = new PersonBoundsCache();
        runtime.people.set(id, {
          group: g,
          anchorHeight: () => 0.78,
          pose: () => {
            poseCalls += 1;
            return 'sit';
          },
          boundsVersion: () => {
            versionCalls += 1;
            return 1;
          },
          bodyBounds: () => {
            boundsCalls += 1;
            return cache.get('sit', () => measurePersonLocalBounds(g));
          },
        });
      }
      return () => {
        for (let i = 0; i < 20; i++) runtime.people.delete(`m${i}`);
      };
    }, []);
    return null;
  }

  const v = await mountScene(
    createElement(SceneContext.Provider, { value: runtime }, createElement(TwentyStaticPeople), createElement(PersonPicker, { onPick: () => {} })),
    { ...SIZE, camera, hears: true },
  );
  t.after(async () => { await v.unmount(); });

  // 20 frames with no pointer events -> 0 signature computations, 0 bounds queries.
  await v.play(20 / 60, 1 / 60);
  assert.equal(poseCalls, 0, `expected 0 pose signature calls on idle frames, got ${poseCalls}`);
  assert.equal(versionCalls, 0, `expected 0 boundsVersion signature calls on idle frames, got ${versionCalls}`);
  assert.equal(boundsCalls, 0, `expected 0 bodyBounds calls on idle frames, got ${boundsCalls}`);

  // One pointermove queues and evaluates on the next frame, then subsequent idle frames return to 0.
  await v.send('pointermove', { offsetX: 400, offsetY: 300, clientX: 400, clientY: 300, target: {} });
  await v.play(1 / 60);
  assert.equal(boundsCalls, 20, `expected 1 evaluation across 20 people on hover flush, got ${boundsCalls}`);

  poseCalls = 0;
  versionCalls = 0;
  boundsCalls = 0;
  await v.play(10 / 60, 1 / 60);
  assert.equal(poseCalls, 0, 'expected 0 signature calls after hover settled');
  assert.equal(versionCalls, 0, 'expected 0 version calls after hover settled');
  assert.equal(boundsCalls, 0, 'expected 0 bounds calls after hover settled');
});

test('PERF2-D: ArrangePicker runs pickAlong 0 times when idle and exactly 1 time per pointermove or click', async (t: TestContext) => {
  const camera = new THREE.PerspectiveCamera(30, SIZE.width / SIZE.height, 0.1, 80);
  camera.position.set(6, 7, 8);
  camera.lookAt(0, 0, 0);
  camera.updateMatrixWorld();

  let pickAlongCalls = 0;
  const rawBoxes: PickBox[] = [
    { what: { kind: 'piece', ownedId: 'desk-1' }, x: 0, z: 0, bottom: 0, top: 0.6, halfX: 0.3, halfZ: 0.3, turn: 0 },
    { what: { kind: 'fixed', why: '沙发' }, x: 1.5, z: 0, bottom: 0, top: 0.5, halfX: 0.3, halfZ: 0.3, turn: 0 },
  ];
  const countedBoxes = new Proxy(rawBoxes, {
    get(target, prop, receiver) {
      if (prop === Symbol.iterator) {
        return function* () {
          pickAlongCalls += 1;
          yield* target;
        };
      }
      return Reflect.get(target, prop, receiver);
    },
  });

  const picks: Picked[] = [];
  const owner = {};
  const say = (next: ArrangeSession | null) => act(async () => { setArrangeSession(owner, next); });
  const v = await mountScene(createElement(ArrangePicker), { ...SIZE, camera, hears: true });
  v.scene.updateMatrixWorld(true);
  t.after(async () => { await say(null); await v.unmount(); });

  await say({ root: null, boxes: countedBoxes, marks: [], onPick: what => { picks.push(what); } });
  await v.play(10 / 60, 1 / 60);
  assert.equal(pickAlongCalls, 0, `expected 0 pickAlong calls with no pointer, got ${pickAlongCalls}`);

  const px = (at: THREE.Vector3) => {
    const p = at.clone().project(camera);
    return { x: ((p.x + 1) / 2) * SIZE.width, y: ((1 - p.y) / 2) * SIZE.height };
  };
  const piecePt = px(new THREE.Vector3(0, 0.3, 0));
  const emptyPt = px(new THREE.Vector3(-2, 0, 2));

  // Single pointermove over piece -> exactly 1 pickAlong (raycast reused by hover).
  body.style.cursor = '';
  pickAlongCalls = 0;
  await v.send('pointermove', { offsetX: piecePt.x, offsetY: piecePt.y, clientX: piecePt.x, clientY: piecePt.y, target: {} });
  assert.equal(pickAlongCalls, 1, `expected exactly 1 pickAlong per pointermove on piece, got ${pickAlongCalls}`);
  assert.equal(body.style.cursor, 'pointer');

  // Single pointermove over empty floor -> exactly 1 pickAlong, cursor cleared.
  pickAlongCalls = 0;
  await v.send('pointermove', { offsetX: emptyPt.x, offsetY: emptyPt.y, clientX: emptyPt.x, clientY: emptyPt.y, target: {} });
  assert.equal(pickAlongCalls, 1, `expected exactly 1 pickAlong per pointermove on empty floor, got ${pickAlongCalls}`);
  assert.equal(body.style.cursor, '');

  // Single click over piece -> click reuses raycast hit (1 pickAlong for the click event).
  await v.send('pointerdown', { offsetX: piecePt.x, offsetY: piecePt.y, clientX: piecePt.x, clientY: piecePt.y, target: {} });
  await v.send('pointerup', { offsetX: piecePt.x, offsetY: piecePt.y, clientX: piecePt.x, clientY: piecePt.y, target: {} });
  pickAlongCalls = 0;
  await v.send('click', { offsetX: piecePt.x, offsetY: piecePt.y, clientX: piecePt.x, clientY: piecePt.y, target: {} });
  assert.equal(pickAlongCalls, 1, `expected exactly 1 pickAlong on click, got ${pickAlongCalls}`);
  assert.deepEqual(picks, [{ kind: 'piece', ownedId: 'desk-1' }]);
});

test('PERF2-D: MovingBoundsCache throttles hover skinning and forces fresh current-frame pose on click (pose A -> pose B)', async (t: TestContext) => {
  // 1. Direct throttle count check across 12 hover frames.
  const throttle = new MovingBoundsCache();
  let directMeasures = 0;
  const dummy = { bounds: { minX: -0.1, maxX: 0.1, minY: 0, maxY: 0.7, minZ: -0.1, maxZ: 0.1 } };
  for (let frame = 1; frame <= 12; frame++) {
    throttle.get(frame, false, () => {
      directMeasures += 1;
      return dummy;
    });
  }
  assert.equal(directMeasures, Math.ceil(12 / MOVING_BOUNDS_STRIDE), `expected throttled hover measures across 12 frames, got ${directMeasures}`);

  // 2. Real PersonPicker scene: frame 1 at local pose A (x = -0.8), frame 2 at local pose B (x = +0.8).
  // Hover on frame 1 caches A; frame 2 is within MOVING_BOUNDS_STRIDE so hover does NOT re-measure,
  // yet clicking on frame 2 MUST use pose B (click B hits, click A misses).
  const camera = new THREE.PerspectiveCamera(30, SIZE.width / SIZE.height, 0.1, 80);
  camera.position.copy(new THREE.Vector3(0, 0.36, 0)).addScaledVector(new THREE.Vector3(DEFAULT_DIR.x, DEFAULT_DIR.y, DEFAULT_DIR.z), 8);
  camera.lookAt(0, 0.36, 0);
  camera.updateMatrixWorld();

  const runtime = new SceneRuntime(new ModelCache('http://localhost'), false);
  const walkerGroup = makeBoxPerson(-0.8);
  const mesh = walkerGroup.children[0] as THREE.Mesh;
  const movingCache = new MovingBoundsCache();
  let frame = 1;
  let skinMeasures = 0;

  function WalkingPerson() {
    useEffect(() => {
      runtime.people.set('walker', {
        group: walkerGroup,
        anchorHeight: () => 0.9,
        pose: () => 'stand',
        bodyBounds: (exact = false) => movingCache.get(frame, exact, () => {
          skinMeasures += 1;
          return measurePersonLocalBounds(walkerGroup);
        }),
      });
      return () => { runtime.people.delete('walker'); };
    }, []);
    return null;
  }

  const picked: string[] = [];
  const v = await mountScene(
    createElement(SceneContext.Provider, { value: runtime }, createElement(WalkingPerson), createElement(PersonPicker, { onPick: id => picked.push(id) })),
    { ...SIZE, camera, hears: true },
  );
  v.scene.updateMatrixWorld(true);
  t.after(async () => { await v.unmount(); });

  const px = (at: THREE.Vector3) => {
    const p = at.clone().project(camera);
    return { x: ((p.x + 1) / 2) * SIZE.width, y: ((1 - p.y) / 2) * SIZE.height };
  };
  const ptA = px(new THREE.Vector3(-0.8, 0.36, 0));
  const ptB = px(new THREE.Vector3(0.8, 0.36, 0));

  // Frame 1: person's pose is at A -> hover measures A once.
  await v.send('pointermove', { offsetX: ptA.x, offsetY: ptA.y, clientX: ptA.x, clientY: ptA.y, target: {} });
  await v.play(1 / 60);
  assert.equal(skinMeasures, 1, 'frame 1 hover should measure pose A once');
  assert.equal(body.style.cursor, 'pointer');

  // Frame 2 (within stride): person's pose shifts from A to B.
  frame = 2;
  mesh.position.x = 0.8;
  runtime.setMoving('walk:walker', true);
  // Hover on frame 2 is throttled -> 0 additional skinning measurements.
  await v.send('pointermove', { offsetX: ptA.x + 1, offsetY: ptA.y, clientX: ptA.x + 1, clientY: ptA.y, target: {} });
  await v.play(1 / 60);
  assert.equal(skinMeasures, 1, `frame 2 hover within stride ${MOVING_BOUNDS_STRIDE} must not re-measure skinning`);

  // Click at NEW pose B FIRST on frame 2 -> MUST force fresh measurement (pose B) and HIT!
  await v.send('pointerdown', { offsetX: ptB.x, offsetY: ptB.y, clientX: ptB.x, clientY: ptB.y, target: {} });
  await v.send('pointerup', { offsetX: ptB.x, offsetY: ptB.y, clientX: ptB.x, clientY: ptB.y, target: {} });
  await v.send('click', { offsetX: ptB.x, offsetY: ptB.y, clientX: ptB.x, clientY: ptB.y, target: {} });
  assert.deepEqual(picked, ['walker'], 'clicking current pose B on frame 2 must hit walker');
  assert.ok(skinMeasures >= 2, 'click must force fresh skinning measurement');

  // Click at OLD pose A on frame 2 -> MUST MISS!
  await v.send('pointerdown', { offsetX: ptA.x, offsetY: ptA.y, clientX: ptA.x, clientY: ptA.y, target: {} });
  await v.send('pointerup', { offsetX: ptA.x, offsetY: ptA.y, clientX: ptA.x, clientY: ptA.y, target: {} });
  await v.send('click', { offsetX: ptA.x, offsetY: ptA.y, clientX: ptA.x, clientY: ptA.y, target: {} });
  assert.deepEqual(picked, ['walker'], 'clicking old pose A on frame 2 must miss');
});

test('PERF2-D: 20 static Person instances share 1 PeopleDriver loop, do 0 resets/mixer/onePerson updates when static, and wake immediately on state change', async (t: TestContext) => {
  const loaded = makeLoadedCharacter();
  const runtime = new SceneRuntime(makeStubModelCache(loaded), false);
  runtime.hasPeopleDriver = true;
  runtime.setAnimate(false);

  const spots: Spot[] = Array.from({ length: 20 }, (_, i) => ({
    x: (i % 5) * 1.2,
    z: Math.floor(i / 5) * 1.2,
    rotationY: 0,
    pose: 'sit',
    kind: 'desk',
    way: [],
  }));

  let mixerUpdates = 0;
  let typingResets = 0;
  let typingApplies = 0;
  let holdingResets = 0;
  let gestureResets = 0;
  let onePersonUpdates = 0;

  const origMixer = THREE.AnimationMixer.prototype.update;
  const origTyping = TypingArms.prototype.reset;
  const origTypingApply = TypingArms.prototype.apply;
  const origHolding = HoldingArm.prototype.reset;
  const origGesture = GestureRig.prototype.reset;
  const origOne = OnePerson.prototype.update;

  THREE.AnimationMixer.prototype.update = function (...args) {
    mixerUpdates += 1;
    return origMixer.apply(this, args);
  };
  TypingArms.prototype.reset = function (...args) {
    typingResets += 1;
    return origTyping.apply(this, args);
  };
  TypingArms.prototype.apply = function (...args) {
    typingApplies += 1;
    return origTypingApply.apply(this, args);
  };
  HoldingArm.prototype.reset = function (...args) {
    holdingResets += 1;
    return origHolding.apply(this, args);
  };
  GestureRig.prototype.reset = function (...args) {
    gestureResets += 1;
    return origGesture.apply(this, args);
  };
  OnePerson.prototype.update = function (...args) {
    onePersonUpdates += 1;
    return origOne.apply(this, args);
  };

  t.after(() => {
    THREE.AnimationMixer.prototype.update = origMixer;
    TypingArms.prototype.reset = origTyping;
    TypingArms.prototype.apply = origTypingApply;
    HoldingArm.prototype.reset = origHolding;
    GestureRig.prototype.reset = origGesture;
    OnePerson.prototype.update = origOne;
  });

  const tree = createElement(
    SceneContext.Provider,
    { value: runtime },
    ...spots.map((spot, i) => createElement(Person, {
      key: `p${i}`,
      id: `p${i}`,
      model: '/models/characters/character-female-a.glb',
      spot,
      working: i === 0,
      selected: false,
    })),
    createElement(PeopleDriver),
  );

  const camera = new THREE.PerspectiveCamera(30, SIZE.width / SIZE.height, 0.1, 80);
  camera.position.set(6, 7, 8);
  camera.lookAt(2, 0.4, 2);
  const v = await mountScene(tree, { ...SIZE, camera, hears: false });
  t.after(async () => { await v.unmount(); });

  // Wait for async model resolution + initial settle frames.
  await act(async () => { await Promise.resolve(); });
  await v.play(3 / 60, 1 / 60);
  assert.equal(runtime.personTicks.size, 20, 'all 20 Person instances register into the single scene-level PeopleDriver');

  // 10 frames with 20 static seated members (animate=false, no motion): 0 resets, 0 mixer updates, 0 OnePerson updates.
  mixerUpdates = 0;
  typingResets = 0;
  typingApplies = 0;
  holdingResets = 0;
  gestureResets = 0;
  onePersonUpdates = 0;
  await v.play(10 / 60, 1 / 60);
  assert.equal(mixerUpdates, 0, `expected 0 mixer.update calls for 20 static members, got ${mixerUpdates}`);
  assert.equal(typingResets, 0, `expected 0 TypingArms.reset calls for 20 static members, got ${typingResets}`);
  assert.equal(typingApplies, 0, `expected 0 TypingArms.apply calls for 20 static members, got ${typingApplies}`);
  assert.equal(holdingResets, 0, `expected 0 HoldingArm.reset calls for 20 static members, got ${holdingResets}`);
  assert.equal(gestureResets, 0, `expected 0 GestureRig.reset calls for 20 static members, got ${gestureResets}`);
  assert.equal(onePersonUpdates, 0, `expected 0 OnePerson.update calls for 20 static members, got ${onePersonUpdates}`);

  // Wake-up 1: enabling looping animations (breathing / typing) wakes all 20 immediately and keeps running across consecutive frames.
  runtime.setAnimate(true);
  await v.play(2 / 60, 1 / 60);
  assert.equal(mixerUpdates, 40, `expected all 20 members to keep breathing/typing across 2 frames when animate=true, got ${mixerUpdates}`);
  // 2 frames * (20 explicit resets + 1 internal reset inside TypingArms.apply for working member p0) = 42.
  assert.equal(typingResets, 42, `expected 42 TypingArms.reset calls across 2 frames when animate=true, got ${typingResets}`);
  assert.equal(typingApplies, 2, `expected working member p0 to keep typing across 2 frames when animate=true, got ${typingApplies}`);
  assert.equal(gestureResets, 40, `expected 40 GestureRig.reset calls across 2 frames when animate=true, got ${gestureResets}`);
  assert.equal(onePersonUpdates, 0, 'steady outfit needs 0 OnePerson.update calls while breathing/typing');

  // Return to static: 1 rest frame runs, then subsequent frames drop back to 0.
  runtime.setAnimate(false);
  await v.play(1 / 60);
  mixerUpdates = 0;
  typingResets = 0;
  holdingResets = 0;
  gestureResets = 0;
  await v.play(5 / 60, 1 / 60);
  assert.equal(mixerUpdates, 0, 'expected 0 mixer updates after returning to rest');
  assert.equal(typingResets, 0, 'expected 0 typing resets after returning to rest');

  // Wake-up 2: a gesture on 1 member wakes ONLY that 1 member immediately, while the other 19 stay skipped.
  assert.equal(playGesture('p0', { gesture: 'nod', at: 'user' }), true);
  await v.play(1 / 60);
  assert.equal(mixerUpdates, 1, `expected only the 1 gesturing member to wake up, got ${mixerUpdates}`);
  assert.equal(gestureResets, 1, `expected 1 gesture reset for the woken member, got ${gestureResets}`);
});
