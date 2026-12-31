// Block PICK1 / SWP1R2: clicking a person opens the right card, using model-derived tight body bounds
// (never hand-estimated constants) so a front-row person's hit box never exceeds their visible model
// and never steals clicks on a back-row person. Reuses arrangePick.ts's oriented-box raycast (`through`).
import assert from 'node:assert/strict';
import test, { type TestContext } from 'node:test';
import { createElement, useEffect } from 'react';
import * as THREE from 'three';
import { mountScene } from '../fixtures/mountScene.ts';
import { type Ray } from '../../src/office3d/logic/arrangePick.ts';
import { DEFAULT_DIR } from '../../src/office3d/logic/cameraControl.ts';
import { SEAT_Y } from '../../src/office3d/logic/layout.ts';
import { planOffice } from '../../src/office3d/logic/officePlan.ts';
import {
  MARGIN_HIT,
  PersonBoundsCache,
  personBodyBox,
  pickPerson,
  type LocalBounds,
  type PersonBodyBounds,
  type PersonPickTarget,
} from '../../src/office3d/logic/personPick.ts';
import { ModelCache } from '../../src/office3d/scene/modelCache.ts';
import { measurePersonLocalBounds, pictureBox, projectBodyScreenRect } from '../../src/office3d/scene/personBounds.ts';
import { SceneContext, SceneRuntime } from '../../src/office3d/scene/sceneContext.ts';

const towards = (from: THREE.Vector3, to: THREE.Vector3): Ray => ({
  origin: from,
  direction: to.clone().sub(from).normalize(),
});

const straightDown = (x: number, z: number): Ray => ({
  origin: { x, y: 8, z },
  direction: { x: 0, y: -1, z: 0 },
});

/** Builds a realistic miniature character group (torso + head + legs + optional hat + floor selection ring). */
function makePersonGroup(pose: 'sit' | 'stand', hatHeight = 0): THREE.Group {
  const group = new THREE.Group();
  const mat = new THREE.MeshBasicMaterial();
  if (pose === 'sit') {
    // Seated hips/thighs projecting forward (+z), upright torso & head centered near z=0, top at 0.56.
    const legs = new THREE.Mesh(new THREE.BoxGeometry(0.22, 0.16, 0.28), mat);
    legs.position.set(0, 0.10, 0.08);
    const torso = new THREE.Mesh(new THREE.BoxGeometry(0.24, 0.22, 0.14), mat);
    torso.position.set(0, 0.29, 0);
    const head = new THREE.Mesh(new THREE.BoxGeometry(0.18, 0.16, 0.16), mat);
    head.position.set(0, 0.48, 0);
    group.add(legs, torso, head);
    if (hatHeight > 0) {
      const hat = new THREE.Mesh(new THREE.BoxGeometry(0.16, hatHeight, 0.16), mat);
      hat.position.set(0, 0.56 + hatHeight / 2, 0);
      group.add(hat);
    }
  } else {
    // Standing: feet at y=0, top of head at y=0.72.
    const body = new THREE.Mesh(new THREE.BoxGeometry(0.26, 0.52, 0.18), mat);
    body.position.set(0, 0.26, 0);
    const head = new THREE.Mesh(new THREE.BoxGeometry(0.18, 0.20, 0.18), mat);
    head.position.set(0, 0.62, 0);
    group.add(body, head);
    if (hatHeight > 0) {
      const hat = new THREE.Mesh(new THREE.BoxGeometry(0.16, hatHeight, 0.16), mat);
      hat.position.set(0, 0.72 + hatHeight / 2, 0);
      group.add(hat);
    }
  }
  // Floor selection ring must be excluded just like pictureBox excludes RingGeometry.
  const ring = new THREE.Mesh(new THREE.RingGeometry(0.3, 0.36, 16), mat);
  ring.rotation.x = -Math.PI / 2;
  ring.position.y = 0.01;
  group.add(ring);
  return group;
}

const SIT_MODEL: LocalBounds = { minX: -0.12, maxX: 0.12, minY: 0.02, maxY: 0.56, minZ: -0.08, maxZ: 0.22 };
const STAND_MODEL: LocalBounds = { minX: -0.13, maxX: 0.13, minY: 0.0, maxY: 0.72, minZ: -0.09, maxZ: 0.09 };

