// Makes the shop's thumbnails: a small picture of every item of the catalog that is a thing, rendered from the same
// geometry as the 3D office (packages/ui/src/office3d/offscreen/), without a browser.
//
//   node --experimental-strip-types scripts/make-thumbs.mjs           write packages/ui/public/models/thumbs/
//   node --experimental-strip-types scripts/make-thumbs.mjs --check   render again and compare with the files
//
// Run it after changing the catalog or a shape; test/office3d/thumbs.test.ts (packages/ui) says when a picture is
// missing, left over or shows something else than the item looks like now. The pictures are ours (made from our own
// shapes and the CC0 models listed in ASSETS.json), so they are not in that list.
import { mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { FROM_MODELS, THUMB_PX, thumbExemption, thumbFile } from '../packages/ui/src/office3d/logic/thumbs.ts';
import { DRAWERS, itemModel } from '../packages/ui/src/office3d/offscreen/itemModel.ts';
import { readModels } from '../packages/ui/src/office3d/offscreen/models.ts';
import { reduceColors, render } from '../packages/ui/src/office3d/offscreen/raster.ts';
import { decodePng, encodeIndexed } from './thumbs/png.mjs';

const ROOT = fileURLToPath(new URL('../', import.meta.url));
export const MODELS_DIR = path.join(ROOT, 'packages', 'ui', 'public', 'models');
export const THUMBS_DIR = path.join(MODELS_DIR, FROM_MODELS);
export const CATALOG_PATH = path.join(ROOT, 'crates', 'kernel', 'assets', 'world-catalog.json');
/** Different colours in one picture: more cannot be told apart at this size. */
const COLORS = 96;
/**
 * How far a picture may be from what is rendered now: mean difference of all values, 0..255. The renderer is plain
 * arithmetic and gives the same pixels everywhere; this only allows for the last digit of a cosine.
 */
export const TOLERANCE = 0.25;

export const readCatalog = () => JSON.parse(readFileSync(CATALOG_PATH, 'utf8'));

/** The shipped models, read from the files of this tree. */
export const openModels = () => readModels((model) => readFileSync(path.join(MODELS_DIR, model.replace(/^\/models\//, ''))), decodePng);

/** The items that have a picture, in the order of the catalog. */
export const picturedItems = (catalog) => catalog.items.filter((item) => thumbExemption(item) === null);

/** The picture of one item as the bytes of a PNG. */
export async function thumbOf(item, models, drawers = DRAWERS) {
  const model = await itemModel(item, models, drawers);
  if (!model) throw new Error(`${item.id}: nothing to draw for ${item.assetKey}; add its category to DRAWERS or its shape to the drawer (packages/ui/src/office3d/offscreen/itemModel.ts)`);
  return encodeIndexed(reduceColors(render(model.soup, model.view, THUMB_PX), COLORS), THUMB_PX);
}

/** Mean difference of two pictures, see-through pixels compared by what shows; Infinity when the sizes differ. */
export function difference(a, b) {
  const [p, q] = [decodePng(a), decodePng(b)];
  if (p.width !== q.width || p.height !== q.height) return Infinity;
  let sum = 0;
  for (let i = 0; i < p.rgba.length; i += 4) {
    sum += Math.abs(p.rgba[i + 3] - q.rgba[i + 3]);
    for (let k = 0; k < 3; k++) sum += Math.abs(p.rgba[i + k] * p.rgba[i + 3] - q.rgba[i + k] * q.rgba[i + 3]) / 255;
  }
  return sum / p.rgba.length;
}

/** What is wrong with the pictures in `dir`, as readable lines; empty when every item has its own. */
export async function checkThumbs(dir = THUMBS_DIR, catalog = readCatalog()) {
  const models = openModels();
  const problems = [];
  const wanted = new Set();
  for (const item of picturedItems(catalog)) {
    const file = thumbFile(item.assetKey);
    wanted.add(file);
    let old;
    try {
      old = readFileSync(path.join(dir, file));
    } catch {
      problems.push(`${item.id} (${item.name}): no picture ${file}`);
      continue;
    }
    const off = difference(old, await thumbOf(item, models));
    if (off > TOLERANCE) problems.push(`${item.id} (${item.name}): ${file} is out of date (${off.toFixed(2)} off)`);
  }
  for (const file of readdirSync(dir)) if (!wanted.has(file)) problems.push(`${file}: no item has this picture`);
  return problems;
}

async function main() {
  const started = performance.now();
  if (process.argv.includes('--check')) {
    const problems = await checkThumbs();
    for (const line of problems) console.error(line);
    if (problems.length) console.error('Run: node --experimental-strip-types scripts/make-thumbs.mjs');
    process.exitCode = problems.length ? 1 : 0;
    return;
  }
  const catalog = readCatalog();
  const models = openModels();
  mkdirSync(THUMBS_DIR, { recursive: true });
  const kept = new Set();
  let [bytes, largest] = [0, 0];
  for (const item of picturedItems(catalog)) {
    const png = await thumbOf(item, models);
    const file = thumbFile(item.assetKey);
    kept.add(file);
    writeFileSync(path.join(THUMBS_DIR, file), png);
    bytes += png.length;
    largest = Math.max(largest, png.length);
  }
  for (const file of readdirSync(THUMBS_DIR)) if (!kept.has(file)) rmSync(path.join(THUMBS_DIR, file));
  console.log(`${kept.size} pictures, ${bytes} bytes in all, the largest ${largest}, ${((performance.now() - started) / 1000).toFixed(1)} s`);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) await main();
