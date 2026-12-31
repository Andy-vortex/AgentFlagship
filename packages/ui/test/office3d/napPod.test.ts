// Nap pod geometry & transition checks (PQ1 item 1):
// 1. Exhaustive check across all headwear x all non-wheeled aids x all 16 character models (statures):
//    no vertex of the sleeper (body, head, headwear, aid) may poke out of the pod hood shell or through
//    the foot-end blanket.
// 2. Equipping or unequipping a hand aid while inside a nap pod must not cause a single-frame pose jump.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { createElement } from 'react';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { clone as cloneSkinned } from 'three/examples/jsm/utils/SkeletonUtils.js';
import { MEMBER_AIDS } from '@agent-office/shared/world';
import type { MemberAid, WorldMemberProfile } from '@agent-office/shared';
import { mountScene } from '../fixtures/mountScene.ts';
import { APPEARANCE_REGISTRY } from '../../src/office3d/logic/appearance.ts';
import { footingOf, howTo, isHandAid, isWheeled } from '../../src/office3d/logic/aids.ts';
import { SEAT_Y, type Spot } from '../../src/office3d/logic/layout.ts';
import { CHARACTER_MODELS, statureOf } from '../../src/office3d/logic/profile.ts';
import { actPose } from '../../src/office3d/scene/acts.ts';
import { dressPerson, giveAid, keepAid, shownHeadwear } from '../../src/office3d/scene/dress.ts';
import { GestureRig, emptyPose } from '../../src/office3d/scene/gestures.ts';
import { CLIPS, HoldingArm, shareSkeletons } from '../../src/office3d/scene/personMotion.ts';
import { AID_TURN } from '../../src/office3d/scene/aids.ts';
import { NAP_POD_SHELL } from '../../src/office3d/scene/facilityParts.ts';
import { reclineOffset } from '../../src/office3d/scene/personBody.ts';

const { Person } = await import('../../src/office3d/scene/Person.tsx');
const { SceneContext, SceneRuntime } = await import('../../src/office3d/scene/sceneContext.ts');
const { setWorldLooks, clearWorldLooks } = await import('../../src/office3d/hooks/useMemberProfile.ts');

// Pod geometry constants matching logic/facilities.ts ('facility.nap-pods') and scene/facilityParts.ts (napPod).
const POD_W = 0.70;
const POD_D = 0.88;
const POD_SEAT = SEAT_Y + 0.05;
const PERSON_IN_POD_Z = 0.10; // spot z=7.74 minus pod center z=7.64

// Hood half-ellipsoid in pod-local coordinates (from scene/facilityParts.ts NAP_POD_SHELL):
const HOOD_CENTER = new THREE.Vector3(...NAP_POD_SHELL.hoodCenter);
const HOOD_HALF = new THREE.Vector3(POD_W / 2 - 0.03, NAP_POD_SHELL.hoodRy, POD_D / 2 - 0.12);
const HOOD_INV_ROT = new THREE.Quaternion().setFromEuler(new THREE.Euler(-NAP_POD_SHELL.hoodLean, 0, 0));

// Blanket box in pod-local coordinates (from scene/facilityParts.ts NAP_POD_SHELL):
const BLANKET_CENTER = new THREE.Vector3(0, POD_SEAT + NAP_POD_SHELL.blanketYOffset, POD_D / 2 - NAP_POD_SHELL.blanketZFromFront);
const BLANKET_HALF = new THREE.Vector3((POD_W - 0.13) / 2, NAP_POD_SHELL.blanketThick / 2, NAP_POD_SHELL.blanketDepth / 2);
const BLANKET_INV_ROT = new THREE.Quaternion().setFromEuler(new THREE.Euler(-NAP_POD_SHELL.blanketTilt, 0, 0));

