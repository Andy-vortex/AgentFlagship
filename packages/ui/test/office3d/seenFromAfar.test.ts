// What has to be recognised at the camera the office opens with, not in a close-up (block SW-FC-R): the drop of sweat is
// large enough, sleepers show their face, the fist of joy is up, and a folder is in the fist that carries it.
import assert from 'node:assert/strict';
import test, { afterEach } from 'node:test';
import { createElement } from 'react';
import * as THREE from 'three';
import { mountScene, type MountedScene } from '../fixtures/mountScene.ts';
import { officeProps } from '../fixtures/wholeOffice.ts';
import { notingContext } from './notingContext.ts';
import type { ScenePerson } from '../../src/office3d/scene/OfficeCanvas.tsx';
import { facilitySpots } from '../../src/office3d/logic/facilities.ts';
import type { Act } from '../../src/office3d/scene/acts.ts';
import { GESTURE_SECONDS, playGesture } from '../../src/office3d/scene/gestures.ts';

const { SceneRoot } = await import('../../src/office3d/scene/OfficeCanvas.tsx');

const [WIDTH, HEIGHT] = [1020, 716];
/** Hand of a person along the arm, in the arm's own frame, left arm (scene/dress.ts GRIP). */
const HAND = 0.262;
let mounted: MountedScene | null = null;
afterEach(async () => {
  await mounted?.unmount();
  mounted = null;
});

async function office(level: number, change: (p: ScenePerson, i: number) => Partial<ScenePerson>) {
  const base = officeProps({ level: level as never, full: false, there: 20 });
  const camera = new THREE.PerspectiveCamera(30, WIDTH / HEIGHT, 0.1, 80);
  const element = (more: typeof change) => createElement(SceneRoot, { ...base, insetTop: 58, reducedMotion: false, people: base.people.map((p, i) => ({ ...p, ...change(p, i), ...more(p, i) })) } as never);
  const m = mounted = await mountScene(element(() => ({})), { width: WIDTH, height: HEIGHT, camera, gl: canvas => new THREE.WebGLRenderer({ canvas, context: notingContext().context }) });
  for (let turns = 0; base.people.some(p => !m.scene.getObjectByName('person:' + p.id)?.getObjectByName('body-mesh')); turns++) {
    assert.ok(turns < 5000, 'the characters never came');
    await m.play(0.05);
    await new Promise(done => setImmediate(done));
  }
  await m.play(4);
  m.scene.updateMatrixWorld(true);
  camera.updateMatrixWorld();
  const of = (id: string) => m.scene.getObjectByName('person:' + id)!;
  return { base, camera, m, of, change: (more: typeof change) => m.render(element(more)) };
}

for (const level of [2, 6]) {
  test(`a drop of sweat is at least 13 pixels high and 7 wide at the opening camera, level ${level}`, async () => {
    const s = await office(level, (_, i) => ({ sweating: i < 6 }));
    const drops = s.m.scene.getObjectByName('ao-sweat') as THREE.InstancedMesh;
    const at = drops.geometry.getAttribute('position');
    const m = new THREE.Matrix4();
    const v = new THREE.Vector3();
    let seen = 0;
    // Every drop is small at the top and at the end of its run, so the largest within one run counts.
    const largest = { w: 0, h: 0 };
    for (let t = 0; t < 2.6; t += 0.2) {
      await s.m.play(0.2);
      s.m.scene.updateMatrixWorld(true);
      for (let n = 0; n < drops.count; n++) {
        drops.getMatrixAt(n, m);
        const box = new THREE.Box2();
        for (let i = 0; i < at.count; i++) {
          v.fromBufferAttribute(at, i).applyMatrix4(m).project(s.camera);
          box.expandByPoint(new THREE.Vector2((v.x * WIDTH) / 2, (v.y * HEIGHT) / 2));
        }
        largest.w = Math.max(largest.w, box.max.x - box.min.x);
        largest.h = Math.max(largest.h, box.max.y - box.min.y);
        seen++;
      }
    }
    assert.ok(seen > 0, 'nobody sweats');
    assert.ok(largest.h >= 13 && largest.w >= 7, `${largest.w.toFixed(1)} x ${largest.h.toFixed(1)}`);
    assert.ok(largest.h <= 24, 'a drop and not a balloon');
  });
}