test('sit and stand poses: body box top, bottom and half-widths never exceed the given model bounds', () => {
  const sitGroup = makePersonGroup('sit');
  const sitMeasured = measurePersonLocalBounds(sitGroup);
  assert.ok(sitMeasured, 'seated group must produce body bounds');
  const sitTarget: PersonPickTarget = { id: 'sit', x: 1, y: SEAT_Y, z: 2, turn: 0.4, body: sitMeasured };
  const sitBox = personBodyBox(sitTarget)!;

  assert.ok(sitBox.top <= SEAT_Y + 0.56 + 1e-6, `sit top ${sitBox.top} exceeded model top ${SEAT_Y + 0.56}`);
  assert.ok(sitBox.bottom >= SEAT_Y + 0.02 - 1e-6, `sit bottom ${sitBox.bottom} went below model bottom ${SEAT_Y + 0.02}`);
  assert.ok(sitBox.halfX <= 0.12 + 1e-6, `sit halfX ${sitBox.halfX} exceeded model halfX 0.12 (ring leaked?)`);
  assert.ok(sitBox.halfZ <= 0.15 + 1e-6, `sit halfZ ${sitBox.halfZ} exceeded model halfZ 0.15`);

  const standGroup = makePersonGroup('stand');
  const standMeasured = measurePersonLocalBounds(standGroup);
  assert.ok(standMeasured, 'standing group must produce body bounds');
  const standTarget: PersonPickTarget = { id: 'stand', x: 0, y: 0, z: 0, turn: 0, body: standMeasured };
  const standBox = personBodyBox(standTarget)!;

  assert.ok(standBox.top <= 0.72 + 1e-6, `stand top ${standBox.top} exceeded model top 0.72`);
  assert.ok(standBox.bottom >= -1e-6, `stand bottom ${standBox.bottom} went below 0`);
  assert.ok(standBox.halfX <= 0.13 + 1e-6, `stand halfX ${standBox.halfX} exceeded model halfX 0.13`);
  assert.ok(standBox.halfZ <= 0.09 + 1e-6, `stand halfZ ${standBox.halfZ} exceeded model halfZ 0.09`);

  // Verify projected body screen rect never exceeds pictureBox (within 1px rounding tolerance).
  const camera = new THREE.PerspectiveCamera(30, 800 / 600, 0.1, 80);
  camera.position.set(4, 5, 6);
  camera.lookAt(0, 0.4, 0);
  camera.updateMatrixWorld();
  sitGroup.position.set(0, SEAT_Y, 0);
  const pBox = pictureBox(sitGroup, camera, { width: 800, height: 600 });
  const bodyRect = projectBodyScreenRect(
    sitGroup,
    sitMeasured,
    personBodyBox({ id: 'sit', x: 0, y: SEAT_Y, z: 0, turn: 0, body: sitMeasured })!,
    camera,
    { width: 800, height: 600 },
  );
  assert.ok(bodyRect.left >= pBox.left - 1, `body left ${bodyRect.left} < pictureBox.left ${pBox.left}`);
  assert.ok(bodyRect.right <= pBox.right + 1, `body right ${bodyRect.right} > pictureBox.right ${pBox.right}`);
  assert.ok(bodyRect.top >= pBox.top - 1, `body top ${bodyRect.top} < pictureBox.top ${pBox.top}`);
  assert.ok(bodyRect.bottom <= pBox.bottom + 1, `body bottom ${bodyRect.bottom} > pictureBox.bottom ${pBox.bottom}`);
});