// Lower white pod base ellipsoid in pod-local coordinates (from scene/facilityParts.ts NAP_POD_SHELL):
// Use 0.94 chord factor for the low-poly 14x7 SphereGeometry so shoe vertices never poke through flat facets.
const BASE_CENTER = new THREE.Vector3(...NAP_POD_SHELL.baseCenter);
const BASE_HALF = new THREE.Vector3((POD_W / 2) * 0.94, NAP_POD_SHELL.baseRy * 0.94, ((POD_D - NAP_POD_SHELL.baseZTrim) / 2) * 0.94);
// Front-most z of the blanket (in pod-local coordinates): legs/feet must not poke past the front of the blanket/pod.
const BLANKET_FRONT_Z = BLANKET_CENTER.z + BLANKET_HALF.z * Math.cos(NAP_POD_SHELL.blanketTilt) + BLANKET_HALF.y * Math.sin(NAP_POD_SHELL.blanketTilt);
// Adjacent pod (podB) sits at x = +0.90 relative to podA (podA x=5.0..5.7, podB x=5.9..6.6 in logic/facilities.ts).
const ADJACENT_POD_MIN_X = 0.90 - POD_W / 2;

/** Signed protrusion outside the hood back shell (> 0 means poking out of the visible outer hood surface). */
function hoodProtrusion(podPt: THREE.Vector3): number {
  const local = podPt.clone().sub(HOOD_CENTER).applyQuaternion(HOOD_INV_ROT);
  // Only the back hemisphere (local.z <= 0) has the hood shell; front (local.z > 0) is open.
  if (local.z > 0.005) return 0;
  const nx = local.x / HOOD_HALF.x;
  const ny = local.y / HOOD_HALF.y;
  const nz = local.z / HOOD_HALF.z;
  const norm = Math.hypot(nx, ny, nz);
  if (norm <= 1) return 0;
  // Approximate Euclidean distance outside the ellipsoid along the radial direction.
  return (1 - 1 / norm) * local.length();
}

/** Protrusion out of the visible top face of the blanket (> 0 means poking out through/above the blanket). */
function blanketProtrusion(podPt: THREE.Vector3, isLegOrAid: boolean): number {
  const local = podPt.clone().sub(BLANKET_CENTER).applyQuaternion(BLANKET_INV_ROT);
  if (Math.abs(local.x) > BLANKET_HALF.x || Math.abs(local.z) > BLANKET_HALF.z) return 0;
  // Legs, shoes, and aids must stay beneath the visible top face of the blanket (never poke out through it).
  if (isLegOrAid) {
    return local.y > BLANKET_HALF.y ? local.y - BLANKET_HALF.y : 0;
  }
  return 0;
}

/** Protrusion of legs/shoes out of the lower pod base shell or past the front of the blanket (> 0 means poking out). */
function baseProtrusion(podPt: THREE.Vector3): number {
  let out = 0;
  // 1. Must not poke out past the front edge of the blanket.
  if (podPt.z > BLANKET_FRONT_Z) out = Math.max(out, podPt.z - BLANKET_FRONT_Z);
  // 2. Below the seat/blanket level, must stay inside the white lower base ellipsoid (never poke through front-bottom edge).
  if (podPt.y < POD_SEAT) {
    const d = podPt.clone().sub(BASE_CENTER);
    const norm = Math.hypot(d.x / BASE_HALF.x, d.y / BASE_HALF.y, d.z / BASE_HALF.z);
    if (norm > 1) out = Math.max(out, (1 - 1 / norm) * d.length());
  }
  return out;
}

const ALL_HEADWEAR: readonly (string | null)[] = [
  null,
  ...Object.values(APPEARANCE_REGISTRY)
    .filter(e => e.place === 'head')
    .map(e => e.key),
];

const POD_AIDS: readonly (MemberAid | null)[] = [
  null,
  ...MEMBER_AIDS.filter(a => !isWheeled(a)),
];

const loaded = new Map<string, { scene: THREE.Object3D; animations: THREE.AnimationClip[]; middle: THREE.Vector3 }>();
for (const model of CHARACTER_MODELS) {
  const file = readFileSync(new URL('../../public' + model, import.meta.url));
  const loader = new GLTFLoader().register(() => ({ name: 'no-images', loadTexture: () => Promise.resolve(new THREE.Texture()) }));
  const gltf = await loader.parseAsync(file.buffer.slice(file.byteOffset, file.byteOffset + file.byteLength) as ArrayBuffer, '');
  loaded.set(model, {
    scene: gltf.scene,
    animations: gltf.animations,
    middle: new THREE.Box3().setFromObject(gltf.scene).getCenter(new THREE.Vector3()),
  });
}

