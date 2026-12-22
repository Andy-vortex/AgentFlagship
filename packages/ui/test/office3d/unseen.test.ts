// scene/unseen.ts (block K6): faces that point straight down are left to the shadow map.
import assert from 'node:assert/strict';
import test from 'node:test';
import * as THREE from 'three';
import { ORBIT_LIMITS } from '../../src/office3d/logic/cameraControl.ts';
import { chairParts, partsBatch } from '../../src/office3d/scene/instancing.ts';
import { DOWN_DEG, hideDownFaces, wholeShadow } from '../../src/office3d/scene/unseen.ts';

const FOV = 30;

test('no angle of the camera shows a face within the limit: the flattest ray of the picture still goes down steeper', () => {
  const flattest = 90 - (ORBIT_LIMITS.maxPolar * 180) / Math.PI - FOV / 2;
  assert.ok(flattest > DOWN_DEG, `${flattest}° down at least, ${DOWN_DEG}° left out`);
  // And so for every direction: a normal at the limit against every ray at the flattest.
  const tilt = (DOWN_DEG * Math.PI) / 180;
  const ray = (flattest * Math.PI) / 180;
  for (let turn = 0; turn < 360; turn += 5) {
    const t = (turn * Math.PI) / 180;
    const normal = new THREE.Vector3(Math.sin(tilt), -Math.cos(tilt), 0);
    assert.ok(normal.dot(new THREE.Vector3(Math.cos(ray) * Math.cos(t), -Math.sin(ray), Math.cos(ray) * Math.sin(t))) > 0, `${turn}°: seen from behind only`);
  }
});

test('the picture draws everything but the underside, the shadow map all of it, and nothing is lost', () => {
  const corners = (g: THREE.BufferGeometry, from: number, to: number) => {
    const p = g.getAttribute('position');
    const triangles: string[] = [];
    for (let i = from; i < to; i += 3) triangles.push([0, 1, 2].map(k => { const v = g.index!.getX(i + k); return [p.getX(v), p.getY(v), p.getZ(v)].join(); }).join(' '));
    return triangles;
  };
  const box = new THREE.BoxGeometry(1, 0.1, 1);
  const before = corners(box, 0, 36);
  assert.equal(hideDownFaces(box), 2);
  assert.deepEqual([...corners(box, 0, 36)].sort(), [...before].sort(), 'the same twelve triangles');
  assert.equal(box.drawRange.count, 30);
  assert.ok(corners(box, 30, 36).every(t => t.split(' ').every(c => Number(c.split(',')[1]) < 0)), 'the two left out are the underside');
  assert.ok(!corners(box, 0, 30).some(t => t.split(' ').every(c => Number(c.split(',')[1]) < 0)));

  const mesh = new THREE.Mesh(box);
  wholeShadow(mesh);
  const call = (hook: 'onBeforeShadow' | 'onAfterShadow') => (mesh[hook] as unknown as (...a: unknown[]) => void)(null, mesh, null, null, box, null, null);
  call('onBeforeShadow');
  assert.equal(box.drawRange.count, Infinity, 'while the shadow is drawn');
  call('onAfterShadow');
  assert.equal(box.drawRange.count, 30, 'and the picture as before');
});

test('a second time changes nothing, and what has no underside is drawn whole', () => {
  const box = new THREE.BoxGeometry(1, 1, 1);
  hideDownFaces(box);
  const index = Array.from(box.index!.array);
  assert.equal(hideDownFaces(box), 2);
  assert.deepEqual(Array.from(box.index!.array), index);
  const plane = new THREE.PlaneGeometry(1, 1);
  assert.equal(hideDownFaces(plane), 0);
  assert.equal(plane.drawRange.count, Infinity);
});

test('the batches of the room do it: a chair is drawn without its undersides and casts its whole shadow', () => {
  const batch = partsBatch(chairParts(), 1);
  const cut = batch.meshes.filter(m => m.geometry.drawRange.count !== Infinity);
  assert.ok(cut.length > 0);
  for (const m of cut) {
    const all = m.geometry.index!.count;
    assert.ok(m.geometry.drawRange.count < all);
    (m.onBeforeShadow as unknown as (...a: unknown[]) => void)(null, m, null, null, m.geometry, null, null);
    assert.equal(m.geometry.drawRange.count, Infinity);
  }
  batch.dispose();
});
