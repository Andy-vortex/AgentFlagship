import assert from 'node:assert/strict';
import test from 'node:test';
import * as THREE from 'three';
import { MAX_HANDOFFS } from '../../src/office3d/logic/handoff.ts';
import { hangFolder } from '../../src/office3d/scene/dress.ts';
import { chairParts, partsBatch } from '../../src/office3d/scene/instancing.ts';
import { hangingIn } from '../../src/office3d/scene/hanging.ts';
import { hangSweat } from '../../src/office3d/scene/sweat.ts';

/** What three.js compiles a program by, of all that is set here. */
function setup(mesh: THREE.InstancedMesh) {
  const m = mesh.material as THREE.MeshStandardMaterial;
  return [mesh.isInstancedMesh, mesh.instanceColor, m.type, m.vertexColors, m.flatShading, m.transparent, m.alphaTest, m.map, m.side, m.fog, m.toneMapped, m.defines];
}
const batchOf = (scene: THREE.Object3D, name: string) => scene.getObjectByName(name) as THREE.InstancedMesh;

test('folders and drops bring no shader program: they are set up like the instances of the furniture, faces and all', () => {
  const scene = new THREE.Scene();
  const folder = hangFolder(scene, new THREE.Object3D());
  const drop = hangSweat(scene, new THREE.Object3D());
  const chairs = partsBatch(chairParts(), 1);
  for (const name of ['ao-folder', 'ao-sweat']) {
    const mesh = batchOf(scene, name);
    assert.deepEqual(setup(mesh), setup(chairs.meshes[0]), name);
    assert.equal(mesh.castShadow || mesh.receiveShadow, false);
    const { position, normal, color } = mesh.geometry.attributes;
    assert.ok(color && !mesh.geometry.index);
    // Each corner has the normal of its own triangle: the look of flat shading.
    const [a, b, c, n] = [0, 1, 2, 3].map(() => new THREE.Vector3());
    for (let i = 0; i < position.count; i += 3) {
      [a, b, c].forEach((v, k) => v.fromBufferAttribute(position, i + k));
      const face = b.clone().sub(a).cross(c.clone().sub(a));
      if (face.length() < 1e-9) continue;
      face.normalize();
      for (let k = 0; k < 3; k++) assert.ok(n.fromBufferAttribute(normal, i + k).distanceTo(face) < 1e-3, `${name} ${i}`);
    }
  }
  assert.equal(batchOf(scene, 'ao-folder').geometry.getAttribute('position').count / 3, 12, 'a box');
  chairs.dispose();
  folder.remove();
  drop.remove();
});

test('how many hang there, and how many the last picture had: none of what is out of view', () => {
  const scene = new THREE.Scene();
  assert.deepEqual(hangingIn(scene, 'ao-sweat'), { count: 0, drawn: 0 });
  const drops = [0, 1].map(() => hangSweat(scene, new THREE.Object3D()));
  drops[0].move(null, 0);
  drops[1].move(null, 0);
  const batch = batchOf(scene, 'ao-sweat');
  const drawBatch = () => batch.onBeforeRender(null as never, scene, null as never, batch.geometry, batch.material as THREE.Material, null as never);
  scene.updateMatrixWorld();
  assert.deepEqual(hangingIn(scene, 'ao-sweat'), { count: 2, drawn: 0 });
  drawBatch();
  assert.deepEqual(hangingIn(scene, 'ao-sweat'), { count: 2, drawn: 2 });
  scene.updateMatrixWorld();
  assert.deepEqual(hangingIn(scene, 'ao-sweat'), { count: 2, drawn: 0 }, 'the next picture did not have them');
  drops.forEach(d => d.remove());
});

test('one batch a scene, each thing where its bone is, never more than there is room for, and nothing left after the last', () => {
  const scene = new THREE.Scene();
  const elsewhere = new THREE.Scene();
  const person = new THREE.Object3D();
  const arm = new THREE.Object3D();
  person.position.set(3, 0, 1);
  person.rotation.y = Math.PI / 2;
  arm.position.set(0, 0.5, 0.2);
  person.add(arm);
  scene.add(person);
  const folders = Array.from({ length: MAX_HANDOFFS + 1 }, () => hangFolder(scene, arm));
  const other = hangFolder(elsewhere, new THREE.Object3D());
  const batch = batchOf(scene, 'ao-folder');
  assert.equal(scene.children.filter(o => o.name === 'ao-folder').length, 1);
  assert.notEqual(batchOf(elsewhere, 'ao-folder'), batch);
  folders[0].matrix.makeTranslation(0, 0, 0.1);
  scene.updateMatrixWorld();
  assert.equal(batch.count, MAX_HANDOFFS);
  const m = new THREE.Matrix4();
  batch.getMatrixAt(0, m);
  assert.ok(new THREE.Vector3().setFromMatrixPosition(m).distanceTo(new THREE.Vector3(3.3, 0.5, 1)) < 1e-6);
  assert.ok(batch.boundingSphere!.containsPoint(new THREE.Vector3(3.3, 0.5, 1)));
  // It goes along with the person in the same picture.
  person.position.x = 5;
  scene.updateMatrixWorld();
  batch.getMatrixAt(0, m);
  assert.ok(Math.abs(m.elements[12] - 5.3) < 1e-6);
  for (const f of folders) f.shown = false;
  scene.updateMatrixWorld();
  assert.equal(batch.visible, false, 'no draw call when there is nothing to see');
  let freed = 0;
  for (const o of [batch, batch.geometry, batch.material as THREE.Material]) (o as THREE.EventDispatcher<{ dispose: object }>).addEventListener('dispose', () => { freed++; });
  folders[0].remove();
  folders[0].remove();
  assert.equal(freed, 0);
  for (const f of folders) f.remove();
  assert.equal(freed, 3);
  assert.equal(batchOf(scene, 'ao-folder'), undefined);
  other.remove();
});