interface SleeperMeasure {
  hoodMax: number;
  blanketMax: number;
  baseMax: number;
  worstPart: string;
  torsoWorldPitch: number;
  headForward: THREE.Vector3;
  aidBox: THREE.Box3 | null;
  legBox: THREE.Box3;
}

function measureSleeperInPod(model: string, headKey: string | null, aid: MemberAid | null): SleeperMeasure {
  const { scene, animations, middle } = loaded.get(model)!;
  const root = cloneSkinned(scene);
  const skeletons = shareSkeletons(root);
  root.position.set(-middle.x, 0, -middle.z);
  root.scale.set(...statureOf(model));

  const holder = new THREE.Group();
  holder.add(root);
  const group = new THREE.Group();
  group.position.set(0, SEAT_Y, PERSON_IN_POD_Z);
  group.add(holder);

  const bodyMesh = root.getObjectByName('body-mesh') as THREE.SkinnedMesh | undefined;
  const ownBodyVerts = bodyMesh?.geometry.getAttribute('position').count ?? 0;
  const legBoneIndices = new Set<number>();
  if (bodyMesh) {
    bodyMesh.skeleton.bones.forEach((b, idx) => {
      if (b.name === 'leg-left' || b.name === 'leg-right') legBoneIndices.add(idx);
    });
  }

  const undress = dressPerson(root, model, { top: 'top.shirt.sky', bottom: 'bottom.pants.navy', head: shownHeadwear(headKey, true), face: null }, {}, 'near');
  const wornAid = giveAid(root, model, aid);

  const mixer = new THREE.AnimationMixer(root);
  const sitClip = animations.find(a => a.name === CLIPS.sit)!;
  mixer.clipAction(sitClip).play();
  mixer.setTime(0);

  const bone = (name: string) => skeletons[0]?.bones.find(b => b.name === name) ?? null;
  const gestures = new GestureRig(bone, animations);
  const footing = footingOf(aid, true);
  const how = howTo('nap', footing);
  const pose = actPose('nap', 1.0, 0.5, emptyPose(), how === 'instead');
  gestures.add(pose, footing === 'cane');
  if (pose.recline > 0) {
    holder.rotation.x -= pose.recline;
    holder.position.set(...reclineOffset(pose.recline, statureOf(model)));
  }
  if (isHandAid(aid)) {
    const leaning = new HoldingArm(bone('arm-left'), AID_TURN);
    keepAid(wornAid, aid, leaning, { kind: 'waiting', pose: 'sit' }, { walking: false, swing: false, elapsed: 0, inPod: true });
  }

  group.updateMatrixWorld(true);
  for (const sk of skeletons) sk.update();

  const torsoBone = bone('torso')!;
  const headBone = bone('head')!;
  const torsoQ = torsoBone.getWorldQuaternion(new THREE.Quaternion());
  const torsoUp = new THREE.Vector3(0, 1, 0).applyQuaternion(torsoQ);
  // Positive recline angle = leaning backward (-z) from vertical (+y).
  const torsoWorldPitch = Math.atan2(-torsoUp.z, torsoUp.y);
  const headQ = headBone.getWorldQuaternion(new THREE.Quaternion());
  const headForward = new THREE.Vector3(0, 0, 1).applyQuaternion(headQ).normalize();

  let hoodMax = 0;
  let blanketMax = 0;
  let baseMax = 0;
  let worstPart = '';
  const aidBox = isHandAid(aid) ? new THREE.Box3() : null;
  const legBox = new THREE.Box3();
  const v = new THREE.Vector3();

  group.traverseVisible(o => {
    const mesh = o as THREE.Mesh;
    if (!mesh.isMesh) return;
    const pos = mesh.geometry.getAttribute('position');
    if (!pos) return;
    const skinIdx = mesh === bodyMesh ? mesh.geometry.getAttribute('skinIndex') : null;
    for (let i = 0; i < pos.count; i++) {
      mesh.getVertexPosition(i, v).applyMatrix4(mesh.matrixWorld);
      const isAidVert = mesh === bodyMesh && i >= ownBodyVerts;
      const isLegVert = mesh === bodyMesh && !isAidVert && skinIdx !== null && legBoneIndices.has(skinIdx.getX(i));
      const isLegOrAid = isLegVert || isAidVert;
      if (isAidVert && aidBox) aidBox.expandByPoint(v);
      if (isLegVert) legBox.expandByPoint(v);
      const hp = hoodProtrusion(v);
      if (hp > hoodMax) {
        hoodMax = hp;
        worstPart = `${mesh.name}(hood)`;
      }
      const bp = blanketProtrusion(v, isLegOrAid);
      if (bp > blanketMax) {
        blanketMax = bp;
        worstPart = `${mesh.name}${isAidVert ? ':aid' : isLegVert ? ':leg' : ''}(blanket @ ${v.x.toFixed(3)},${v.y.toFixed(3)},${v.z.toFixed(3)})`;
      }
      if (isLegVert) {
        const bsp = baseProtrusion(v);
        if (bsp > baseMax) {
          baseMax = bsp;
          worstPart = `${mesh.name}:leg(base @ ${v.x.toFixed(3)},${v.y.toFixed(3)},${v.z.toFixed(3)})`;
        }
      }
    }
  });

  wornAid?.remove();
  undress();
  for (const sk of skeletons) sk.dispose();
  return { hoodMax, blanketMax, baseMax, worstPart, torsoWorldPitch, headForward, aidBox, legBox };
}

