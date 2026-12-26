// Block U9: plants move a little in the air, their pots do not, and a plant of ours grows with the days.
import assert from 'node:assert/strict';
import test from 'node:test';
import * as THREE from 'three';
import { FURNITURE_MODELS } from '../../src/office3d/logic/furniture.ts';
import { gridPieces, type FurnitureRow } from '../../src/office3d/logic/companyFurniture.ts';
import { isPlant, plantSize } from '../../src/office3d/logic/plants.ts';
import { mergePieces } from '../../src/office3d/scene/placedFurniture.ts';
import { MOST_LEAN, lean, leaning, leanRanges, type PlantRange } from '../../src/office3d/scene/sway.ts';

const DAY = 86_400_000;

test('a lean is small, always moving, and different from plant to plant', () => {
  let most = 0;
  for (let t = 0; t < 60; t += 0.1) for (const seed of [0, 1.9, 3.8]) most = Math.max(most, Math.abs(lean(t, seed).x), Math.abs(lean(t, seed).z));
  assert.ok(most > MOST_LEAN * 0.8 && most <= MOST_LEAN + 1e-9);
  assert.notDeepEqual(lean(3, 0), lean(3, 1.9));
  const m = leaning(new THREE.Matrix4().makeTranslation(2, 0.4, 1), 3, 1);
  assert.deepEqual(new THREE.Vector3(0, 0, 0).applyMatrix4(m).toArray(), [2, 0.4, 1], 'the foot stays');
  const top = new THREE.Vector3(0, 0.6, 0).applyMatrix4(m);
  assert.ok(top.y === 1 && Math.hypot(top.x - 2, top.z - 1) > 0.001);
});

test('in a quarter of the room only the plants move, around where they stand, and only their part is sent again', () => {
  const box = new THREE.BoxGeometry(0.2, 0.6, 0.2).translate(0, 0.3, 0).toNonIndexed();
  box.deleteAttribute('uv');
  // A baked model has its colours in its corners (instancing.ts bakeModel); the simple version seen from afar reads them.
  box.setAttribute('color', new THREE.BufferAttribute(new Float32Array(box.getAttribute('position').count * 3).fill(1), 3));
  const at = (x: number) => ({ x, y: 0, z: 1, rotationY: 0 });
  const [g] = mergePieces([
    { id: 'a', model: FURNITURE_MODELS.bookcaseOpen, at: at(1), scale: 1 }, { id: 'b', model: FURNITURE_MODELS.pottedPlant, at: at(2), scale: 1 },
  ], new Map([[FURNITURE_MODELS.bookcaseOpen, box], [FURNITURE_MODELS.pottedPlant, box]]));
  const plants = g.userData.plants as PlantRange[];
  assert.deepEqual(plants.map(p => [p.start, p.count, p.foot]), [[36, 36, 0]]);
  const position = g.getAttribute('position') as THREE.BufferAttribute;
  const rest = Float32Array.from(position.array);
  leanRanges(position, rest, plants, 2.2);
  let moved = 0;
  for (let i = 0; i < position.count; i++) {
    const d = Math.abs(position.array[i * 3] - rest[i * 3]);
    if (i < 36 || rest[i * 3 + 1] < 1e-6) assert.ok(d < 1e-6, `corner ${i}`);
    else moved += d > 1e-5 ? 1 : 0;
    assert.equal(position.array[i * 3 + 1], rest[i * 3 + 1]);
  }
  assert.ok(moved >= 12);
  assert.deepEqual(position.updateRanges, [{ start: 108, count: 108 }]);
});

test('a potted plant has three sizes: new, after a week, after a month; other furniture never changes', () => {
  assert.deepEqual([0, 6.9, 7, 29, 30, 400].map(d => plantSize(d * DAY)), [0.72, 0.72, 0.86, 0.86, 1, 1]);
  assert.equal(plantSize(-5), 0.72, 'a clock set back');
  const row = (model: string): FurnitureRow => ({
    ownedId: 'own_1', item: {} as FurnitureRow['item'], model: model as FurnitureRow['model'], footprint: { w: 1, d: 1 }, placement: { ownedId: 'own_1', col: 1, row: 1, turns: 0 }, problem: null, since: 0,
  });
  const size = (model: string, now?: number) => gridPieces([row(model)], { origin: { x: 0, z: 0 }, cell: 0.4 }, now)[0].scale;
  const grown = size(FURNITURE_MODELS.pottedPlant);
  assert.ok(Math.abs(size(FURNITURE_MODELS.pottedPlant, 0) - grown * 0.72) < 1e-9);
  assert.equal(size(FURNITURE_MODELS.pottedPlant, 31 * DAY), grown);
  assert.equal(size(FURNITURE_MODELS.bookcaseOpen, 0), size(FURNITURE_MODELS.bookcaseOpen, 99 * DAY));
  assert.ok(isPlant(FURNITURE_MODELS.plantSmall3) && !isPlant(FURNITURE_MODELS.bookcaseOpen));
});
