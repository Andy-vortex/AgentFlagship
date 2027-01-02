// Block WU4: every catalog furniture item is drawn with a model that stands inside its cells, the counter
// machines stand on a kitchen cabinet, and every model is baked into one geometry (one draw call per pass).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { CATALOG_COUNTS } from '../fixtures/catalogCounts.ts';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import type { WorldCatalog } from '@agent-office/shared';
import {
  CABINET_MODEL, FIT_OVERHANG, FLAT_HEIGHT, FURNITURE_ALIASES, FURNITURE_BY_ASSET_KEY, FURNITURE_MODEL_SIZE, ON_CABINET,
  fitScale, furnitureModelOf, furnitureScale,
} from '../../src/office3d/logic/catalogArt.ts';
import { gridPieces, type FurnitureRow } from '../../src/office3d/logic/companyFurniture.ts';
import { CUSHION_MODELS, FURNITURE_MODELS, MADE_MODELS, SEASON_MODELS, isMadeModel } from '../../src/office3d/logic/furniture.ts';
import { bakeModel, modelBatch } from '../../src/office3d/scene/instancing.ts';
import { madeScene } from '../../src/office3d/scene/madeFurniture.ts';

const CATALOG = JSON.parse(readFileSync(new URL('../../../../crates/kernel/assets/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;
const FURNITURE = CATALOG.items.filter(i => i.category === 'furniture');
const CELL = 0.4;

async function load(path: string): Promise<THREE.Group> {
  if (isMadeModel(path)) return madeScene(path);
  const buf = readFileSync(new URL('../../public' + path, import.meta.url));
  const gltf = await new GLTFLoader().parseAsync(buf.buffer.slice(buf.byteOffset, buf.byteOffset + buf.byteLength), '');
  return gltf.scene;
}

/** The models a catalog item or a grid piece is drawn with. */
const DRAWN = [...new Set([...Object.values(FURNITURE_BY_ASSET_KEY), CABINET_MODEL])];

test('W1: the size table is each model file\'s bounding box at scale 1, for every model a catalog item or grid piece uses', async () => {
  for (const model of DRAWN) {
    assert.ok(Object.hasOwn(FURNITURE_MODEL_SIZE, model), 'size missing for ' + model);
    const size = new THREE.Box3().setFromObject(await load(model)).getSize(new THREE.Vector3());
    const want = FURNITURE_MODEL_SIZE[model];
    assert.ok(Math.abs(size.x - want.w) <= 0.001 && Math.abs(size.y - want.h) <= 0.001 && Math.abs(size.z - want.d) <= 0.001,
      `${model}: file ${size.x.toFixed(3)} x ${size.y.toFixed(3)} x ${size.z.toFixed(3)}, table ${JSON.stringify(want)}`);
  }
  for (const model of Object.keys(FURNITURE_MODEL_SIZE)) assert.ok(isMadeModel(model) || Object.values(FURNITURE_MODELS).includes(model as never), 'not a drawable model: ' + model);
});

test('W2: all catalog furniture items are drawn, inside their cells (plus the overhang), never larger than usual nor tiny', () => {
  assert.equal(FURNITURE.length, CATALOG_COUNTS.furniture);
  let smallest = Infinity;
  for (const item of FURNITURE) {
    const model = furnitureModelOf(item.assetKey);
    assert.ok(model, 'no model for ' + item.id);
    const fp = item.footprint!;
    const s = fitScale(model, fp, CELL);
    const size = FURNITURE_MODEL_SIZE[model];
    assert.ok(s <= furnitureScale(model) + 1e-12, `${item.id}: larger than usual`);
    if (size.h * furnitureScale(model) < FLAT_HEIGHT) continue; // rugs lie over the cell edges
    assert.ok(size.w * s <= fp.w * CELL + 2 * FIT_OVERHANG + 1e-9, `${item.id}: ${(size.w * s).toFixed(3)} wide in ${fp.w} cells`);
    assert.ok(size.d * s <= fp.d * CELL + 2 * FIT_OVERHANG + 1e-9, `${item.id}: ${(size.d * s).toFixed(3)} deep in ${fp.d} cells`);
    smallest = Math.min(smallest, s / furnitureScale(model));
  }
  assert.ok(smallest >= 0.6, 'a model was shrunk to ' + smallest.toFixed(3));
  // The 12 pieces drawn before this block look exactly as before.
  for (const id of ['furniture.plant-small', 'furniture.books', 'furniture.coat-rack', 'furniture.kitchen-bar', 'furniture.floor-lamp',
    'furniture.table-lamp', 'furniture.laptop', 'furniture.rug-round', 'furniture.speaker', 'furniture.television', 'furniture.trashcan', 'furniture.teddy-bear']) {
    const item = FURNITURE.find(i => i.id === id)!;
    const model = furnitureModelOf(item.assetKey)!;
    assert.equal(fitScale(model, item.footprint!, CELL), furnitureScale(model), id);
  }
});

test('W3: the long sofa is the long design sofa; the corner sofa and the chaise have two by two cells of their own', () => {
  assert.deepEqual(FURNITURE_ALIASES, {
    'furniture.lounge-sofa-long.default': FURNITURE_MODELS.loungeDesignSofa,
    'furniture.bear.default': MADE_MODELS.teddy,
    'furniture.table-cross.default': MADE_MODELS.meetingTable,
    'furniture.plaque.gold': MADE_MODELS.plaque,
    'furniture.sign.gold': MADE_MODELS.goldenSign,
    'furniture.statue.gold': MADE_MODELS.statue,
    'furniture.lantern-stand.red': SEASON_MODELS.lanternStand,
    'furniture.kumquat.new-year': SEASON_MODELS.kumquat,
    'furniture.moon-lamp.rabbit': SEASON_MODELS.moonLamp,
    'furniture.christmas-tree.green': SEASON_MODELS.christmasTree,
    'furniture.gifts.pile': SEASON_MODELS.gifts,
    'furniture.beach-set.coral': SEASON_MODELS.beachSet,
    'furniture.pool.pink': SEASON_MODELS.pool,
    'furniture.cherry-tree.pink': SEASON_MODELS.cherryTree,
    'furniture.pumpkins.carved': SEASON_MODELS.pumpkins,
    'furniture.pillow.default': CUSHION_MODELS.pillow,
    'furniture.pillow-blue.default': CUSHION_MODELS.pillowBlue,
    'furniture.pillow-long.default': CUSHION_MODELS.pillowLong,
    'furniture.pillow-blue-long.default': CUSHION_MODELS.pillowBlueLong,
  });
  assert.equal(furnitureModelOf('furniture.lounge-sofa-long.default'), FURNITURE_MODELS.loungeDesignSofa);
  for (const [id, file] of [['furniture.corner-sofa', 'loungeSofaCorner'], ['furniture.chaise-sofa', 'loungeSofaLong']]) {
    const item = FURNITURE.find(i => i.id === id)!;
    assert.deepEqual([furnitureModelOf(item.assetKey), item.footprint], [`/models/furniture/${file}.glb`, { w: 2, d: 2 }]);
  }
});

test('W4: a counter machine stands on a kitchen cabinet in the same cell; other pieces are one piece', () => {
  const plan = { origin: { x: -3.6, z: -2.2 }, cell: CELL };
  const row = (ownedId: string, itemId: string, turns: number): FurnitureRow => {
    const item = FURNITURE.find(i => i.id === itemId)!;
    return { ownedId, item, model: furnitureModelOf(item.assetKey), footprint: item.footprint!, placement: { ownedId, col: 3, row: 4, turns }, problem: null };
  };
  assert.deepEqual([...ON_CABINET].sort(), [
    FURNITURE_MODELS.kitchenCoffeeMachine, FURNITURE_MODELS.kitchenMicrowave, FURNITURE_MODELS.radio,
    FURNITURE_MODELS.kitchenBlender, FURNITURE_MODELS.toaster, FURNITURE_MODELS.televisionVintage, FURNITURE_MODELS.speakerSmall,
  ].sort());
  for (const id of ['furniture.coffee-machine', 'furniture.microwave', 'furniture.radio', 'furniture.blender', 'furniture.toaster', 'furniture.vintage-television', 'furniture.small-speaker']) {
    const pieces = gridPieces([row('own_1', id, 1)], plan);
    assert.equal(pieces.length, 2, id);
    const [cabinet, machine] = pieces;
    assert.equal(cabinet.model, CABINET_MODEL);
    assert.equal(cabinet.id, 'grid:own_1:cabinet');
    assert.equal(cabinet.at.y, 0);
    assert.equal(machine.id, 'grid:own_1');
    assert.equal(machine.at.x, cabinet.at.x);
    assert.equal(machine.at.z, cabinet.at.z);
    assert.equal(machine.at.rotationY, cabinet.at.rotationY);
    assert.ok(Math.abs(machine.at.y - FURNITURE_MODEL_SIZE[CABINET_MODEL].h * cabinet.scale) <= 0.001, id + ' sits on the cabinet top');
  }
  const sofa = gridPieces([row('own_2', 'furniture.lounge-sofa', 0)], plan);
  assert.equal(sofa.length, 1);
  assert.equal(sofa[0].scale, fitScale(FURNITURE_MODELS.loungeSofa, { w: 2, d: 1 }, CELL));
  assert.ok(sofa[0].scale < 1, 'the 0.98 wide sofa is made to fit two cells');
});

test('W6: a rug at the edge of the office lies on the floor whole, elsewhere just where it was put; other pieces do not move', () => {
  const plan = { origin: { x: -3.6, z: -2.2 }, cell: CELL, gridCols: 18, gridRows: 14 };
  const put = (id: string, col: number, row: number, turns: number, grid: Parameters<typeof gridPieces>[1] = plan) => {
    const item = FURNITURE.find(i => i.id === id)!;
    return gridPieces([{ ownedId: 'own_1', item, model: furnitureModelOf(item.assetKey), footprint: item.footprint!, placement: { ownedId: 'own_1', col, row, turns }, problem: null }], grid)[0];
  };
  const { origin, cell } = plan;
  for (const id of ['furniture.rug-round', 'furniture.rug-rectangle', 'furniture.rug-circle', 'furniture.rug-square', 'furniture.doormat']) {
    const { w: cols } = FURNITURE.find(i => i.id === id)!.footprint!;
    for (const turns of [0, 1, 2, 3]) for (const [col, row] of [[0, 0], [18 - cols, 14 - cols], [0, 14 - cols], [18 - cols, 0], [8, 6]]) {
      const p = put(id, col, row, turns);
      const size = FURNITURE_MODEL_SIZE[p.model];
      const [w, d] = (turns % 2 ? [size.d, size.w] : [size.w, size.d]).map(v => (v * p.scale) / 2);
      const at = `${id} at ${col}, ${row}, turned ${turns}`;
      assert.ok(p.at.x - w >= origin.x - 1e-9 && p.at.x + w <= origin.x + 18 * cell + 1e-9, at);
      assert.ok(p.at.z - d >= origin.z - 1e-9 && p.at.z + d <= origin.z + 14 * cell + 1e-9, at);
      const free = put(id, col, row, turns, { origin, cell }).at;
      if (col === 8) assert.deepEqual(p.at, free, at);
      // It still covers the cells it was put on.
      assert.ok(Math.abs(p.at.x - free.x) <= w && Math.abs(p.at.z - free.z) <= d, at);
    }
  }
  assert.deepEqual(put('furniture.lounge-sofa', 16, 13, 0), put('furniture.lounge-sofa', 16, 13, 0, { origin, cell }));
});

test('W5: every drawn model bakes into one geometry with the same triangles, standing on the floor, centred', async () => {
  for (const model of DRAWN) {
    const scene = await load(model);
    const box = new THREE.Box3().setFromObject(scene);
    const centre = box.getCenter(new THREE.Vector3());
    const offset = new THREE.Vector3(-centre.x, -box.min.y, -centre.z);
    let triangles = 0;
    scene.traverse(o => { const m = o as THREE.Mesh; if (m.isMesh) triangles += (m.geometry.index?.count ?? m.geometry.getAttribute('position').count) / 3; });
    const baked = bakeModel(scene, offset);
    assert.equal(baked.index!.count / 3, triangles, model);
    baked.computeBoundingBox();
    const b = baked.boundingBox!;
    assert.ok(Math.abs(b.min.y) <= 1e-4 && Math.abs(b.min.x + b.max.x) <= 1e-4 && Math.abs(b.min.z + b.max.z) <= 1e-4, model + ': ' + JSON.stringify(b));
    const batch = modelBatch(scene, offset, 1, true);
    assert.equal(batch.meshes.length, 1, model);
    batch.dispose();
  }
});