test('previous-round mis-click geometry: clicking back-row legs just above front-row seated head picks the back-row person', () => {
  const { plan } = planOffice({ level: 0 }, []);
  const back0 = plan.lounge[0]; // codex
  const back1 = plan.lounge[1]; // cursor
  const front0 = plan.lounge[2]; // opencode (in front of codex)
  const front1 = plan.lounge[3]; // grok (in front of cursor)
  const front2 = plan.lounge[4]; // droid
  const front3 = plan.lounge[5]; // iflow

  const sitBody: PersonBodyBounds = { bounds: SIT_MODEL };
  const people: PersonPickTarget[] = [
    { id: 'codex', x: back0.x, y: SEAT_Y, z: back0.z, turn: back0.rotationY, body: sitBody },
    { id: 'cursor', x: back1.x, y: SEAT_Y, z: back1.z, turn: back1.rotationY, body: sitBody },
    { id: 'opencode', x: front0.x, y: SEAT_Y, z: front0.z, turn: front0.rotationY, body: sitBody },
    { id: 'grok', x: front1.x, y: SEAT_Y, z: front1.z, turn: front1.rotationY, body: sitBody },
    { id: 'droid', x: front2.x, y: SEAT_Y, z: front2.z, turn: front2.rotationY, body: sitBody },
    { id: 'iflow', x: front3.x, y: SEAT_Y, z: front3.z, turn: front3.rotationY, body: sitBody },
  ];

  // Camera along the default office viewing direction looking at the lounge.
  const center = new THREE.Vector3(plan.sofa.x, 0.4, plan.sofa.z + 0.5);
  const cameraPos = center.clone().addScaledVector(new THREE.Vector3(DEFAULT_DIR.x, DEFAULT_DIR.y, DEFAULT_DIR.z), 10);

  // Explicit reproduction of the 3 previous-round mis-click rays: using the real perspective camera,
  // pick a screen pixel 3px ABOVE the front-row person's visible pictureBox.top (matching the 2.6-6.1px
  // clearance measured in SWP1R) that lands on the back-row person's lower body.
  // With model-derived bounds, the ray clears the front person's body and picks the back-row person;
  // inflating body top by +0.2 causes the front person to steal the click.
  const viewSize = { width: 800, height: 600 };
  const camera = new THREE.PerspectiveCamera(30, viewSize.width / viewSize.height, 0.1, 80);
  camera.position.copy(cameraPos);
  camera.lookAt(center);
  camera.updateMatrixWorld();
  const raycaster = new THREE.Raycaster();

  const backFrontPairs: Array<[PersonPickTarget, PersonPickTarget]> = [
    [people[0], people[2]], // codex behind opencode
    [people[1], people[3]], // cursor behind grok
  ];
  for (const [back, front] of backFrontPairs) {
    const frontGroup = makePersonGroup('sit');
    frontGroup.position.set(front.x, front.y, front.z);
    frontGroup.rotation.y = front.turn;
    const frontMeasured = measurePersonLocalBounds(frontGroup)!;
    const frontRect = pictureBox(frontGroup, camera, viewSize);

    // Click 3px above the front person's visible top edge (strictly outside frontRect).
    const clickX = (frontRect.left + frontRect.right) / 2;
    const clickY = frontRect.top - 3;
    const ndc = new THREE.Vector2((clickX / viewSize.width) * 2 - 1, -(clickY / viewSize.height) * 2 + 1);
    raycaster.setFromCamera(ndc, camera);
    const ray: Ray = { origin: raycaster.ray.origin, direction: raycaster.ray.direction };

    // Place the back-row person's lower body directly behind this sightline (just like codex/cursor behind opencode/grok).
    const distToFront = cameraPos.distanceTo(new THREE.Vector3(front.x, front.y + 0.56, front.z));
    const backHitPoint = raycaster.ray.origin.clone().addScaledVector(raycaster.ray.direction, distToFront + 0.7);
    const backGroup = makePersonGroup('sit');
    backGroup.position.set(backHitPoint.x, backHitPoint.y - 0.12, backHitPoint.z);
    backGroup.rotation.y = back.turn;
    const backMeasured = measurePersonLocalBounds(backGroup)!;

    const screenCheck = (g: THREE.Group, m: PersonBodyBounds) => (box: ReturnType<typeof personBodyBox>) => {
      if (!box) return false;
      const r = projectBodyScreenRect(g, m, box, camera, viewSize);
      return clickX >= r.left && clickX <= r.right && clickY >= r.top && clickY <= r.bottom;
    };
    const pair: PersonPickTarget[] = [
      { ...front, body: frontMeasured, containsScreen: screenCheck(frontGroup, frontMeasured) },
      {
        id: back.id, x: backHitPoint.x, y: backHitPoint.y - 0.12, z: backHitPoint.z, turn: back.turn,
        body: backMeasured, containsScreen: screenCheck(backGroup, backMeasured),
      },
    ];
    const got = pickPerson(ray, pair);
    assert.equal(got?.id, back.id, `click 3px above ${front.id}'s pictureBox.top must hit back-row ${back.id}, got ${got?.id} (${got?.kind})`);
    assert.equal(got?.kind, 'body');
  }

  // Also check standard back-row upper body and front-row body on the real planOffice lounge layout.
  for (const back of people.slice(0, 2)) {
    for (const h of [0.30, 0.45, 0.52]) {
      const got = pickPerson(towards(cameraPos, new THREE.Vector3(back.x, back.y + h, back.z)), people);
      assert.equal(got?.id, back.id, `back-row ${back.id} at y+${h}: got ${got?.id} (${got?.kind})`);
      assert.equal(got?.kind, 'body');
    }
  }
  for (const front of people.slice(2)) {
    const got = pickPerson(towards(cameraPos, new THREE.Vector3(front.x, front.y + 0.35, front.z)), people);
    assert.equal(got?.id, front.id, `front-row ${front.id}: got ${got?.id} (${got?.kind})`);
    assert.equal(got?.kind, 'body');
  }
});

test('bounds cache invalidates when model bounds change (e.g. taller hat or pose change)', () => {
  const cache = new PersonBoundsCache();
  let calls = 0;
  let currentGroup = makePersonGroup('sit', 0);
  const measure = () => {
    calls++;
    return measurePersonLocalBounds(currentGroup);
  };

  // First query measures and caches.
  const bare = cache.get('sit|idle|hat=none', measure);
  assert.ok(bare);
  assert.equal(calls, 1);
  assert.ok(bare.bounds.maxY <= 0.56 + 1e-6);

  // Same key hits cache without re-measuring.
  const bareAgain = cache.get('sit|idle|hat=none', measure);
  assert.equal(bareAgain, bare);
  assert.equal(calls, 1);

  // Equipping a taller hat (+0.20m) changes the key -> cache invalidates -> body box grows with the hat.
  currentGroup = makePersonGroup('sit', 0.20);
  const hatted = cache.get('sit|idle|hat=tophat', measure);
  assert.ok(hatted);
  assert.equal(calls, 2);
  assert.ok(hatted.bounds.maxY > bare.bounds.maxY + 0.18, `expected taller body with hat: ${hatted.bounds.maxY} vs ${bare.bounds.maxY}`);

  // Clicking the newly added hat area (y = SEAT_Y + 0.68) misses the bare person but hits the hatted person as 'body'.
  const hatRay = towards(new THREE.Vector3(0, SEAT_Y + 0.68, 3), new THREE.Vector3(0, SEAT_Y + 0.68, 0));
  const hitBare = pickPerson(hatRay, [{ id: 'p', x: 0, y: SEAT_Y, z: 0, turn: 0, body: bare }]);
  assert.equal(hitBare?.kind, 'margin', 'without hat, y+0.68 is outside body box (margin only)');
  const hitHat = pickPerson(hatRay, [{ id: 'p', x: 0, y: SEAT_Y, z: 0, turn: 0, body: hatted }]);
  assert.equal(hitHat?.kind, 'body', 'with hat, y+0.68 must hit the updated body box');

  // Switching from sit to stand also invalidates and updates bounds.
  currentGroup = makePersonGroup('stand', 0);
  const standing = cache.get('stand|idle|hat=none', measure);
  assert.ok(standing);
  assert.equal(calls, 3);
  assert.ok(standing.bounds.maxY >= 0.71);
});

