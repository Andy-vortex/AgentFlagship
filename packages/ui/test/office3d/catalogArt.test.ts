import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import type { WorldCatalog, WorldMemberProfile } from '@agent-office/shared';
import { GEAR_REGISTRY } from '../../src/office3d/logic/gear.ts';
import { PET_REGISTRY } from '../../src/office3d/logic/pets.ts';
import { FURNITURE_BY_ASSET_KEY, catalogArt, furnitureModelOf, furnitureScale, isPlaceholder, placeholderAssetKeys, swatchBackground } from '../../src/office3d/logic/catalogArt.ts';
import { APPEARANCE_REGISTRY, defaultAppearance, resolveAppearance } from '../../src/office3d/logic/appearance.ts';
import { CATALOG_COUNTS, CATALOG_TOTAL } from '../fixtures/catalogCounts.ts';
import * as assets from '../../../../scripts/assets-notices.mjs';
import { FURNITURE_MODELS, isAllowedModelPath, isMadeModel } from '../../src/office3d/logic/furniture.ts';

/** A copy of the kernel's built-in catalog (crates/kernel/assets/world-catalog.json). */
const CATALOG = JSON.parse(readFileSync(new URL('../../../../crates/kernel/assets/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;

/** The 6 room expansions: no model or picture file of their own (the office itself grows). */
const ROOMS = [
  'room.open-plan.default', 'room.lounge.default', 'room.meeting-room.default', 'room.rooftop.default', 'room.lobby.default', 'room.executive.default',
];

test('the copy of the catalog is the kernel\'s own file', () => {
  assert.deepEqual(CATALOG, JSON.parse(readFileSync(new URL('../../../../crates/kernel/assets/world-catalog.json', import.meta.url), 'utf8')));
});

test('catalog 2027.3: every item has art, the 6 room expansions too: the office draws those rooms', () => {
  assert.equal(CATALOG.items.length, CATALOG_TOTAL);
  const keys = placeholderAssetKeys(CATALOG.items);
  assert.deepEqual(keys, []);
  assert.equal(ROOMS.length, CATALOG_COUNTS.room);
  assert.deepEqual(CATALOG.items.filter(i => catalogArt(i).kind === 'room').map(i => i.assetKey), ROOMS);
  assert.equal(catalogArt({ category: 'room', assetKey: 'room.basement.default' }).kind, 'placeholder', 'a room this build does not draw');
  // Every character, every piece of clothing and gear, all furniture, all decor, the facilities and the pets have art.
  for (const item of CATALOG.items) {
    if (item.category !== 'room') assert.ok(!isPlaceholder(item), item.id);
  }
  assert.equal(CATALOG.items.filter(i => i.category === 'furniture' && !isPlaceholder(i)).length, CATALOG_COUNTS.furniture);
});

test('a piece of clothing has one name: the catalog\'s, in the appearance registry too', () => {
  for (const item of CATALOG.items.filter(i => i.category === 'apparel')) assert.equal(APPEARANCE_REGISTRY[item.assetKey]?.label, item.name, item.id);
});

test('furniture keys map to the licensed models (never the desk set), by the catalog naming', () => {
  assert.equal(furnitureModelOf('furniture.coat-rack-standing.default'), FURNITURE_MODELS.coatRackStanding);
  assert.equal(furnitureModelOf('furniture.plant-small-2.default'), FURNITURE_MODELS.plantSmall2);
  assert.equal(furnitureModelOf('furniture.desk.default'), null);
  assert.equal(furnitureModelOf('furniture.computer-screen.default'), null);
  assert.equal(furnitureModelOf('furniture.toString.default'), null);
  assert.equal(furnitureModelOf(null), null);
  assert.equal(Object.keys(FURNITURE_BY_ASSET_KEY).length, 80);
  for (const model of Object.values(FURNITURE_BY_ASSET_KEY)) assert.ok(isMadeModel(model) !== isAllowedModelPath(model), model);
  assert.equal(furnitureScale(FURNITURE_MODELS.plantSmall2), 2.6);
  assert.equal(furnitureScale(FURNITURE_MODELS.kitchenBar), 1);
});

test('art of each kind: character label, top colour, wearable colour, furniture model, placeholder', () => {
  const find = (id: string) => CATALOG.items.find(i => i.id === id)!;
  assert.deepEqual(catalogArt(find('character.female-b')), { kind: 'character', label: '女生 B' });
  assert.equal(catalogArt(find('apparel.top.shirt-red')).kind, 'color');
  assert.deepEqual(catalogArt(find('apparel.face.glasses-round')), { kind: 'wearable', color: '#3a3027', place: 'face' });
  assert.deepEqual(catalogArt(find('furniture.books')), { kind: 'furniture', model: FURNITURE_MODELS.books });
  const brick = catalogArt(find('decor.wall.brick'));
  assert.equal(brick.kind === 'decor' && brick.decor.key, 'decor.wall-brick.red');
  assert.equal(catalogArt({ category: 'decor', decorSlot: 'floor', assetKey: 'decor.wall-brick.red' }).kind, 'placeholder', 'a wall is no floor');
  // Patterned cloth and hoodies (block U12b): the tile shows the pattern, a hoodie its colour.
  const plaid = catalogArt({ category: 'apparel', slot: 'top', assetKey: 'top.plaid.red' });
  assert.deepEqual(plaid, { kind: 'color', color: '#d4504c', pattern: 'plaid', accent: '#3a2a33' });
  assert.deepEqual(catalogArt({ category: 'apparel', slot: 'top', assetKey: 'top.hoodie.blue' }), { kind: 'color', color: '#4a76cf' });
  const swatches = (['stripe', 'dot', 'plaid', 'gradient'] as const).map(pattern => swatchBackground({ color: '#112233', accent: '#aabbcc', pattern }));
  assert.equal(new Set(swatches).size, 4);
  for (const s of swatches) assert.ok(s.includes('#112233') && s.includes('#aabbcc') && s.includes('gradient('), s);
  assert.equal(swatchBackground({ color: '#112233' }), '#112233');
  // Things for the hand and the two accessory models of the character pack (block U12a) have a colour as well.
  assert.deepEqual(catalogArt({ category: 'apparel', slot: 'hand', assetKey: 'hand.book.red' }), { kind: 'wearable', color: '#c8504a', place: 'hand' });
  assert.deepEqual(catalogArt({ category: 'apparel', slot: 'face', assetKey: 'face.sunglasses.black' }), { kind: 'wearable', color: '#22252c', place: 'face' });
  assert.equal(catalogArt({ category: 'apparel', slot: 'hand', assetKey: 'face.glasses.round' }).kind, 'placeholder');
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

test('the asset manifest covers every drawable key of the catalog; only the 6 rooms are missing', () => {
  const manifest = JSON.parse(readFileSync(new URL('../../public/models/ASSETS.json', import.meta.url), 'utf8'));
  const problems: string[] = assets.checkCatalogAssetKeys(CATALOG, manifest,
    [...Object.keys(APPEARANCE_REGISTRY), ...Object.keys(GEAR_REGISTRY), ...Object.values(PET_REGISTRY).map(p => p.key)]);
  assert.equal(problems.length, ROOMS.length);
  for (const key of ROOMS) assert.ok(problems.some(p => p.includes(key)), key);
});
