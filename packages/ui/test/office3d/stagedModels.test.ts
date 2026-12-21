import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { APPEARANCE_REGISTRY } from '../../src/office3d/logic/appearance.ts';
import { FURNITURE_BY_ASSET_KEY, furnitureModelOf } from '../../src/office3d/logic/catalogArt.ts';
import {
  FURNITURE_MODELS, STAGED_ACCESSORY_MODELS, STAGED_FURNITURE_MODELS, isAllowedModelPath, isAllowedResourceUrl,
} from '../../src/office3d/logic/furniture.ts';
import { CHARACTER_MODELS, STAGED_CHARACTER_MODELS } from '../../src/office3d/logic/profile.ts';
import { CLIPS } from '../../src/office3d/scene/personMotion.ts';
import * as assets from '../../../../scripts/assets-notices.mjs';

const ORIGIN = 'http://127.0.0.1:3001';

const EXPECTED_STAGED_FURNITURE = [
  '/models/furniture/bookcaseOpen.glb',
  '/models/furniture/bookcaseClosedWide.glb',
  '/models/furniture/loungeSofa.glb',
  '/models/furniture/loungeSofaLong.glb',
  '/models/furniture/loungeChair.glb',
  '/models/furniture/loungeDesignChair.glb',
  '/models/furniture/tableCoffee.glb',
  '/models/furniture/tableRound.glb',
  '/models/furniture/tableCross.glb',
  '/models/furniture/sideTable.glb',
  '/models/furniture/stoolBar.glb',
  '/models/furniture/kitchenCoffeeMachine.glb',
  '/models/furniture/kitchenFridge.glb',
  '/models/furniture/kitchenMicrowave.glb',
  '/models/furniture/pottedPlant.glb',
  '/models/furniture/plantSmall1.glb',
  '/models/furniture/radio.glb',
  '/models/furniture/cabinetTelevision.glb',
  '/models/furniture/lampSquareTable.glb',
  '/models/furniture/lampSquareFloor.glb',
  '/models/furniture/chairDesk.glb',
  '/models/furniture/televisionVintage.glb',
  '/models/furniture/bookcaseOpenLow.glb',
  '/models/furniture/bookcaseClosedDoors.glb',
  '/models/furniture/bookcaseClosed.glb',
  '/models/furniture/loungeSofaCorner.glb',
  '/models/furniture/loungeSofaOttoman.glb',
  '/models/furniture/loungeDesignSofa.glb',
  '/models/furniture/loungeChairRelax.glb',
  '/models/furniture/chairRounded.glb',
  '/models/furniture/tableCoffeeGlass.glb',
  '/models/furniture/tableCoffeeSquare.glb',
  '/models/furniture/tableCoffeeGlassSquare.glb',
  '/models/furniture/tableCloth.glb',
  '/models/furniture/bench.glb',
  '/models/furniture/benchCushion.glb',
  '/models/furniture/sideTableDrawers.glb',
  '/models/furniture/speakerSmall.glb',
  '/models/furniture/kitchenBlender.glb',
  '/models/furniture/toaster.glb',
  '/models/furniture/kitchenCabinet.glb',
  '/models/furniture/kitchenFridgeSmall.glb',
  '/models/furniture/stoolBarSquare.glb',
  '/models/furniture/cardboardBoxOpen.glb',
  '/models/furniture/cardboardBoxClosed.glb',
  '/models/furniture/pillow.glb',
  '/models/furniture/pillowBlue.glb',
  '/models/furniture/pillowLong.glb',
  '/models/furniture/pillowBlueLong.glb',
  '/models/furniture/rugSquare.glb',
  '/models/furniture/rugRectangle.glb',
  '/models/furniture/rugRound.glb',
  '/models/furniture/rugDoormat.glb',
  '/models/furniture/plantSmall3.glb',
  '/models/furniture/chairCushion.glb',
  '/models/furniture/chairModernCushion.glb',
  '/models/furniture/chairModernFrameCushion.glb',
  '/models/furniture/deskCorner.glb',
] as const;

const EXPECTED_STAGED_CHARACTERS = [
  '/models/characters/character-female-e.glb',
  '/models/characters/character-female-f.glb',
  '/models/characters/character-male-e.glb',
  '/models/characters/character-male-f.glb',
  '/models/characters/character-male-g.glb',
  '/models/characters/character-worker.glb',
  '/models/characters/character-robot.glb',
  '/models/characters/character-alien.glb',
] as const;

const EXPECTED_STAGED_ACCESSORIES = [
  '/models/characters/aid-sunglasses.glb',
  '/models/characters/aid-mask.glb',
] as const;

