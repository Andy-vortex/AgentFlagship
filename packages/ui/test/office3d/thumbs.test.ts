// Block SW-E (M3): every item of the catalog has a small picture of itself or a written reason why not, the files are
// what the shapes give today, and they stay small. The pictures are made by scripts/make-thumbs.mjs.
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import * as THREE from 'three';
import type { CatalogCategory, WorldCatalog } from '@agent-office/shared';
import { THUMB_PX, thumbExemption, thumbFile, thumbUrl } from '../../src/office3d/logic/thumbs.ts';
import { DRAWERS, NOT_IN_THE_SHOP, soupOf } from '../../src/office3d/offscreen/itemModel.ts';
import { render } from '../../src/office3d/offscreen/raster.ts';
import { part } from '../../src/office3d/scene/accessoryShapes.ts';
import { MODELS_BUDGET_BYTES, readAssetFacts } from '../../../../scripts/assets-notices.mjs';
import { THUMBS_DIR, TOLERANCE, checkThumbs, difference, openModels, thumbOf } from '../../../../scripts/make-thumbs.mjs';
import { decodePng } from '../../../../scripts/thumbs/png.mjs';

const CATALOG = JSON.parse(readFileSync(new URL('../../../../crates/kernel/assets/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;
const files = readdirSync(THUMBS_DIR);
const bytesOf = (file: string) => readFileSync(path.join(THUMBS_DIR, file));

test('every item has a picture or is a kind that has a reason to have none; no picture is left over', () => {
  const have = new Set(files);
  for (const item of CATALOG.items) {
    const reason = thumbExemption(item);
    assert.equal(have.delete(thumbFile(item.assetKey)), reason === null, `${item.id}: ${reason ?? 'needs a picture, run scripts/make-thumbs.mjs'}`);
    if (reason !== null) assert.ok(reason.length > 30, `${item.id}: say why`);
    assert.equal(thumbUrl(item), reason === null ? `/models/thumbs/${item.assetKey}.png` : null);
  }
  assert.deepEqual([...have], []);
  // Only decor (painted live) and room expansions go without.
  assert.deepEqual([...new Set(CATALOG.items.filter(i => thumbExemption(i) !== null).map(i => i.category))].sort(), ['decor', 'room']);
  assert.equal(thumbUrl({ category: 'furniture', assetKey: '../../secret' }), null, 'no path gets through');
});

test('the pictures are what the shapes look like today, and a changed, missing or extra one is named', async () => {
  assert.deepEqual(await checkThumbs(), []);
  const dir = mkdtempSync(path.join(tmpdir(), 'thumbs-'));
  try {
    const few = { ...CATALOG, items: CATALOG.items.filter(i => ['apparel.top.shirt-red', 'furniture.gifts', 'furniture.radio'].includes(i.id)) };
    assert.equal(few.items.length, 3);
    writeFileSync(path.join(dir, 'furniture.gifts.pile.png'), bytesOf('furniture.gifts.pile.png'));
    writeFileSync(path.join(dir, 'top.shirt.red.png'), bytesOf('top.shirt.orange.png'));
    writeFileSync(path.join(dir, 'old.thing.png'), bytesOf('top.shirt.orange.png'));
    const problems = await checkThumbs(dir, few);
    assert.equal(problems.length, 3, problems.join('\n'));
    assert.match(problems.find(p => p.includes('shirt-red')) ?? '', /out of date/);
    assert.match(problems.find(p => p.includes('furniture.radio')) ?? '', /no picture/);
    assert.match(problems.find(p => p.includes('old.thing')) ?? '', /no item has this picture/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('a kind of thing is drawn, or has its reason, or is not sold at all; a new one without a drawer stops the script', async () => {
  const sold = new Set(CATALOG.items.map(i => i.category));
  const all: Record<CatalogCategory, true> = { character: true, apparel: true, gear: true, furniture: true, decor: true, room: true, facility: true, pet: true };
  for (const category of Object.keys(all) as CatalogCategory[]) {
    const ways = [!!DRAWERS[category], thumbExemption({ category }) !== null, NOT_IN_THE_SHOP.includes(category)];
    assert.equal(ways.filter(Boolean).length, 1, `${category}: drawn, exempt, not sold = ${ways}`);
    if (ways[2]) assert.ok(!sold.has(category), `${category} is sold now: write its drawer (offscreen/itemModel.ts, DRAWERS)`);
  }
  const chair = { ...CATALOG.items.find(i => i.category === 'furniture')!, id: 'gear.chair.test', category: 'gear' as const, slot: 'chair' as const, assetKey: 'chair.test.red' };
  await assert.rejects(thumbOf(chair, openModels()), /gear\.chair\.test: nothing to draw for chair\.test\.red; add its category to DRAWERS/);
  assert.match((await checkThumbs(THUMBS_DIR, { ...CATALOG, items: [chair] }))[0], /gear\.chair\.test .*: no picture chair\.test\.red\.png/, 'its fallback in the shop is not enough');
  // With a drawer it has one like everything else.
  const box = part(new THREE.BoxGeometry(0.4, 0.5, 0.4), '#d9434a');
  const png = await thumbOf(chair, openModels(), { gear: () => Promise.resolve({ soup: soupOf([box]), view: { yaw: 28, pitch: 20 } }) });
  const { rgba } = decodePng(png);
  assert.ok(rgba.filter((_: number, i: number) => i % 4 === 3 && rgba[i] > 128).length > 2000);
});

test('dark things have a light line around them, light things a dark one', () => {
  const lineOf = (color: string) => {
    const { rgba } = render(soupOf([part(new THREE.BoxGeometry(1, 1, 1), color)]), { yaw: 0, pitch: 0 }, 48);
    // The last pixel of the middle row that shows at all, just outside the box.
    for (let x = 47; x >= 0; x--) {
      const i = (24 * 48 + x) * 4;
      if (rgba[i + 3] > 40) return [...rgba.subarray(i, i + 4)];
    }
    return [];
  };
  const [black, white] = [lineOf('#2f3238'), lineOf('#ffffff')];
  assert.ok(Math.min(...black.slice(0, 3)) > 190 && black[3] > 150, `around black: ${black}`);
  assert.ok(Math.max(...white.slice(0, 3)) < 90 && white[3] < 110, `around white: ${white}`);
});

test('the same item gives the same bytes every time, and two items never the same picture', async () => {
  const item = CATALOG.items.find(i => i.id === 'apparel.head.tiger-hat-gold')!;
  const [a, b] = [await thumbOf(item, openModels()), await thumbOf(item, openModels())];
  assert.ok(a.equals(b));
  const seen = new Map<string, string>();
  for (const file of files) {
    const key = bytesOf(file).toString('base64');
    assert.equal(seen.get(key), undefined, `${file} is the same as ${seen.get(key)}`);
    seen.set(key, file);
  }
  assert.ok(difference(bytesOf('top.shirt.orange.png'), bytesOf('top.shirt.red.png')) > TOLERANCE * 10);
});

test('each picture is a square with the item in the middle of nothing, at most 5 KB, all of them together at most 600 KB', () => {
  let all = 0;
  for (const file of files) {
    const png = bytesOf(file);
    all += png.length;
    assert.ok(png.length <= 5 * 1024, `${file}: ${png.length} bytes`);
    const { width, height, rgba } = decodePng(png);
    assert.deepEqual([width, height], [THUMB_PX, THUMB_PX], file);
    let shown = 0;
    for (let i = 3; i < rgba.length; i += 4) if (rgba[i] > 128) shown++;
    const share = shown / (width * height);
    assert.ok(share > 0.04 && share < 0.95, `${file}: ${(share * 100).toFixed(1)} % of it is the item`);
    // Two corners at least are see-through, so it sits on any background.
    const corners = [0, width - 1, width * (height - 1), width * height - 1].filter(i => rgba[i * 4 + 3] === 0);
    assert.ok(corners.length >= 2, `${file}: ${corners.length} clear corners`);
  }
  assert.ok(all <= 600 * 1024, `${all} bytes in all`);
});

test('the pictures are not listed as licensed assets; models and pictures together keep the budget of the folder', () => {
  const facts = readAssetFacts();
  assert.ok(![...facts.keys()].some(f => f.startsWith('thumbs/')));
  assert.ok(facts.has('furniture/radio.glb'));
  const models = [...facts.values()].reduce((sum, f) => sum + f.bytes, 0);
  assert.ok(models + files.reduce((sum, f) => sum + bytesOf(f).length, 0) <= MODELS_BUDGET_BYTES);
});