test('margin box always yields to any body box, picks closer in empty space, and misses outside margin', () => {
  const standBody: PersonBodyBounds = { bounds: STAND_MODEL };
  const front: PersonPickTarget = { id: 'front', x: 0, y: 0, z: 1.0, turn: 0, body: standBody };
  const back: PersonPickTarget = { id: 'back', x: 0.20, y: 0, z: 0.0, turn: 0, body: standBody };

  // Ray from z=5 at x=0.20 passes through front's MARGIN box (halfX=0.30, covers x=0.20) FIRST,
  // misses front's BODY box (halfX=0.13), and hits back's BODY box. Body must beat margin!
  const ray = towards(new THREE.Vector3(0.20, 0.35, 5), new THREE.Vector3(0.20, 0.35, 0));
  const picked = pickPerson(ray, [front, back]);
  assert.equal(picked?.id, 'back', 'back-row body box must beat front-row margin box');
  assert.equal(picked?.kind, 'body');

  // Empty gap between two standing people: margin picks whichever body axis is closer.
  const a: PersonPickTarget = { id: 'a', x: 0, y: 0, z: 0, turn: 0, body: standBody };
  const b: PersonPickTarget = { id: 'b', x: 0.52, y: 0, z: 0, turn: 0, body: standBody };
  const closerA = pickPerson(straightDown(0.24, 0), [a, b]);
  assert.equal(closerA?.id, 'a');
  assert.equal(closerA?.kind, 'margin');

  const closerB = pickPerson(straightDown(0.28, 0), [a, b]);
  assert.equal(closerB?.id, 'b');
  assert.equal(closerB?.kind, 'margin');

  // Inside touch margin beside a standing person (outside body 0.13, inside margin 0.30).
  const besideA = pickPerson(straightDown(-0.28, 0), [a, b]);
  assert.equal(besideA?.id, 'a');
  assert.equal(besideA?.kind, 'margin');

  // Outside the touch margin (> 0.30 away): nobody is picked.
  assert.equal(pickPerson(straightDown(-0.32, 0), [a, b]), null);
  assert.equal(pickPerson(straightDown(0.85, 0), [a, b]), null);
  assert.equal(pickPerson(straightDown(0, 0.35), [a, b]), null);
  assert.equal(STAND_MODEL.maxX < MARGIN_HIT.halfX, true);
});

// ---- In the scene: PersonPicker mounted in a real R3F scene ----

const body = { style: { cursor: '' } };
Object.assign(globalThis, { document: { body }, window: globalThis, HTMLElement: class {} });
const { PersonPicker } = await import('../../src/office3d/scene/PersonPicker.tsx');
const SIZE = { width: 800, height: 600 };

function FakePeople({ people, runtime }: { people: readonly { id: string; x: number; y: number; z: number; turn: number; pose: 'sit' | 'stand' }[]; runtime: SceneRuntime }) {
  useEffect(() => {
    for (const p of people) {
      const g = makePersonGroup(p.pose);
      g.position.set(p.x, p.y, p.z);
      g.rotation.y = p.turn;
      const cache = new PersonBoundsCache();
      runtime.people.set(p.id, {
        group: g,
        anchorHeight: () => (p.pose === 'sit' ? 0.78 : 0.9),
        pose: () => p.pose,
        bodyBounds: () => cache.get(p.pose, () => measurePersonLocalBounds(g)),
      });
    }
    return () => {
      for (const p of people) runtime.people.delete(p.id);
    };
  }, [people, runtime]);
  return null;
}

