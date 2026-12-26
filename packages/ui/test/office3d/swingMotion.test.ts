// The swing of the terrace garden (scene/swingMotion.ts): bench and people go to and fro together. Time is handed in.
import assert from 'node:assert/strict';
import test from 'node:test';
import * as THREE from 'three';
import { FACILITY_IDS, facilitySpots } from '../../src/office3d/logic/facilities.ts';
import { SEAT_Y } from '../../src/office3d/logic/layout.ts';
import { planOfficeRoom } from '../../src/office3d/logic/officePlan.ts';
import { swingBeam } from '../../src/office3d/scene/facilityParts.ts';
import { SWING_ANGLE, SWING_EASE, SWING_PERIOD, SwingMotion, swingBody, swungBench } from '../../src/office3d/scene/swingMotion.ts';

const DT = 1 / 30;

test('somebody sits down: it gets going softly, swings to both sides, and comes to rest when they leave', () => {
  const m = new SwingMotion();
  m.step(false, false, DT);
  assert.deepEqual([m.angle, m.easing], [0, false]);
  const angles: number[] = [];
  for (let i = 0; i < 300; i++) {
    m.step(true, false, DT);
    if (i < SWING_EASE / DT - 2) assert.ok(m.easing);
    angles.push(m.angle);
  }
  assert.ok(Math.abs(angles[0]) < 0.001);
  assert.ok(Math.max(...angles) > SWING_ANGLE * 0.98 && Math.min(...angles) < -SWING_ANGLE * 0.98);
  for (let i = 1; i < angles.length; i++) assert.ok(Math.abs(angles[i] - angles[i - 1]) < SWING_ANGLE * 2 * Math.PI / SWING_PERIOD * DT * 1.3, 'no jump');
  assert.equal(m.easing, false, 'under way: no more frames than the other looping things');
  let frames = 0;
  while (m.angle !== 0 || m.easing) {
    m.step(false, false, DT);
    assert.ok(++frames < 60);
  }
});

test('reduced motion: it hangs still, at once', () => {
  const m = new SwingMotion();
  for (let i = 0; i < 77; i++) m.step(true, false, DT);
  assert.notEqual(m.angle, 0);
  m.step(true, true, DT);
  assert.deepEqual([m.angle, m.easing], [0, false]);
  const never = new SwingMotion();
  for (let i = 0; i < 100; i++) { never.step(true, true, DT); assert.equal(never.angle, 0); }
});

test('the people stay on the bench: a point of the body moves exactly like the same point of the bench', () => {
  const plan = planOfficeRoom({ level: 6, facilities: new Set(FACILITY_IDS) }, 4);
  const beam = swingBeam(plan.facilities)!;
  for (const seat of facilitySpots(plan.facilities, 'swing')) {
    const person = new THREE.Group();
    const body = new THREE.Group();
    person.add(body);
    person.position.set(seat.x, SEAT_Y, seat.z);
    person.rotation.y = seat.rotationY;
    for (const angle of [0, 0.1, -0.17]) {
      swingBody(body, person.position, beam, angle);
      person.updateMatrixWorld(true);
      for (const p of [new THREE.Vector3(0, 0, 0), new THREE.Vector3(0.1, 0.3, 0.05)]) {
        const drawn = p.clone().applyMatrix4(body.matrixWorld);
        const onBench = p.clone().add(person.position).sub(new THREE.Vector3(beam.x, beam.y, beam.z)).applyMatrix4(swungBench(beam, angle));
        assert.ok(drawn.distanceTo(onBench) < 1e-9, `${angle}: ${drawn.toArray()} ${onBench.toArray()}`);
      }
    }
  }
});
