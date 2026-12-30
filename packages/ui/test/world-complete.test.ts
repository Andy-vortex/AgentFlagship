// Block Z1 gate: no half-finished pieces left in the small world.
// 1. Every model in ASSETS.json is referenced by a catalog item or scene code, and every model
//    referenced by code is registered in ASSETS.json and present on disk (no staged leftovers).
// 2. Every catalog item has real art (not a placeholder), a thumbnail (or valid exemption), a
//    non-empty non-placeholder name & description, and a positive price (except free characters);
//    every set and set member cross-reference is complete.
// 3. At the maximum office level, no zone is locked and every non-retired catalog item is
//    reachable through the `requires` unlock chain.
// 4. `crates/kernel/src/world/` contains no `allow(dead_code)`, `todo!`, or `unimplemented!`.
import assert from 'node:assert/strict';
import { existsSync, readFileSync, readdirSync, statSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import type { WorldCatalog } from '@agent-office/shared';
import { APPEARANCE_REGISTRY } from '../src/office3d/logic/appearance.ts';
import {
  CABINET_MODEL, FURNITURE_BY_ASSET_KEY, ON_CABINET, catalogArt, furnitureModelOf, isPlaceholder,
} from '../src/office3d/logic/catalogArt.ts';
import * as furnitureModule from '../src/office3d/logic/furniture.ts';
import {
  ACCESSORY_MODELS, FURNITURE_MODELS, LEGACY_MODEL_IDS, OPTIONAL_PIECES, drawnModel, isMadeModel,
} from '../src/office3d/logic/furniture.ts';
import { MAX_LEVEL, ZONE_IDS, planOffice } from '../src/office3d/logic/officePlan.ts';
import { ROOM_CHAIN, officeLevelOf } from '../src/office3d/logic/officeWorld.ts';
import * as profileModule from '../src/office3d/logic/profile.ts';
import { CHARACTER_MODELS } from '../src/office3d/logic/profile.ts';
import { thumbExemption, thumbFile, thumbUrl } from '../src/office3d/logic/thumbs.ts';
import { ROOM_BUILTIN_MODELS } from '../src/office3d/scene/instancing.ts';
import * as assets from '../../../scripts/assets-notices.mjs';

const ROOT = fileURLToPath(new URL('../../../', import.meta.url));
const KERNEL_WORLD_DIR = path.join(ROOT, 'crates', 'kernel', 'src', 'world');
const CATALOG_PATH = path.join(ROOT, 'crates', 'kernel', 'assets', 'world-catalog.json');
const THUMBS_DIR = path.join(assets.MODELS_DIR, 'thumbs');

const CATALOG = JSON.parse(readFileSync(CATALOG_PATH, 'utf8')) as WorldCatalog;

/**
 * Derives the set of model files actually loaded and drawn at runtime from catalog items and scene data structures
 * (no hand-written allow-list). A model counts as used iff a catalog item or scene table reaches it AND
 * `drawnModel(model) === model` (not redirected to a procedural model) AND `!isMadeModel(model)`.
 */
function deriveUsedModels(): Set<string> {
  const used = new Set<string>();
  const recordIfDrawn = (model: string | null | undefined) => {
    if (!model) return;
    if (!isMadeModel(model) && drawnModel(model) === model) used.add(model);
  };

  let usesCounterAppliance = false;
  for (const item of CATALOG.items) {
    if (item.category === 'character') {
      const entry = APPEARANCE_REGISTRY[item.assetKey];
      if (entry?.kind === 'model') recordIfDrawn(entry.model);
    } else if (item.category === 'apparel') {
      const entry = APPEARANCE_REGISTRY[item.assetKey];
      if (entry?.kind === 'accessory-model') recordIfDrawn(entry.model);
    } else if (item.category === 'furniture') {
      const model = furnitureModelOf(item.assetKey);
      recordIfDrawn(model);
      if (model && ON_CABINET.has(model)) usesCounterAppliance = true;
    }
  }

  for (const model of Object.values(ROOM_BUILTIN_MODELS)) recordIfDrawn(model);
  if (usesCounterAppliance) recordIfDrawn(CABINET_MODEL);
  for (const piece of OPTIONAL_PIECES) recordIfDrawn(piece.model);

  return used;
}

const PLACEHOLDER_TEXT_RE = /(待定|制作中|占位|敬请期待|\bTODO\b|\bTBD\b|\bWIP\b|\bFIXME\b|\bplaceholder\b)/i;

function walkRsFiles(dir: string): string[] {
  const out: string[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) out.push(...walkRsFiles(full));
    else if (entry.isFile() && entry.name.endsWith('.rs')) out.push(full);
  }
  return out.sort();
}