test('in the scene: PersonPicker opens the back-row card when clicking back-row body and ignores drags', async (t: TestContext) => {
  const { plan } = planOffice({ level: 0 }, []);
  const back = plan.lounge[1];
  const front = plan.lounge[3];
  const people = [
    { id: 'cursor', x: back.x, y: SEAT_Y, z: back.z, turn: back.rotationY, pose: 'sit' as const },
    { id: 'grok', x: front.x, y: SEAT_Y, z: front.z, turn: front.rotationY, pose: 'sit' as const },
  ];
  const center = new THREE.Vector3(plan.sofa.x, 0.4, plan.sofa.z + 0.5);
  const camera = new THREE.PerspectiveCamera(30, SIZE.width / SIZE.height, 0.1, 80);
  camera.position.copy(center).addScaledVector(new THREE.Vector3(DEFAULT_DIR.x, DEFAULT_DIR.y, DEFAULT_DIR.z), 10);
  camera.lookAt(center);
  camera.updateMatrixWorld();

  const runtime = new SceneRuntime(new ModelCache('http://localhost'), true);
  const picked: string[] = [];
  const tree = createElement(
    SceneContext.Provider,
    { value: runtime },
    createElement(FakePeople, { people, runtime }),
    createElement(PersonPicker, { onPick: id => picked.push(id) }),
  );
  const v = await mountScene(tree, { ...SIZE, camera, hears: true });
  v.scene.updateMatrixWorld(true);
  t.after(async () => { await v.unmount(); });

  const px = (at: THREE.Vector3) => {
    const p = at.clone().project(camera);
    return { x: ((p.x + 1) / 2) * SIZE.width, y: ((1 - p.y) / 2) * SIZE.height };
  };
  const clickAt = async (at: THREE.Vector3, drag = 0) => {
    const { x, y } = px(at);
    await v.send('pointerdown', { offsetX: x, offsetY: y, clientX: x, clientY: y, target: {} });
    if (drag) await v.send('pointermove', { offsetX: x + drag, offsetY: y, clientX: x + drag, clientY: y, target: {} });
    await v.send('pointerup', { offsetX: x + drag, offsetY: y, clientX: x + drag, clientY: y, target: {} });
    await v.send('click', { offsetX: x + drag, offsetY: y, clientX: x + drag, clientY: y, target: {} });
  };

  await clickAt(new THREE.Vector3(back.x, SEAT_Y + 0.42, back.z));
  await clickAt(new THREE.Vector3(front.x, SEAT_Y + 0.42, front.z));
  await clickAt(new THREE.Vector3(back.x, SEAT_Y + 0.42, back.z), 20); // drag ignored
  await clickAt(new THREE.Vector3(back.x - 2, 0, back.z - 2)); // empty floor ignored

  assert.deepEqual(picked, ['cursor', 'grok']);
});

test('PQ1: pointermove evaluates picking at most once per frame (N events, M frames -> <= M) and 0 times when still', async (t: TestContext) => {
  const { plan } = planOffice({ level: 0 }, []);
  const back = plan.lounge[1];
  const front = plan.lounge[3];
  const people = [
    { id: 'cursor', x: back.x, y: SEAT_Y, z: back.z, turn: back.rotationY, pose: 'sit' as const },
    { id: 'grok', x: front.x, y: SEAT_Y, z: front.z, turn: front.rotationY, pose: 'sit' as const },
  ];
  const center = new THREE.Vector3(plan.sofa.x, 0.4, plan.sofa.z + 0.5);
  const camera = new THREE.PerspectiveCamera(30, SIZE.width / SIZE.height, 0.1, 80);
  camera.position.copy(center).addScaledVector(new THREE.Vector3(DEFAULT_DIR.x, DEFAULT_DIR.y, DEFAULT_DIR.z), 10);
  camera.lookAt(center);
  camera.updateMatrixWorld();

  const runtime = new SceneRuntime(new ModelCache('http://localhost'), true);
  let pickQueries = 0;
  function CountingPeople() {
    useEffect(() => {
      for (const p of people) {
        const g = makePersonGroup(p.pose);
        g.position.set(p.x, p.y, p.z);
        g.rotation.y = p.turn;
        const cache = new PersonBoundsCache();
        runtime.people.set(p.id, {
          group: g,
          anchorHeight: () => (p.pose === 'sit' ? 0.78 : 0.9),
          pose: () => p.pose,
          bodyBounds: () => {
            if (p.id === 'cursor') pickQueries += 1;
            return cache.get(p.pose, () => measurePersonLocalBounds(g));
          },
        });
      }
      return () => {
        for (const p of people) runtime.people.delete(p.id);
      };
    }, []);
    return null;
  }

  const picked: string[] = [];
  const tree = createElement(
    SceneContext.Provider,
    { value: runtime },
    createElement(CountingPeople),
    createElement(PersonPicker, { onPick: id => picked.push(id) }),
  );
  const v = await mountScene(tree, { ...SIZE, camera, hears: true });
  v.scene.updateMatrixWorld(true);
  t.after(async () => { await v.unmount(); });

  const px = (at: THREE.Vector3) => {
    const p = at.clone().project(camera);
    return { x: ((p.x + 1) / 2) * SIZE.width, y: ((1 - p.y) / 2) * SIZE.height };
  };
  const backPt = px(new THREE.Vector3(back.x, SEAT_Y + 0.42, back.z));

  // Initial hover enters move mode, then measure M = 5 frames with 10 pointermove events per frame (N = 50 events).
  await v.send('pointermove', { offsetX: backPt.x - 15, offsetY: backPt.y, clientX: backPt.x - 15, clientY: backPt.y, target: {} });
  await v.play(1 / 60);
  pickQueries = 0;

  const FRAMES = 5;
  const EVENTS_PER_FRAME = 10;
  for (let f = 0; f < FRAMES; f++) {
    for (let k = 0; k < EVENTS_PER_FRAME; k++) {
      const x = backPt.x - 10 + f * 3 + k * 0.5;
      const y = backPt.y;
      await v.send('pointermove', { offsetX: x, offsetY: y, clientX: x, clientY: y, target: {} });
    }
    await v.play(1 / 60);
  }
  assert.ok(
    pickQueries <= FRAMES,
    `expected at most ${FRAMES} pick evaluations for ${FRAMES * EVENTS_PER_FRAME} pointermove events across ${FRAMES} frames, got ${pickQueries}`,
  );

  // Pointer still + scene still across 5 more frames: 0 additional evaluations.
  const settledQueries = pickQueries;
  const stillX = backPt.x;
  const stillY = backPt.y;
  await v.send('pointermove', { offsetX: stillX, offsetY: stillY, clientX: stillX, clientY: stillY, target: {} });
  await v.play(1 / 60);
  const afterStillStart = pickQueries;
  for (let f = 0; f < 5; f++) {
    await v.send('pointermove', { offsetX: stillX, offsetY: stillY, clientX: stillX, clientY: stillY, target: {} });
    await v.play(1 / 60);
  }
  assert.equal(
    pickQueries - afterStillStart,
    0,
    `expected 0 pick evaluations while pointer and scene are still, got ${pickQueries - afterStillStart} (before=${settledQueries}, after=${pickQueries})`,
  );
});

