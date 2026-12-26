// scene/lampGlow.ts: the lamps among the placed furniture shine when the lamps are on, and cost two meshes in all and
// no material of a new kind.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import * as THREE from 'three';
import { MADE_MODELS, SEASON_MODELS, type MadeModel } from '../../src/office3d/logic/furniture.ts';
import type { PieceView } from '../../src/office3d/scene/instancing.ts';
import { SHINING, lampGlow } from '../../src/office3d/scene/lampGlow.ts';
import { madeGeometry } from '../../src/office3d/scene/madeFurniture.ts';
import { ModelCache } from '../../src/office3d/scene/modelCache.ts';

const LAMPS = [SEASON_MODELS.pumpkins, SEASON_MODELS.moonLamp, SEASON_MODELS.lanternStand];
const piece = (model: string, x = 0, z = 0, rotationY = 0, scale = 1): PieceView => ({ id: model + x, model, at: { x, y: 0, z, rotationY }, scale });
const boxOf = (g: THREE.BufferGeometry) => { g.computeBoundingBox(); return g.boundingBox!; };
const count = (g: THREE.BufferGeometry) => g.getAttribute('position').count / 3;

test('the pumpkins, the moon lamp and the lanterns shine, and nothing else does', () => {
  assert.deepEqual(Object.keys(SHINING).sort(), [...LAMPS].sort());
  for (const model of LAMPS) {
    const made = lampGlow([piece(model)])!;
    assert.ok(count(made.glow) >= 8 && count(made.glow) <= 400, `${model}: ${count(made.glow)}`);
    assert.ok(count(made.halo) >= 4 && count(made.halo) <= 8, `${model}: ${count(made.halo)}`);
    // A light on the floor and one or two around the lamp itself.
    const box = boxOf(made.halo);
    assert.ok(box.min.y < 0.03 && box.max.y > 0.25, `${model}: ${box.min.y}..${box.max.y}`);
    const c = made.glow.getAttribute('color');
    let brightest = 0;
    for (let i = 0; i < c.count; i++) brightest = Math.max(brightest, c.getX(i));
    assert.ok(brightest > 0.7, `${model}: ${brightest}`);
  }
  assert.equal(lampGlow([piece(MADE_MODELS.teddy), piece(SEASON_MODELS.gifts)]), null);
  assert.equal(lampGlow([]), null);
});

test('what shines lies on the very faces of the furniture, wherever it stands, however it is turned and scaled', async () => {
  const cache = new ModelCache('http://127.0.0.1:3001');
  for (const model of LAMPS) {
    const [x, z, turn, scale] = [2.5, -1.25, 90, 0.8];
    const { offset } = await cache.load(model);
    const whole = madeGeometry(model as MadeModel).toNonIndexed();
    whole.applyMatrix4(new THREE.Matrix4().makeTranslation(offset.x, offset.y, offset.z));
    whole.applyMatrix4(new THREE.Matrix4().compose(new THREE.Vector3(x, 0, z), new THREE.Quaternion().setFromAxisAngle(new THREE.Vector3(0, 1, 0), (turn * Math.PI) / 180), new THREE.Vector3(scale, scale, scale)));
    const key = (p: THREE.BufferAttribute | THREE.InterleavedBufferAttribute, i: number) => [p.getX(i), p.getY(i), p.getZ(i)].map(v => Math.round(v * 2000)).join();
    const corners: number[][] = [];
    const at = whole.getAttribute('position');
    for (let i = 0; i < at.count; i++) corners.push([at.getX(i), at.getY(i), at.getZ(i)]);
    const { glow } = lampGlow([piece(model, x, z, turn, scale)])!;
    const own = glow.getAttribute('position');
    for (let i = 0; i < own.count; i++) {
      const [a, b, c] = [own.getX(i), own.getY(i), own.getZ(i)];
      assert.ok(corners.some(p => Math.hypot(p[0] - a, p[1] - b, p[2] - c) < 1e-4), `${model}: ${key(own, i)} is no corner of it`);
    }
  }
  cache.dispose();
});

test('all lamps together are one pair of geometries, made anew for every room', () => {
  const pieces = LAMPS.map((m, i) => piece(m, i));
  const [a, b] = [lampGlow(pieces)!, lampGlow(pieces)!];
  assert.equal(count(a.glow), LAMPS.reduce((n, m) => n + count(lampGlow([piece(m)])!.glow), 0));
  assert.notEqual(a.glow, b.glow, 'each room frees its own');
  assert.deepEqual([...a.glow.getAttribute('position').array], [...b.glow.getAttribute('position').array]);
});

test('the room draws them by night only, with the two kinds of material the lamps of the light decor have', () => {
  const read = (file: string) => readFileSync(new URL('../../src/office3d/scene/' + file, import.meta.url), 'utf8');
  assert.match(read('Room.tsx'), /<LampGlow pieces=\{pieces\} lamps=\{light\.lamps\} theme=\{theme\} \/>/);
  const layer = read('DecorLayer.tsx');
  assert.match(layer, /return parts && lamps > 0 \? <LitLamps/);
  // One halo material for both, and the shining parts plain and opaque like the lamps' own: no new shader program.
  assert.equal(layer.match(/lightMaterial\('added', picture\)/g)?.length, 1);
  assert.equal(layer.match(/lightMaterial\('solid'\)/g)?.length, 1);
  assert.equal(layer.match(/<Halos /g)?.length, 2);
  const lit = layer.slice(layer.indexOf('function LitLamps'));
  assert.match(lit, /<Bulbs geometry=\{parts\.glow\} lamps=\{lamps\} theme=\{theme\} over \/>/);
  assert.match(layer, /over \? \{ polygonOffset: true, polygonOffsetFactor: -2, polygonOffsetUnits: -4 \} : null/);
});