const STAGED_PATHS = [
  ...Object.values(STAGED_FURNITURE_MODELS),
  ...STAGED_CHARACTER_MODELS,
  ...STAGED_ACCESSORY_MODELS,
];

const toManifestFile = (modelPath: string): string => modelPath.replace(/^\/models\//, '');

interface GlbJsonLike {
  animations?: Array<{ name?: string }>;
  skins?: Array<{ joints?: number[] }>;
  nodes?: Array<{ name?: string }>;
}

interface ManifestFileEntry {
  file: string;
  provenance?: string;
  official?: { evidence?: string; pathInZip?: string };
  checkedAt?: string;
  mirror?: unknown;
  previous?: unknown;
}

const manifest = assets.readManifest() as { files: ManifestFileEntry[] };
const actualAssets = assets.readAssetFacts();
const readGlbJson = (assets as unknown as { glbJson(buf: Buffer): GlbJsonLike | null }).glbJson;

test('S1: staged model lists match the 58 furniture, 8 characters and 2 accessories with no overlap and all allow-listed', () => {
  const stagedFurniture = Object.values(STAGED_FURNITURE_MODELS);
  assert.deepEqual(stagedFurniture, [...EXPECTED_STAGED_FURNITURE]);
  assert.deepEqual([...STAGED_CHARACTER_MODELS], [...EXPECTED_STAGED_CHARACTERS]);
  assert.deepEqual([...STAGED_ACCESSORY_MODELS], [...EXPECTED_STAGED_ACCESSORIES]);
  assert.equal(stagedFurniture.length, 58);
  assert.equal(STAGED_CHARACTER_MODELS.length, 8);
  assert.equal(STAGED_ACCESSORY_MODELS.length, 2);

  const allGroups: ReadonlyArray<readonly string[]> = [
    Object.values(FURNITURE_MODELS),
    CHARACTER_MODELS,
    stagedFurniture,
    STAGED_CHARACTER_MODELS,
    STAGED_ACCESSORY_MODELS,
  ];
  const seen = new Set<string>();
  for (const group of allGroups) {
    for (const p of group) {
      assert.equal(seen.has(p), false, `duplicate model path across lists: ${p}`);
      seen.add(p);
    }
  }

  for (const p of STAGED_PATHS) {
    assert.equal(isAllowedModelPath(p), true, `isAllowedModelPath(${p})`);
    assert.equal(isAllowedResourceUrl(ORIGIN + p, ORIGIN), true, `isAllowedResourceUrl(${p})`);
  }
});

test('S2: rendered views are unchanged (furniture keys, active characters and appearance registry untouched)', () => {
  assert.equal(Object.keys(FURNITURE_BY_ASSET_KEY).length, 12);
  assert.equal(CHARACTER_MODELS.length, 8);
  for (const modelPath of STAGED_CHARACTER_MODELS) {
    const name = modelPath.slice(modelPath.lastIndexOf('/') + 1).replace(/^character-/, '').replace(/\.glb$/, '');
    const key = `character.${name}.default`;
    assert.equal(Object.hasOwn(APPEARANCE_REGISTRY, key), false, `${key} must not be in APPEARANCE_REGISTRY`);
  }
  assert.equal(furnitureModelOf('furniture.bookcase-open.default'), null);
});

test('S3: measured triangle counts stay within per-category limits', () => {
  const FURNITURE_MAX_TRIANGLES = 800;
  const CHARACTER_MAX_TRIANGLES = 1000;
  const ACCESSORY_MAX_TRIANGLES = 500;

  for (const entry of manifest.files) {
    const facts = actualAssets.get(entry.file);
    assert.ok(facts, `missing actual asset facts for ${entry.file}`);
    if (entry.file.startsWith('furniture/') && entry.file.endsWith('.glb')) {
      assert.ok(
        facts.triangles !== null && facts.triangles <= FURNITURE_MAX_TRIANGLES,
        `${entry.file}: ${facts.triangles} triangles exceeds ${FURNITURE_MAX_TRIANGLES}`,
      );
    } else if (entry.file.startsWith('characters/character-') && entry.file.endsWith('.glb')) {
      assert.ok(
        facts.triangles !== null && facts.triangles <= CHARACTER_MAX_TRIANGLES,
        `${entry.file}: ${facts.triangles} triangles exceeds ${CHARACTER_MAX_TRIANGLES}`,
      );
    } else if (entry.file.startsWith('characters/aid-') && entry.file.endsWith('.glb')) {
      assert.ok(
        facts.triangles !== null && facts.triangles <= ACCESSORY_MAX_TRIANGLES,
        `${entry.file}: ${facts.triangles} triangles exceeds ${ACCESSORY_MAX_TRIANGLES}`,
      );
    }
  }
});

test('S4: total size of the 68 staged models is within the 2,800,000 byte budget', (t) => {
  const STAGED_BUDGET_BYTES = 2_800_000;
  let totalBytes = 0;
  for (const p of STAGED_PATHS) {
    const rel = toManifestFile(p);
    const facts = actualAssets.get(rel);
    assert.ok(facts, `missing actual asset facts for ${rel}`);
    totalBytes += facts.bytes;
  }
  t.diagnostic(`staged models total bytes: ${totalBytes}`);
  assert.ok(totalBytes <= STAGED_BUDGET_BYTES, `staged total ${totalBytes} exceeds ${STAGED_BUDGET_BYTES}`);
});

test('S5: all 8 staged characters match character-male-a.glb animation names (32 clips including CLIPS) and skeleton joints', () => {
  const readGlb = (rel: string): GlbJsonLike => {
    const parsed = readGlbJson(readFileSync(path.join(assets.MODELS_DIR, rel)));
    assert.ok(parsed, `invalid GLB: ${rel}`);
    return parsed;
  };
  const clipNames = (glb: GlbJsonLike): string[] =>
    (glb.animations ?? []).map((a) => a.name ?? '').sort();
  const jointNames = (glb: GlbJsonLike): string[] => {
    const joints = glb.skins?.[0]?.joints ?? [];
    const nodes = glb.nodes ?? [];
    return joints.map((idx) => nodes[idx]?.name ?? '');
  };

  const baseline = readGlb('characters/character-male-a.glb');
  const expectedClips = clipNames(baseline);
  const expectedJoints = jointNames(baseline);
  assert.equal(expectedClips.length, 32);
  assert.ok(expectedJoints.length > 0);
  for (const requiredClip of Object.values(CLIPS)) {
    assert.ok(expectedClips.includes(requiredClip), `baseline missing CLIPS.${requiredClip}`);
  }

  for (const p of STAGED_CHARACTER_MODELS) {
    const rel = toManifestFile(p);
    const glb = readGlb(rel);
    const clips = clipNames(glb);
    assert.equal(clips.length, 32, `${rel}: clip count`);
    assert.deepEqual(clips, expectedClips, `${rel}: clip names differ from character-male-a.glb`);
    for (const requiredClip of Object.values(CLIPS)) {
      assert.ok(clips.includes(requiredClip), `${rel}: missing clip ${requiredClip}`);
    }
    assert.deepEqual(jointNames(glb), expectedJoints, `${rel}: skeleton joints differ from character-male-a.glb`);
  }
});

test('S6: staged characters and accessories reference only Textures/colormap.png; staged furniture references no images', () => {
  for (const p of [...STAGED_CHARACTER_MODELS, ...STAGED_ACCESSORY_MODELS]) {
    const rel = toManifestFile(p);
    const facts = actualAssets.get(rel);
    assert.ok(facts, `missing facts for ${rel}`);
    assert.deepEqual(facts.images, ['Textures/colormap.png'], rel);
  }
  for (const p of Object.values(STAGED_FURNITURE_MODELS)) {
    const rel = toManifestFile(p);
    const facts = actualAssets.get(rel);
    assert.ok(facts, `missing facts for ${rel}`);
    assert.deepEqual(facts.images, [], rel);
  }
});

test('S7: every staged manifest entry is official, points at its zip path, has no mirror/previous, and has a valid checkedAt date', () => {
  const byFile = new Map(manifest.files.map((e) => [e.file, e]));
  const datePattern = /^\d{4}-\d{2}-\d{2}$/;

  for (const p of STAGED_PATHS) {
    const rel = toManifestFile(p);
    const fileName = path.posix.basename(rel);
    const entry = byFile.get(rel);
    assert.ok(entry, `missing manifest entry for ${rel}`);
    assert.equal(entry.provenance, 'official', rel);
    const expectedZipPath = rel.startsWith('furniture/')
      ? `Models/GLTF format/${fileName}`
      : `Models/GLB format/${fileName}`;
    assert.equal(entry.official?.pathInZip, expectedZipPath, rel);
    assert.equal(Object.hasOwn(entry, 'mirror'), false, `${rel}: unexpected mirror`);
    assert.equal(Object.hasOwn(entry, 'previous'), false, `${rel}: unexpected previous`);
    assert.match(entry.checkedAt ?? '', datePattern, `${rel}: checkedAt format`);
    assert.ok(!Number.isNaN(Date.parse(`${entry.checkedAt}T00:00:00Z`)), `${rel}: checkedAt valid date`);
  }
});