// ---- PQ1R: stale cache regression tests (real PersonPicker + SceneRuntime) ----

interface MutablePersonSpec {
  id: string;
  x: number;
  y: number;
  z: number;
  turn: number;
  pose: 'sit' | 'stand';
}

async function mountMutablePickerScene(
  t: TestContext,
  initial: readonly MutablePersonSpec[],
) {
  const { plan } = planOffice({ level: 0 }, []);
  const center = new THREE.Vector3(plan.sofa.x, 0.4, plan.sofa.z + 0.5);
  const camera = new THREE.PerspectiveCamera(30, SIZE.width / SIZE.height, 0.1, 80);
  camera.position.copy(center).addScaledVector(new THREE.Vector3(DEFAULT_DIR.x, DEFAULT_DIR.y, DEFAULT_DIR.z), 10);
  camera.lookAt(center);
  camera.updateMatrixWorld();

  const runtime = new SceneRuntime(new ModelCache('http://localhost'), true);
  const groups = new Map<string, { group: THREE.Group; pose: 'sit' | 'stand'; cache: PersonBoundsCache }>();
  let pickQueries = 0;

  const setPerson = (spec: MutablePersonSpec) => {
    const g = makePersonGroup(spec.pose);
    g.position.set(spec.x, spec.y, spec.z);
    g.rotation.y = spec.turn;
    const entry = { group: g, pose: spec.pose, cache: new PersonBoundsCache() };
    groups.set(spec.id, entry);
    runtime.people.set(spec.id, {
      group: entry.group,
      anchorHeight: () => (entry.pose === 'sit' ? 0.78 : 0.9),
      pose: () => entry.pose,
      bodyBounds: () => {
        pickQueries += 1;
        return entry.cache.get(entry.pose, () => measurePersonLocalBounds(entry.group));
      },
    });
  };

  function MutablePeople() {
    useEffect(() => {
      for (const spec of initial) setPerson(spec);
      return () => {
        for (const id of [...groups.keys()]) runtime.people.delete(id);
      };
    }, []);
    return null;
  }

  const picked: string[] = [];
  body.style.cursor = '';
  const tree = createElement(
    SceneContext.Provider,
    { value: runtime },
    createElement(MutablePeople),
    createElement(PersonPicker, { onPick: id => picked.push(id) }),
  );
  const v = await mountScene(tree, { ...SIZE, camera, hears: true });
  v.scene.updateMatrixWorld(true);
  t.after(async () => { await v.unmount(); });

  const px = (at: THREE.Vector3) => {
    const p = at.clone().project(camera);
    return { x: ((p.x + 1) / 2) * SIZE.width, y: ((1 - p.y) / 2) * SIZE.height };
  };
  const hoverPx = async (pt: { x: number; y: number }) => {
    await v.send('pointermove', { offsetX: pt.x, offsetY: pt.y, clientX: pt.x, clientY: pt.y, target: {} });
    await v.play(1 / 60);
  };
  const clickPx = async (pt: { x: number; y: number }) => {
    await v.send('pointerdown', { offsetX: pt.x, offsetY: pt.y, clientX: pt.x, clientY: pt.y, target: {} });
    await v.send('pointerup', { offsetX: pt.x, offsetY: pt.y, clientX: pt.x, clientY: pt.y, target: {} });
    await v.send('click', { offsetX: pt.x, offsetY: pt.y, clientX: pt.x, clientY: pt.y, target: {} });
  };
  const replacePose = (id: string, pose: 'sit' | 'stand', y: number) => {
    const entry = groups.get(id)!;
    const prevPos = entry.group.position.clone();
    const prevTurn = entry.group.rotation.y;
    const nextGroup = makePersonGroup(pose);
    nextGroup.position.set(prevPos.x, y, prevPos.z);
    nextGroup.rotation.y = prevTurn;
    entry.group = nextGroup;
    entry.pose = pose;
    entry.cache.invalidate();
    runtime.people.set(id, {
      group: entry.group,
      anchorHeight: () => (entry.pose === 'sit' ? 0.78 : 0.9),
      pose: () => entry.pose,
      bodyBounds: () => {
        pickQueries += 1;
        return entry.cache.get(entry.pose, () => measurePersonLocalBounds(entry.group));
      },
    });
  };

  return {
    plan,
    runtime,
    groups,
    picked,
    v,
    px,
    hoverPx,
    clickPx,
    setPerson,
    replacePose,
    queries: () => pickQueries,
    resetQueries: () => { pickQueries = 0; },
  };
}

