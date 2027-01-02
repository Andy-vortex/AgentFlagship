// Block U3b: what the shop shows before it is bought, and the room's decor from the kernel's layout: chosen, stored,
// there again after a reload and in another window; a preview changes the picture only.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import type { WorldCatalog, WorldCatalogItem } from '@agent-office/shared';
import { equipRoute, shopItemStatus, statusText } from '../../src/components/world/shopModel.ts';
import { DEFAULT_DECOR, officeDecorOf } from '../../src/office3d/logic/decor.ts';
import { decorChoiceOf, previewOf } from '../../src/office3d/logic/itemPreview.ts';
import { createHttpWorldAdapter, setWorldAdapter } from '../../src/world/api.ts';
import { createFixtureWorld } from '../../src/world/fixture.ts';
import { selectLayout } from '../../src/world/model.ts';
import { useWorldStore } from '../../src/world/store.ts';

const CATALOG = JSON.parse(readFileSync(new URL('../../../../crates/kernel/assets/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;
const byId = (id: string) => CATALOG.items.find(i => i.id === id)!;
const store = () => useWorldStore.getState();
/** The room as the 3D view draws it for the store's state (hooks/useRoomDecor.ts does the same). */
const room = (preview: Parameters<typeof decorChoiceOf>[1] = null) => officeDecorOf(decorChoiceOf(selectLayout(store())?.decor, preview));

test('V1: every piece of clothing, gear and decor of the catalog can be looked at in its own place; furniture, rooms and pets cannot', () => {
  for (const item of CATALOG.items) {
    const p = previewOf(item);
    if (item.category === 'apparel' || item.category === 'gear') assert.deepEqual(p, { kind: 'look', place: item.slot, assetKey: item.assetKey }, item.id);
    else if (item.category === 'decor') assert.deepEqual(p, { kind: 'decor', slot: item.decorSlot, assetKey: item.assetKey }, item.id);
    else assert.equal(p, null, item.id);
  }
  const hand: WorldCatalogItem = { ...byId('apparel.face.glasses-round'), slot: 'hand', assetKey: 'hand.mug.coffee' };
  assert.deepEqual(previewOf(hand), { kind: 'look', place: 'hand', assetKey: 'hand.mug.coffee' });
  assert.equal(previewOf({ ...hand, category: 'gear', slot: 'chair', assetKey: 'chair.throne.gold' }), null, 'no look yet: no button that shows nothing');
  assert.equal(previewOf({ ...byId('decor.wall.brick'), decorSlot: 'floor' }), null);
});

test('V2: decor bought and chosen is in the room at once, after a reload and in another window; back to the default likewise', async () => {
  store().reset();
  const fx = createFixtureWorld({ catalog: CATALOG, agents: ['a'], now: () => 1000 });
  setWorldAdapter({ ...createHttpWorldAdapter(fx.fetch), subscribe: fx.subscribe });
  await store().load();
  await store().loadCatalog();
  for (let i = 0; i < 40; i++) fx.paySalaries('r' + i, [{ taskId: 't' + i, agentId: 'a', baseTier: 3 }]);
  const wall = byId('decor.wall.brick');
  assert.equal(equipRoute(wall), 'now');
  const bought = await store().purchase(wall.id, { kind: 'treasury' });
  assert.ok(bought.ok);
  assert.equal(room(), DEFAULT_DECOR, 'owning it does not put it up');
  assert.equal(statusText(shopItemStatus(store(), wall, null), '金币'), '已拥有');
  const saving = store().chooseDecor('wall', bought.response.owned.id);
  assert.equal(room().wall?.key, wall.assetKey, 'before the kernel has answered');
  assert.equal(statusText(shopItemStatus(store(), wall, null), '金币'), '已拥有 · 正在用');
  assert.deepEqual(await saving, { ok: true });
  // A reload: everything this page knew is gone.
  store().reset();
  assert.equal(room(), DEFAULT_DECOR);
  await store().load();
  assert.equal(room().wall?.key, wall.assetKey);
  // Another window takes it down; this one hears of it by the event.
  await createHttpWorldAdapter(fx.fetch).clearDecor('wall', fx.snapshot().layout.revision);
  assert.equal(room(), DEFAULT_DECOR);
});

test('V3: looking at a piece shows it in place of the one in use and leaves the other places and the stored choice alone', () => {
  const inUse = { floor: { assetKey: 'decor.floor-tile.white' }, wall: { assetKey: 'decor.wall-brick.red' } };
  const shown = officeDecorOf(decorChoiceOf(inUse, { slot: 'wall', assetKey: 'decor.wall-paint.mint' }));
  assert.deepEqual([shown.floor?.key, shown.wall?.key, shown.light, shown.window], ['decor.floor-tile.white', 'decor.wall-paint.mint', null, null]);
  assert.equal(inUse.wall.assetKey, 'decor.wall-brick.red');
  assert.deepEqual(decorChoiceOf(null, null), {});
});

test('V4: the panel drops what is looked at with the tab, the member, the connection and itself, and once it is in use', () => {
  const panel = readFileSync(new URL('../../src/components/world/ShopPanel.tsx', import.meta.url), 'utf8');
  assert.match(panel, /setTriedFor\(`\$\{tab\}\|\$\{memberId\}`\);\s*setTrying\(null\);/);
  assert.match(panel, /if \(!connected && trying\) setTrying\(null\);/);
  assert.match(panel, /useEffect\(\(\) => \(\) => \{\s*setLookPreview\(null\);\s*setDecorPreview\(null\);/);
  assert.equal(panel.match(/if \(!alive\.current\) return;\s*setTrying\(null\);/g)?.length, 2, 'clothes and decor');
});