test('nap pod: exhaustive headwear x aid x character model check — nothing pokes out of hood or blanket', t => {
  let total = 0;
  let hoodFail = 0;
  let blanketFail = 0;
  let anyFail = 0;
  let maxHood = 0;
  let maxBlanket = 0;
  const badHats = new Set<string>();
  const badAids = new Set<string>();
  const samples: string[] = [];

  for (const model of CHARACTER_MODELS) {
    for (const headKey of ALL_HEADWEAR) {
      for (const aid of POD_AIDS) {
        total++;
        const { hoodMax, blanketMax, worstPart } = measureSleeperInPod(model, headKey, aid);
        if (hoodMax > maxHood) maxHood = hoodMax;
        if (blanketMax > maxBlanket) maxBlanket = blanketMax;
        const hBad = hoodMax > 0.002;
        const bBad = blanketMax > 0.002;
        if (hBad) {
          hoodFail++;
          badHats.add(headKey ?? 'none');
        }
        if (bBad) {
          blanketFail++;
          badAids.add(aid ?? 'none');
        }
        if (hBad || bBad) {
          anyFail++;
          if (samples.length < 10) {
            samples.push(`${model.slice(19)} head=${headKey ?? 'none'} aid=${aid ?? 'none'} hood=${hoodMax.toFixed(4)} blanket=${blanketMax.toFixed(4)} (${worstPart})`);
          }
        }
      }
    }
  }

  t.diagnostic(
    `nap pod sweep: total=${total}, anyFail=${anyFail}, hoodFail=${hoodFail} (max=${maxHood.toFixed(4)}m, hats=${[...badHats].join(',')}), `
    + `blanketFail=${blanketFail} (max=${maxBlanket.toFixed(4)}m, aids=${[...badAids].join(',')})`,
  );
  assert.equal(
    anyFail,
    0,
    `nap pod clipping in ${anyFail}/${total} combos (hoodFail=${hoodFail} max=${maxHood.toFixed(4)}m, blanketFail=${blanketFail} max=${maxBlanket.toFixed(4)}m); samples:\n  ${samples.join('\n  ')}`,
  );
});