test('PQ1R-1: hover A -> A walks away (busy then still, pointer still) -> click in place must NOT open A', async (t: TestContext) => {
  const { plan } = planOffice({ level: 0 }, []);
  const spotA = plan.lounge[1];
  const ctx = await mountMutablePickerScene(t, [
    { id: 'alpha', x: spotA.x, y: SEAT_Y, z: spotA.z, turn: spotA.rotationY, pose: 'sit' },
  ]);
  const pt = ctx.px(new THREE.Vector3(spotA.x, SEAT_Y + 0.42, spotA.z));

  // 1. Hover over alpha; frame settles and records ray + result.
  await ctx.hoverPx(pt);
  assert.equal(body.style.cursor, 'pointer');

  // 2. Pointer does not move. Alpha walks far away while busy=true, then stops (busy=false).
  ctx.runtime.setMoving('walk:alpha', true);
  ctx.groups.get('alpha')!.group.position.set(spotA.x + 4, 0, spotA.z - 4);
  await ctx.v.play(3 / 60, 1 / 60);
  ctx.runtime.setMoving('walk:alpha', false);
  await ctx.v.play(1 / 60);

  // 3. Click at the exact same pixel (empty floor now): must NOT open alpha.
  await ctx.clickPx(pt);
  assert.deepEqual(ctx.picked, [], `clicking empty floor after alpha walked away must not open alpha, got ${JSON.stringify(ctx.picked)}`);
});

test('PQ1R-2: hover A -> A walks away and B sits in A spot -> click in place opens B', async (t: TestContext) => {
  const { plan } = planOffice({ level: 0 }, []);
  const spotA = plan.lounge[1];
  const ctx = await mountMutablePickerScene(t, [
    { id: 'alpha', x: spotA.x, y: SEAT_Y, z: spotA.z, turn: spotA.rotationY, pose: 'sit' },
    { id: 'beta', x: spotA.x + 4, y: SEAT_Y, z: spotA.z - 4, turn: spotA.rotationY, pose: 'sit' },
  ]);
  const pt = ctx.px(new THREE.Vector3(spotA.x, SEAT_Y + 0.42, spotA.z));

  await ctx.hoverPx(pt);
  assert.equal(body.style.cursor, 'pointer');

  ctx.runtime.setMoving('walk:alpha', true);
  ctx.runtime.setMoving('walk:beta', true);
  ctx.groups.get('alpha')!.group.position.set(spotA.x + 4, 0, spotA.z - 4);
  ctx.groups.get('beta')!.group.position.set(spotA.x, SEAT_Y, spotA.z);
  await ctx.v.play(3 / 60, 1 / 60);
  ctx.runtime.setMoving('walk:alpha', false);
  ctx.runtime.setMoving('walk:beta', false);
  await ctx.v.play(1 / 60);

  await ctx.clickPx(pt);
  assert.deepEqual(ctx.picked, ['beta'], `clicking after beta took alpha's seat must open beta, got ${JSON.stringify(ctx.picked)}`);
});

test('PQ1R-3: hover A -> A is removed (runtime.people.delete) -> click in place opens nothing and does not throw', async (t: TestContext) => {
  const { plan } = planOffice({ level: 0 }, []);
  const spotA = plan.lounge[1];
  const ctx = await mountMutablePickerScene(t, [
    { id: 'alpha', x: spotA.x, y: SEAT_Y, z: spotA.z, turn: spotA.rotationY, pose: 'sit' },
  ]);
  const pt = ctx.px(new THREE.Vector3(spotA.x, SEAT_Y + 0.42, spotA.z));

  await ctx.hoverPx(pt);
  assert.equal(body.style.cursor, 'pointer');

  ctx.runtime.people.delete('alpha');
  await ctx.v.play(1 / 60);

  await ctx.clickPx(pt);
  assert.deepEqual(ctx.picked, [], `clicking after alpha was deleted must open nothing, got ${JSON.stringify(ctx.picked)}`);
});