/** Strips Rust line comments and block comments while preserving line numbers. */
function stripRustComments(src: string): string {
  let out = '';
  let i = 0;
  let blockDepth = 0;
  let inString = false;
  while (i < src.length) {
    const c = src[i];
    const next = src[i + 1];
    if (blockDepth > 0) {
      if (c === '/' && next === '*') { blockDepth++; i += 2; continue; }
      if (c === '*' && next === '/') { blockDepth--; i += 2; continue; }
      if (c === '\n') out += '\n';
      i++;
      continue;
    }
    if (inString) {
      out += c;
      if (c === '\\' && i + 1 < src.length) { out += next; i += 2; continue; }
      if (c === '"') inString = false;
      i++;
      continue;
    }
    if (c === '/' && next === '/') {
      while (i < src.length && src[i] !== '\n') i++;
      continue;
    }
    if (c === '/' && next === '*') {
      blockDepth = 1;
      i += 2;
      continue;
    }
    if (c === '"') inString = true;
    out += c;
    i++;
  }
  return out;
}

test('gate 1: every model in ASSETS.json is used by catalog or scene code, and every code-referenced model is registered and exists on disk', () => {
  assert.equal('STAGED_FURNITURE_MODELS' in furnitureModule, false, 'STAGED_FURNITURE_MODELS must be removed');
  assert.equal('STAGED_CHARACTER_MODELS' in profileModule, false, 'STAGED_CHARACTER_MODELS must be removed');

  const manifest = assets.readManifest() as { files: Array<{ file: string; kind: string }> };
  const manifestModels = new Set(
    manifest.files.filter(e => e.kind === 'model').map(e => `/models/${e.file}`),
  );

  const usedModels = deriveUsedModels();

  // Every registered model file must be genuinely drawn by catalog or scene code.
  const unusedRegistered = [...manifestModels].filter(m => !usedModels.has(m)).sort();
  assert.deepEqual(
    unusedRegistered,
    [],
    `models registered in ASSETS.json but never drawn by catalog or scene: ${unusedRegistered.join(', ')}`,
  );

  // Conversely, every model referenced by code must be registered in ASSETS.json and exist on disk.
  const codeReferenced = new Set<string>([
    ...Object.values(FURNITURE_MODELS),
    ...CHARACTER_MODELS,
    ...ACCESSORY_MODELS,
    ...Object.values(ROOM_BUILTIN_MODELS),
    CABINET_MODEL,
    ...OPTIONAL_PIECES.map(p => drawnModel(p.model)).filter(m => !isMadeModel(m)),
    ...Object.values(FURNITURE_BY_ASSET_KEY).filter(m => !isMadeModel(m)),
    ...Object.values(APPEARANCE_REGISTRY).flatMap(e => (
      e.kind === 'model' || e.kind === 'accessory-model' ? [e.model] : []
    )),
  ]);

  const unregistered: string[] = [];
  const missingOnDisk: string[] = [];
  for (const modelPath of [...codeReferenced].sort()) {
    if (!manifestModels.has(modelPath)) unregistered.push(modelPath);
    const rel = modelPath.replace(/^\/models\//, '');
    const full = path.join(assets.MODELS_DIR, rel);
    if (!existsSync(full) || statSync(full).size === 0) missingOnDisk.push(modelPath);
  }
  assert.deepEqual(unregistered, [], `models referenced by code but missing from ASSETS.json: ${unregistered.join(', ')}`);
  assert.deepEqual(missingOnDisk, [], `models referenced by code but missing on disk: ${missingOnDisk.join(', ')}`);

  // Legacy model IDs are stored-record identities only: never registered in ASSETS.json, never on disk, always mapped to a made model.
  for (const legacyPath of Object.values(LEGACY_MODEL_IDS)) {
    assert.equal(manifestModels.has(legacyPath), false, `legacy model id must not be registered in ASSETS.json: ${legacyPath}`);
    const rel = legacyPath.replace(/^\/models\//, '');
    assert.equal(existsSync(path.join(assets.MODELS_DIR, rel)), false, `legacy model id must not exist on disk: ${legacyPath}`);
    assert.notEqual(drawnModel(legacyPath), legacyPath, `legacy model id must be redirected by drawnModel: ${legacyPath}`);
    assert.equal(isMadeModel(drawnModel(legacyPath)), true, `legacy model id must map to a procedural made model: ${legacyPath}`);
  }
});

test('gate 2: every catalog item has real art, a thumbnail, valid name & description, positive price, and valid set links', () => {
  assert.ok(CATALOG.items.length > 0, 'catalog must not be empty');
  const itemIds = new Set(CATALOG.items.map(i => i.id));
  const sets = CATALOG.sets ?? [];
  const setIds = new Set(sets.map(s => s.id));
  const setMembers = new Map<string, string[]>(sets.map(s => [s.id, []]));

  for (const item of CATALOG.items) {
    // 1. Real art (not placeholder)
    assert.equal(isPlaceholder(item), false, `${item.id} (${item.assetKey}) has placeholder art`);
    assert.notEqual(catalogArt(item).kind, 'placeholder', `${item.id} has placeholder catalogArt`);

    // 2. Thumbnail file exists (or category has an explicit exemption)
    const exemption = thumbExemption(item);
    if (exemption === null) {
      const url = thumbUrl(item);
      assert.ok(url !== null, `${item.id}: missing thumbUrl`);
      const file = path.join(THUMBS_DIR, thumbFile(item.assetKey));
      assert.ok(existsSync(file) && statSync(file).size > 0, `${item.id}: missing thumbnail file ${file}`);
    }

    // 3. Name and description are non-empty and contain no placeholder/WIP wording
    assert.equal(typeof item.name, 'string', `${item.id}: name must be string`);
    assert.ok(item.name.trim().length > 0, `${item.id}: name is empty`);
    assert.doesNotMatch(item.name, PLACEHOLDER_TEXT_RE, `${item.id}: name looks unfinished (${item.name})`);

    assert.equal(typeof item.description, 'string', `${item.id}: description must be string`);
    assert.ok((item.description ?? '').trim().length > 0, `${item.id}: description is empty`);
    assert.doesNotMatch(item.description ?? '', PLACEHOLDER_TEXT_RE, `${item.id}: description looks unfinished (${item.description})`);

    // 4. Price is positive for all paid items (and 0 for free characters)
    assert.ok(Number.isInteger(item.price), `${item.id}: price must be an integer`);
    if (item.payer === 'free') {
      assert.equal(item.price, 0, `${item.id}: free item must have price 0`);
    } else {
      assert.ok(item.price > 0, `${item.id}: paid item must have positive price, got ${item.price}`);
    }

    // 5. Set membership points to known sets
    for (const setId of item.sets ?? []) {
      assert.ok(setIds.has(setId), `${item.id}: references unknown set ${setId}`);
      setMembers.get(setId)!.push(item.id);
    }
  }

  // Every set has valid metadata and at least one existing catalog member
  for (const s of sets) {
    assert.ok(s.name.trim().length > 0, `set ${s.id}: empty name`);
    assert.doesNotMatch(s.name, PLACEHOLDER_TEXT_RE, `set ${s.id}: unfinished name`);
    assert.ok((s.description ?? '').trim().length > 0, `set ${s.id}: empty description`);
    assert.doesNotMatch(s.description ?? '', PLACEHOLDER_TEXT_RE, `set ${s.id}: unfinished description`);
    const members = setMembers.get(s.id) ?? [];
    assert.ok(members.length > 0, `set ${s.id}: has no catalog items`);
    for (const id of members) assert.ok(itemIds.has(id), `set ${s.id}: member ${id} not in catalog`);
  }
});

test('gate 3: at max office level no zone is locked and every non-retired catalog item is unlockable', () => {
  // All room expansions in ROOM_CHAIN exist in the catalog and reach MAX_LEVEL
  const byId = new Map(CATALOG.items.map(i => [i.id, i]));
  for (const roomId of ROOM_CHAIN) {
    const room = byId.get(roomId);
    assert.ok(room && room.category === 'room' && !room.retired, `ROOM_CHAIN entry ${roomId} missing or retired`);
  }
  const allRoomsOwned = ROOM_CHAIN.map(itemId => ({ itemId, owner: 'treasury' as const }));
  assert.equal(officeLevelOf(allRoomsOwned), MAX_LEVEL, 'owning all ROOM_CHAIN items must reach MAX_LEVEL');

  // At MAX_LEVEL, every zone in ZONE_IDS is unlocked in planOffice
  const { plan } = planOffice({ level: MAX_LEVEL }, []);
  const lockedZones = ZONE_IDS.filter(z => !plan.zones[z]);
  assert.deepEqual(lockedZones, [], `zones still locked at MAX_LEVEL (${MAX_LEVEL}): ${lockedZones.join(', ')}`);

  // Fixed-point unlock traversal over catalog `requires`: every non-retired item must be reachable
  const unlocked = new Set<string>();
  const activeItems = CATALOG.items.filter(i => !i.retired);
  let progressed = true;
  while (progressed) {
    progressed = false;
    for (const item of activeItems) {
      if (unlocked.has(item.id)) continue;
      const reqs = item.requires ?? [];
      if (reqs.every(req => unlocked.has(req))) {
        unlocked.add(item.id);
        progressed = true;
      }
    }
  }
  const unreachable = activeItems
    .filter(i => !unlocked.has(i.id))
    .map(i => `${i.id} (requires: ${(i.requires ?? []).join(', ')})`);
  assert.deepEqual(
    unreachable,
    [],
    `items still locked / unreachable through the unlock chain: ${unreachable.join('; ')}`,
  );
});

test('gate 4: crates/kernel/src/world/ has no allow(dead_code), todo!, or unimplemented!', () => {
  const rsFiles = walkRsFiles(KERNEL_WORLD_DIR);
  assert.ok(rsFiles.length > 0, 'expected .rs files under crates/kernel/src/world/');

  const violations: string[] = [];
  const deadCodeRe = /#!?\[[^\]]*\ballow\s*\([^)]*\bdead_code\b[^)]*\)/;
  const unfinishedMacroRe = /\b(todo|unimplemented)\s*!\s*[([{]/;

  for (const file of rsFiles) {
    const rel = path.relative(ROOT, file).split(path.sep).join('/');
    const stripped = stripRustComments(readFileSync(file, 'utf8'));
    const lines = stripped.split(/\r?\n/);
    lines.forEach((line, idx) => {
      if (deadCodeRe.test(line)) violations.push(`${rel}:${idx + 1}: allow(dead_code)`);
      if (unfinishedMacroRe.test(line)) violations.push(`${rel}:${idx + 1}: ${line.trim()}`);
    });
  }

  assert.deepEqual(violations, [], `unfinished markers in crates/kernel/src/world/:\n${violations.join('\n')}`);
});