test('nap pod: equipping or unequipping a hand aid while inside does not jump pose in one frame', async () => {
  const model = CHARACTER_MODELS[0];
  const raw = readFileSync(new URL('../../public' + model, import.meta.url));
  const loader = new GLTFLoader().register(() => ({ name: 'no-images', loadTexture: () => Promise.resolve(new THREE.Texture()) }));
  const gltf = await loader.parseAsync(raw.buffer.slice(raw.byteOffset, raw.byteOffset + raw.byteLength) as ArrayBuffer, '');
  const models = {
    load: (path: string) =>
      path === model
        ? Promise.resolve({ gltf, offset: new THREE.Vector3(), size: new THREE.Vector3(1, 1, 1) })
        : new Promise(() => {}),
  };
  const spot: Spot = { x: 5.35, z: 7.74, kind: 'waiting', rotationY: 0, pose: 'sit', way: [] };
  const camera = new THREE.PerspectiveCamera(30, 4 / 3, 0.1, 80);
  camera.position.set(5.35, 3, 11);
  camera.updateMatrixWorld();
  const runtime = new SceneRuntime(models as never, false);

  setWorldLooks([{ agentId: 'sleeper', equipment: {} }] as unknown as WorldMemberProfile[]);
  const render = () =>
    createElement(
      SceneContext.Provider,
      { value: runtime },
      createElement(Person, { id: 'sleeper', model, spot, working: false, act: 'nap', selected: false }),
    );
  const stage = await mountScene(render(), { width: 800, height: 600, camera });
  try {
    await stage.play(1.2); // settle into full nap recline
    const holder = stage.scene.getObjectByName('person:sleeper')!.getObjectByName('person-body')!;
    const beforeEquip = holder.rotation.x;
    assert.ok(Math.abs(beforeEquip) > 0.5, `expected reclined in nap pod before equip, got ${beforeEquip.toFixed(3)}`);

    // Equip cane while napping in pod; advance a single 1/60s frame.
    setWorldLooks([{ agentId: 'sleeper', equipment: {}, aid: 'cane' }] as unknown as WorldMemberProfile[]);
    await stage.render(render());
    await stage.play(1 / 60);
    const afterEquip1Frame = holder.rotation.x;
    const equipDelta = Math.abs(afterEquip1Frame - beforeEquip);
    assert.ok(
      equipDelta < 0.15,
      `equipping cane in nap pod jumped recline by ${equipDelta.toFixed(3)} rad in 1 frame (${beforeEquip.toFixed(3)} -> ${afterEquip1Frame.toFixed(3)})`,
    );

    // Let any transition finish, then unequip cane and check 1-frame jump again.
    await stage.play(1.0);
    const beforeUnequip = holder.rotation.x;
    setWorldLooks([{ agentId: 'sleeper', equipment: {} }] as unknown as WorldMemberProfile[]);
    await stage.render(render());
    await stage.play(1 / 60);
    const afterUnequip1Frame = holder.rotation.x;
    const unequipDelta = Math.abs(afterUnequip1Frame - beforeUnequip);
    assert.ok(
      unequipDelta < 0.15,
      `unequipping cane in nap pod jumped recline by ${unequipDelta.toFixed(3)} rad in 1 frame (${beforeUnequip.toFixed(3)} -> ${afterUnequip1Frame.toFixed(3)})`,
    );
  } finally {
    await stage.unmount();
    clearWorldLooks();
  }
});

test('nap pod: legs and feet stay inside pod base shell and under blanket for all character models', t => {
  const failures: string[] = [];
  let maxBase = 0;
  let maxBlanket = 0;
  for (const model of CHARACTER_MODELS) {
    for (const aid of POD_AIDS) {
      const m = measureSleeperInPod(model, null, aid);
      if (m.baseMax > maxBase) maxBase = m.baseMax;
      if (m.blanketMax > maxBlanket) maxBlanket = m.blanketMax;
      if (m.baseMax > 0.002 || m.blanketMax > 0.002) {
        failures.push(
          `${model.slice(19)} aid=${aid ?? 'none'} base=${m.baseMax.toFixed(4)}m blanket=${m.blanketMax.toFixed(4)}m `
          + `legY=[${m.legBox.min.y.toFixed(3)},${m.legBox.max.y.toFixed(3)}] legZ=[${m.legBox.min.z.toFixed(3)},${m.legBox.max.z.toFixed(3)}] (${m.worstPart})`,
        );
      }
    }
  }
  t.diagnostic(`legs/feet sweep across ${CHARACTER_MODELS.length} models x ${POD_AIDS.length} aids: maxBase=${maxBase.toFixed(4)}m, maxBlanket=${maxBlanket.toFixed(4)}m, failures=${failures.length}`);
  assert.equal(
    failures.length,
    0,
    `legs/feet poke out of pod base shell or blanket in ${failures.length} combos:\n  ${failures.slice(0, 8).join('\n  ')}`,
  );
});

