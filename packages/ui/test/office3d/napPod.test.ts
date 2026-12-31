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

function measureSleeperInPod(model: string, headKey: string | null, aid: MemberAid | null): { hoodMax: number; blanketMax: number; worstPart: string } {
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
    holder.position.set(...reclineOffset(pose.recline));
  }
  if (isHandAid(aid)) {
    const leaning = new HoldingArm(bone('arm-left'), AID_TURN);
    keepAid(wornAid, aid, leaning, { kind: 'waiting', pose: 'sit' }, { walking: false, swing: false, elapsed: 0, inPod: true });
  }

  group.updateMatrixWorld(true);
  for (const sk of skeletons) sk.update();

  let hoodMax = 0;
  let blanketMax = 0;
  let worstPart = '';
  const v = new THREE.Vector3();

  group.traverseVisible(o => {
    const mesh = o as THREE.Mesh;
    if (!mesh.isMesh) return;
    const pos = mesh.geometry.getAttribute('position');
    if (!pos) return;
    const skinIdx = mesh === bodyMesh ? mesh.geometry.getAttribute('skinIndex') : null;
    for (let i = 0; i < pos.count; i++) {
      mesh.getVertexPosition(i, v).applyMatrix4(mesh.matrixWorld);
      const isLegOrAid = mesh === bodyMesh && (i >= ownBodyVerts || (skinIdx !== null && legBoneIndices.has(skinIdx.getX(i))));
      const hp = hoodProtrusion(v);
      if (hp > hoodMax) {
        hoodMax = hp;
        worstPart = `${mesh.name}(hood)`;
      }
      const bp = blanketProtrusion(v, isLegOrAid);
      if (bp > blanketMax) {
        blanketMax = bp;
        worstPart = `${mesh.name}${i >= ownBodyVerts ? ':aid' : isLegOrAid ? ':leg' : ''}(blanket @ ${v.x.toFixed(3)},${v.y.toFixed(3)},${v.z.toFixed(3)})`;
      }
    }
  });

  wornAid?.remove();
  undress();
  for (const sk of skeletons) sk.dispose();
  return { hoodMax, blanketMax, worstPart };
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
  const { scene, animations } = loaded.get(model)!;
  const models = {
    load: (path: string) =>
      path === model
        ? Promise.resolve({ gltf: { scene, animations }, offset: new THREE.Vector3(), size: new THREE.Vector3(1, 1, 1) })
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
