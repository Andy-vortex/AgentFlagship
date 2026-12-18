import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import type { WorldCatalog, WorldMemberProfile } from '@agent-office/shared';
import { FURNITURE_BY_ASSET_KEY, catalogArt, furnitureModelOf, furnitureScale, isPlaceholder, placeholderAssetKeys } from '../../src/office3d/logic/catalogArt.ts';
import { APPEARANCE_REGISTRY, defaultAppearance, resolveAppearance } from '../../src/office3d/logic/appearance.ts';
import * as assets from '../../../../scripts/assets-notices.mjs';
import { FURNITURE_MODELS, isAllowedModelPath } from '../../src/office3d/logic/furniture.ts';

/** A copy of the kernel's built-in catalog 2027.1 (crates/kernel/assets/world-catalog.json, block W7). */
const CATALOG = JSON.parse(readFileSync(new URL('../fixtures/world-catalog-2027.1.json', import.meta.url), 'utf8')) as WorldCatalog;

/** The 32 asset keys of catalog 2027.1 this build has no model or drawing for (block B15 report). */
const PLACEHOLDERS = [
  'furniture.bookcase-open.default', 'furniture.bookcase-closed-wide.default', 'furniture.lounge-sofa.default',
  'furniture.lounge-sofa-long.default', 'furniture.lounge-chair.default', 'furniture.lounge-design-chair.default',
  'furniture.table-coffee.default', 'furniture.table-round.default', 'furniture.table-cross.default', 'furniture.side-table.default',
  'furniture.stool-bar.default', 'furniture.kitchen-coffee-machine.default', 'furniture.kitchen-fridge.default',
  'furniture.kitchen-microwave.default', 'furniture.potted-plant.default', 'furniture.plant-small-1.default', 'furniture.radio.default',
  'furniture.cabinet-television.default',
  'decor.floor-wood.oak', 'decor.floor-carpet.slate', 'decor.floor-tile.white', 'decor.floor-checker.mono', 'decor.wall-paint.cream',
  'decor.wall-paint.mint', 'decor.wall-brick.red', 'decor.wall-panel.walnut', 'decor.light-ambient.warm', 'decor.light-string.star',
  'room.open-plan.default', 'room.lounge.default', 'room.meeting-room.default', 'room.rooftop.default',
];

test('catalog 2027.1: 40 items have art, exactly these 32 asset keys are placeholders', () => {
  assert.equal(CATALOG.items.length, 72);
  const keys = placeholderAssetKeys(CATALOG.items);
  assert.equal(keys.length, 32);
  assert.deepEqual([...keys].sort(), [...PLACEHOLDERS].sort());
  // Every character and every piece of clothing has art; 12 of the 30 furniture items have a model.
  for (const item of CATALOG.items) {
    if (item.category === 'character' || item.category === 'apparel') assert.ok(!isPlaceholder(item), item.id);
  }
  assert.equal(CATALOG.items.filter(i => i.category === 'furniture' && !isPlaceholder(i)).length, 12);
});

test('furniture keys map to the licensed models (never the desk set), by the catalog naming', () => {
  assert.equal(furnitureModelOf('furniture.coat-rack-standing.default'), FURNITURE_MODELS.coatRackStanding);
  assert.equal(furnitureModelOf('furniture.plant-small-2.default'), FURNITURE_MODELS.plantSmall2);
  assert.equal(furnitureModelOf('furniture.desk.default'), null);
  assert.equal(furnitureModelOf('furniture.computer-screen.default'), null);
  assert.equal(furnitureModelOf('furniture.toString.default'), null);
  assert.equal(furnitureModelOf(null), null);
  assert.equal(Object.keys(FURNITURE_BY_ASSET_KEY).length, 12);
  for (const model of Object.values(FURNITURE_BY_ASSET_KEY)) assert.ok(isAllowedModelPath(model), model);
  assert.equal(furnitureScale(FURNITURE_MODELS.plantSmall2), 2.6);
  assert.equal(furnitureScale(FURNITURE_MODELS.kitchenBar), 1);
});

test('art of each kind: character label, top colour, wearable colour, furniture model, placeholder', () => {
  const find = (id: string) => CATALOG.items.find(i => i.id === id)!;
  assert.deepEqual(catalogArt(find('character.female-b')), { kind: 'character', label: '女生 B' });
  assert.equal(catalogArt(find('apparel.top.shirt-red')).kind, 'color');
  assert.deepEqual(catalogArt(find('apparel.face.glasses-round')), { kind: 'wearable', color: '#3a3027', place: 'face' });
  assert.deepEqual(catalogArt(find('furniture.books')), { kind: 'furniture', model: FURNITURE_MODELS.books });
  assert.deepEqual(catalogArt(find('decor.wall.brick')), { kind: 'placeholder' });
  // A key in the wrong slot, or unknown, is a placeholder too.
  assert.equal(catalogArt({ category: 'apparel', slot: 'head', assetKey: 'top.shirt.red' }).kind, 'placeholder');
  assert.equal(catalogArt({ category: 'apparel', slot: 'head', assetKey: 'head.crown.gold' }).kind, 'placeholder');
});

test('wearing an item this build cannot draw falls back to the default look, without an error', () => {
  const profile: Pick<WorldMemberProfile, 'characterKey' | 'equipment'> = {
    characterKey: 'character.robot',
    equipment: { head: { ownedId: 'own_0000000000000001', itemId: 'apparel.head.crown', assetKey: 'head.crown.gold' } },
  };
  const unknown: string[] = [];
  const look = resolveAppearance(profile, 'claude', { onUnknown: key => unknown.push(key) });
  assert.deepEqual(look, defaultAppearance('claude'));
  assert.deepEqual(unknown, ['character.robot', 'head.crown.gold']);
});

test('the asset manifest covers every drawable key of catalog 2027.1; only the 32 placeholders are missing', () => {
  const manifest = JSON.parse(readFileSync(new URL('../../public/models/ASSETS.json', import.meta.url), 'utf8'));
  const problems: string[] = assets.checkCatalogAssetKeys(CATALOG, manifest, Object.keys(APPEARANCE_REGISTRY));
  assert.equal(problems.length, 32);
  for (const key of PLACEHOLDERS) assert.ok(problems.some(p => p.includes(key)), key);
});