test('nap pod: hand-aid sleepers recline like everyone else with face visible, and parked aid clears pod shell, blanket and adjacent pod', t => {
  const HAND_AIDS: readonly MemberAid[] = ['cane', 'crutch', 'white-cane'];
  const baseBox = new THREE.Box3(
    new THREE.Vector3(BASE_CENTER.x - BASE_HALF.x, BASE_CENTER.y - BASE_HALF.y, BASE_CENTER.z - BASE_HALF.z),
    new THREE.Vector3(BASE_CENTER.x + BASE_HALF.x, BASE_CENTER.y + BASE_HALF.y, BASE_CENTER.z + BASE_HALF.z),
  );
  const blanketBox = new THREE.Box3(
    new THREE.Vector3(BLANKET_CENTER.x - BLANKET_HALF.x, BLANKET_CENTER.y - BLANKET_HALF.y - 0.02, BLANKET_CENTER.z - BLANKET_HALF.z),
    new THREE.Vector3(BLANKET_CENTER.x + BLANKET_HALF.x, BLANKET_CENTER.y + BLANKET_HALF.y + 0.02, BLANKET_CENTER.z + BLANKET_HALF.z),
  );
  for (const model of [CHARACTER_MODELS[0], '/models/characters/character-male-e.glb', '/models/characters/character-alien.glb'] as const) {
    const plain = measureSleeperInPod(model, null, null);
    for (const aid of HAND_AIDS) {
      const m = measureSleeperInPod(model, null, aid);
      const reclineDiff = Math.abs(m.torsoWorldPitch - plain.torsoWorldPitch);
      const headAngle = m.headForward.angleTo(plain.headForward);
      t.diagnostic(
        `${model.slice(19)} ${aid}: torsoRecline=${(m.torsoWorldPitch * 180 / Math.PI).toFixed(1)}deg vs plain=${(plain.torsoWorldPitch * 180 / Math.PI).toFixed(1)}deg `
        + `headAngle=${(headAngle * 180 / Math.PI).toFixed(1)}deg aidX=[${m.aidBox?.min.x.toFixed(3)},${m.aidBox?.max.x.toFixed(3)}]`,
      );
      assert.ok(
        reclineDiff < 0.15,
        `${model.slice(19)} ${aid}: torso recline ${(m.torsoWorldPitch * 180 / Math.PI).toFixed(1)}deg differs from non-aid ${(plain.torsoWorldPitch * 180 / Math.PI).toFixed(1)}deg`,
      );
      assert.ok(
        headAngle < 0.15 && m.headForward.y > 0.25,
        `${model.slice(19)} ${aid}: head faces down/away (forward=${m.headForward.toArray().map(n => n.toFixed(2)).join(',')}, diff=${(headAngle * 180 / Math.PI).toFixed(1)}deg)`,
      );
      assert.ok(m.aidBox && !m.aidBox.isEmpty(), `${model.slice(19)} ${aid}: parked aid must have geometry`);
      assert.ok(
        !m.aidBox.intersectsBox(baseBox),
        `${model.slice(19)} ${aid}: parked aid [${m.aidBox.min.x.toFixed(3)},${m.aidBox.max.x.toFixed(3)}] intersects pod base shell (maxX=${baseBox.max.x.toFixed(3)})`,
      );
      assert.ok(
        !m.aidBox.intersectsBox(blanketBox),
        `${model.slice(19)} ${aid}: parked aid intersects blanket`,
      );
      assert.ok(
        m.aidBox.max.x < ADJACENT_POD_MIN_X,
        `${model.slice(19)} ${aid}: parked aid maxX=${m.aidBox.max.x.toFixed(3)} intrudes into adjacent pod (minX=${ADJACENT_POD_MIN_X.toFixed(3)})`,
      );
    }
  }
});