test('PQ1R-4: hover A standing head -> A sits (pointer now outside body/margin bounds) -> click in place must NOT open A', async (t: TestContext) => {
  const { plan } = planOffice({ level: 0 }, []);
  const spotA = plan.lounge[1];
  // Standing at y = 0.65 puts top of head around y = 1.37; switching to sit at y = 0.0 drops top of margin to 0.925,
  // so the camera ray through y = 1.33 clears both the seated body and margin box cleanly.
  const ctx = await mountMutablePickerScene(t, [
    { id: 'alpha', x: spotA.x, y: 0.65, z: spotA.z, turn: spotA.rotationY, pose: 'stand' },
  ]);
  const headPt = ctx.px(new THREE.Vector3(spotA.x, 0.65 + 0.68, spotA.z));

  await ctx.hoverPx(headPt);
  assert.equal(body.style.cursor, 'pointer');

  // Switch alpha from stand (y=0.65) to sit (y=0.0): pointer is now completely above sit body & margin.
  ctx.replacePose('alpha', 'sit', 0.0);
  await ctx.v.play(1 / 60);

  await ctx.clickPx(headPt);
  assert.deepEqual(ctx.picked, [], `clicking former standing head after alpha sat down must not open alpha, got ${JSON.stringify(ctx.picked)}`);
});

test('PQ1R-5: hover cache invalidates after scene moves so moving pointer (even to same pixel) returns fresh answer', async (t: TestContext) => {
  const { plan } = planOffice({ level: 0 }, []);
  const spotA = plan.lounge[1];
  const ctx = await mountMutablePickerScene(t, [
    { id: 'alpha', x: spotA.x, y: SEAT_Y, z: spotA.z, turn: spotA.rotationY, pose: 'sit' },
  ]);
  const pt = ctx.px(new THREE.Vector3(spotA.x, SEAT_Y + 0.42, spotA.z));

  // Hover alpha -> cursor is pointer.
  await ctx.hoverPx(pt);
  assert.equal(body.style.cursor, 'pointer');

  // Alpha walks away while busy=true, then stops (busy=false).
  ctx.runtime.setMoving('walk:alpha', true);
  ctx.groups.get('alpha')!.group.position.set(spotA.x + 4, 0, spotA.z - 4);
  await ctx.v.play(3 / 60, 1 / 60);
  ctx.runtime.setMoving('walk:alpha', false);
  await ctx.v.play(1 / 60);

  // Move pointer again to the exact same pixel -> must re-evaluate and clear pointer cursor.
  ctx.resetQueries();
  await ctx.hoverPx(pt);
  assert.ok(ctx.queries() >= 1, `expected hover to re-evaluate after scene moved, got ${ctx.queries()} queries`);
  assert.equal(body.style.cursor, '', `expected hover cursor to clear after alpha walked away, got '${body.style.cursor}'`);
});

test('PQ1R-cursor-1: pointerleave before queued hover flushes must not leave a stuck pointer cursor', async (t: TestContext) => {
  const { plan } = planOffice({ level: 0 }, []);
  const spotA = plan.lounge[1];
  const ctx = await mountMutablePickerScene(t, [
    { id: 'alpha', x: spotA.x, y: SEAT_Y, z: spotA.z, turn: spotA.rotationY, pose: 'sit' },
  ]);
  const pt = ctx.px(new THREE.Vector3(spotA.x, SEAT_Y + 0.42, spotA.z));

  // Queue a hover on alpha, then leave the canvas BEFORE the next animation frame runs.
  await ctx.v.send('pointermove', { offsetX: pt.x, offsetY: pt.y, clientX: pt.x, clientY: pt.y, target: {} });
  await ctx.v.send('pointerleave', { target: {} });
  await ctx.v.play(1 / 60);

  assert.equal(body.style.cursor, '', `pointerleave before flush must not leave stuck pointer cursor, got '${body.style.cursor}'`);
});

test('PQ1R-cursor-2: flushing a person miss does not clobber pointer cursor owned by ArrangePicker or Pets', async (t: TestContext) => {
  const { plan } = planOffice({ level: 0 }, []);
  const spotA = plan.lounge[1];
  const ctx = await mountMutablePickerScene(t, [
    { id: 'alpha', x: spotA.x, y: SEAT_Y, z: spotA.z, turn: spotA.rotationY, pose: 'sit' },
  ]);
  const emptyPt = ctx.px(new THREE.Vector3(spotA.x - 2, 0, spotA.z - 2));

  // Another picker (e.g. ArrangePicker hovering furniture or Pets hovering a pet) set pointer cursor.
  body.style.cursor = 'pointer';
  await ctx.v.send('pointermove', { offsetX: emptyPt.x, offsetY: emptyPt.y, clientX: emptyPt.x, clientY: emptyPt.y, target: {} });
  await ctx.v.play(1 / 60);

  assert.equal(body.style.cursor, 'pointer', `PersonPicker miss must not clear pointer cursor owned by another picker, got '${body.style.cursor}'`);
});
