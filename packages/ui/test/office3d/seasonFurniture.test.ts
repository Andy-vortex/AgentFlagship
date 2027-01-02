// Block SW-E: the furniture of a time of the year stands on the floor, is cheap enough for the room and is sold with
// dates. Its size, its fit and its single draw call are checked with all other furniture in furnitureFit.test.ts.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import * as THREE from 'three';
import type { WorldCatalog } from '@agent-office/shared';
import { furnitureModelOf } from '../../src/office3d/logic/catalogArt.ts';
import { MADE_MODELS, SEASON_MODELS, isAllowedModelPath, isMadeModel, isSeasonModel } from '../../src/office3d/logic/furniture.ts';
import { leanGeometry } from '../../src/office3d/scene/leanMesh.ts';
import { madeGeometry } from '../../src/office3d/scene/madeFurniture.ts';

const CATALOG = JSON.parse(readFileSync(new URL('../../../../crates/kernel/assets/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;

test('each seasonal piece stands on the floor and has 200 to 700 triangles, all nine together at most 4,800', () => {
  let all = 0;
  for (const model of Object.values(SEASON_MODELS)) {
    const g = leanGeometry(madeGeometry(model));
    g.computeBoundingBox();
    const box = g.boundingBox!;
    const triangles = g.index!.count / 3;
    assert.ok(Math.abs(box.min.y) < 0.006, `${model} stands on the floor: ${box.min.y}`);
    assert.ok(box.max.y > 0.2 && box.max.y < 1, `${model}: ${box.max.y} high, a wall is 1.25`);
    assert.ok(triangles >= 200 && triangles <= 700, `${model}: ${triangles} triangles`);
    assert.equal(g.getAttribute('uv'), undefined, `${model}: coloured per corner, no texture`);
    const colours = new Set(Array.from({ length: g.getAttribute('color').count }, (_, i) => new THREE.Color().fromBufferAttribute(g.getAttribute('color'), i).getHex()));
    assert.ok(colours.size >= 3, `${model}: ${colours.size} colours`);
    all += triangles;
  }
  assert.ok(all <= 4_800, `all together ${all}`);
});

test('the pumpkin\'s glowing face looks to the front', () => {
  const g = madeGeometry(SEASON_MODELS.pumpkins).toNonIndexed();
  const [position, color] = [g.getAttribute('position'), g.getAttribute('color')];
  const glow = new THREE.Color('#ffd95e');
  let [front, back] = [0, 0];
  for (let i = 0; i < position.count; i += 3) {
    const c = new THREE.Color().fromBufferAttribute(color, i);
    if (Math.abs(c.r - glow.r) + Math.abs(c.g - glow.g) + Math.abs(c.b - glow.b) > 0.02) continue;
    const [a, b, d] = [0, 1, 2].map(k => new THREE.Vector3().fromBufferAttribute(position, i + k));
    const z = b.sub(a).cross(d.sub(a)).z / 2;
    if (z > 0) front += z; else back -= z;
  }
  assert.ok(front > 0.005 && back < front * 0.05, `${front} to the front, ${back} to the back`);
});

test('every seasonal piece is sold, only in its season, and is drawn by code without a file', () => {
  const drawn = CATALOG.items.filter(i => i.category === 'furniture' && isSeasonModel(furnitureModelOf(i.assetKey)));
  assert.deepEqual(drawn.map(i => furnitureModelOf(i.assetKey)!).sort(), Object.values(SEASON_MODELS).sort());
  for (const item of drawn) assert.ok(item.availability, `${item.id} has a season`);
  assert.deepEqual(CATALOG.items.filter(i => i.category === 'furniture' && i.availability).map(i => i.id), drawn.map(i => i.id));
  for (const model of Object.values(SEASON_MODELS)) assert.ok(isMadeModel(model) && !isAllowedModelPath(model), model);
  assert.ok(!isSeasonModel(MADE_MODELS.teddy) && !isSeasonModel(null));
});
