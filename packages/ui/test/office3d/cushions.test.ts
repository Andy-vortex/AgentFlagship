// scene/cushions.ts: what the four cushions of the catalog look like. The pack's stood on edge like boards.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import * as THREE from 'three';
import type { WorldCatalog } from '@agent-office/shared';
import { FIT_OVERHANG, fitScale, furnitureModelOf } from '../../src/office3d/logic/catalogArt.ts';
import { CUSHION_MODELS, isAllowedModelPath, isMadeModel } from '../../src/office3d/logic/furniture.ts';
import { CELL } from '../../src/office3d/logic/officePlan.ts';
import { leanGeometry } from '../../src/office3d/scene/leanMesh.ts';
import { madeGeometry } from '../../src/office3d/scene/madeFurniture.ts';

const CATALOG = JSON.parse(readFileSync(new URL('../../../../crates/kernel/assets/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;
const SOLD = CATALOG.items.filter(i => i.category === 'furniture' && /pillow/.test(i.id));

test('every cushion of the shop lies on the floor: wide and long, low, its broad side up, inside its own cell', () => {
  assert.equal(SOLD.length, 4);
  assert.deepEqual(SOLD.map(i => furnitureModelOf(i.assetKey)).sort(), Object.values(CUSHION_MODELS).sort());
  for (const item of SOLD) {
    const model = furnitureModelOf(item.assetKey)!;
    const g = madeGeometry(model as Parameters<typeof madeGeometry>[0]);
    g.computeBoundingBox();
    const size = g.boundingBox!.getSize(new THREE.Vector3());
    assert.ok(Math.abs(g.boundingBox!.min.y) < 0.004, `${item.id} touches the floor: ${g.boundingBox!.min.y}`);
    assert.ok(size.y < 0.45 * Math.min(size.x, size.z) && size.y > 0.08, `${item.id}: ${size.toArray()} lies and is plump`);
    const scale = fitScale(model, item.footprint!, CELL);
    assert.ok(scale > 0.9 && Math.max(size.x, size.z) * scale <= CELL + 2 * FIT_OVERHANG + 1e-9, `${item.id} fits its own cell nearly as large as it is drawn: ${scale}`);
    // Seen from above it is by far larger than seen from the front or from the side.
    const at = g.getAttribute('position');
    const n = new THREE.Vector3();
    const seen = [0, 0, 0];
    for (let i = 0; i < at.count; i += 3) {
      const t = new THREE.Triangle(...([0, 1, 2].map(k => new THREE.Vector3().fromBufferAttribute(at, i + k)) as [THREE.Vector3, THREE.Vector3, THREE.Vector3]));
      const area = t.getArea();
      t.getNormal(n).toArray().forEach((v, k) => { seen[k] += Math.max(0, v) * area; });
    }
    assert.ok(seen[1] > 2 * Math.max(seen[0], seen[2]), `${item.id}: ${seen} from the side, from above, from the front`);
  }
});

test('the four differ in shape or colour, cost little, have a simpler half on the floor and need no file', () => {
  const looks = new Set<string>();
  for (const model of Object.values(CUSHION_MODELS)) {
    const full = madeGeometry(model);
    const lean = leanGeometry(madeGeometry(model), model);
    const count = (g: THREE.BufferGeometry) => (g.index?.count ?? g.getAttribute('position').count) / 3;
    assert.ok(count(full) >= 100 && count(full) <= 150 && count(lean) <= count(full), `${model}: ${count(full)} -> ${count(lean)}`);
    const colours = new Set<string>();
    const c = full.getAttribute('color');
    for (let i = 0; i < c.count; i++) colours.add(new THREE.Color().fromBufferAttribute(c, i).getHexString());
    assert.ok(colours.size >= 3, `${model} has a pattern: ${[...colours]}`);
    full.computeBoundingBox();
    looks.add([...full.boundingBox!.getSize(new THREE.Vector3()).toArray().map(v => v.toFixed(2)), [...colours][0]].join());
    assert.ok(isMadeModel(model) && !isAllowedModelPath(model), model);
  }
  assert.equal(looks.size, 4);
});
