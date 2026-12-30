import assert from 'node:assert/strict';
import test from 'node:test';
import type { Office3DDiyConfig, Office3DDiyItem } from '@agent-office/shared';
import {
  ACCESSORY_MODELS, FURNITURE_MODELS, ITEM_PREFIX, MADE_MODELS, OPTIONAL_PIECES, STORAGE_OFFSET,
  activePieces, drawnModel, isAllowedModelPath, isAllowedResourceUrl, normalizeConfig, readArrangement, withLighting, withPiece,
} from '../../src/office3d/logic/furniture.ts';
import { planRoom } from '../../src/office3d/logic/layout.ts';
import { LEGACY_SCENE_KEYS, cleanLegacySceneKeys } from '../../src/office3d/logic/legacy.ts';
import {
  CHARACTER_MODELS, assignCharacterModels, buildProfile, nameWithTool, stableHash,
} from '../../src/office3d/logic/profile.ts';
import { canBeCheaper, cheaperQuality, dearerQuality, initialQuality, isSimplest, nextQuality } from '../../src/office3d/logic/quality.ts';
import { clockOverride, lampLevel, lightAt, phaseAt } from '../../src/office3d/logic/lighting.ts';
import * as assets from '../../../../scripts/assets-notices.mjs';
import type { AssetFacts } from '../../../../scripts/assets-notices.mjs';

const ORIGIN = 'http://127.0.0.1:3001';

const legacyBox: Office3DDiyItem = { id: 'diy_1', name: '自定义立方体 1', shape: 'box', x: 8, y: 0, z: 6, sx: 1, sy: 1, sz: 1,
  rotationY: 0, color: '#38bdf8', material: 'matte', animation: 'none', visible: true };
const legacyRemote: Office3DDiyItem = { ...legacyBox, id: 'diy_2', shape: 'glb', glbUrl: 'https://example.com/model.glb' };
const legacyLocalUnknown: Office3DDiyItem = { ...legacyBox, id: 'diy_3', shape: 'glb', glbUrl: '/models/furniture/pingPongTable.glb' };
const oldConfig: Office3DDiyConfig = { lightingMode: 'on', items: [legacyBox, legacyRemote, legacyLocalUnknown],
  avatarGlbUrl: 'https://example.com/avatar.glb', updatedAt: 1 };

test('only the characters and the 65 Kenney furniture models can be loaded', () => {
  assert.equal(Object.keys(FURNITURE_MODELS).length, 65);
  for (const p of [...Object.values(FURNITURE_MODELS), ...CHARACTER_MODELS]) assert.ok(isAllowedModelPath(p), p);
  for (const bad of ['https://example.com/a.glb', '//example.com/models/furniture/desk.glb', '/models/furniture/pingPongTable.glb',
    '/models/furniture/../characters/x.glb', '/models/furniture/desk.glb?x=1', 'models/furniture/desk.glb', '', null, 42,
    'javascript:alert(1)', '/models/concept-refs/desk-set.jpg']) {
    assert.equal(isAllowedModelPath(bad), false, String(bad));
  }
});

test('resources a model references must be same-origin allow-listed paths or the loader\'s own blob/data URLs', () => {
  assert.ok(isAllowedResourceUrl(ORIGIN + '/models/characters/Textures/colormap.png', ORIGIN));
  assert.ok(isAllowedResourceUrl('/models/furniture/desk.glb', ORIGIN));
  assert.ok(isAllowedResourceUrl('blob:' + ORIGIN + '/1234', ORIGIN));
  assert.ok(isAllowedResourceUrl('data:image/png;base64,AAAA', ORIGIN));
  for (const bad of ['https://example.com/models/furniture/desk.glb', 'http://127.0.0.1:9999/models/furniture/desk.glb',
    ORIGIN + '/models/furniture/desk.glb?v=2', ORIGIN + '/api/office3d/diy-config', ORIGIN + '/models/characters/Textures/other.png',
    'file:///etc/passwd', 'http://user:pw@127.0.0.1:3001/models/furniture/desk.glb']) {
    assert.equal(isAllowedResourceUrl(bad, ORIGIN), false, bad);
  }
});

test('old stored items are not rendered and are kept in storage when the user arranges something', () => {
  assert.equal(readArrangement(oldConfig).size, 0, 'primitive shapes and models from addresses are ignored');
  const next = withPiece(oldConfig, 'plant', { on: true, spot: 1 });
  assert.deepEqual(next.items.slice(0, 3), oldConfig.items, 'old items untouched');
  assert.equal(next.avatarGlbUrl, oldConfig.avatarGlbUrl, 'the stored avatar address is kept (and ignored)');
  assert.equal(next.lightingMode, 'on');
  const item = next.items[3];
  assert.equal(item.id, ITEM_PREFIX + 'plant');
  assert.equal(item.shape, 'glb');
  assert.equal(item.glbUrl, FURNITURE_MODELS.plantSmall2);
  assert.deepEqual(readArrangement(next).get('plant'), { on: true, spot: 1 });
});

test('pieces written by the view fit the ranges the kernel keeps (x 0.2..15.8, z 0.2..11.8, y 0..4)', () => {
  for (const piece of OPTIONAL_PIECES) {
    piece.spots.forEach((s, spot) => {
      const item = withPiece({ lightingMode: 'auto', items: [] }, piece.id, { on: true, spot }).items[0];
      assert.ok(item.x >= 0.2 && item.x <= 15.8 && item.z >= 0.2 && item.z <= 11.8 && item.y >= 0 && item.y <= 4, piece.id);
      assert.ok(item.rotationY >= -360 && item.rotationY <= 360);
      assert.ok(isAllowedModelPath(item.glbUrl));
      assert.ok(item.name.length <= 48 && item.id.length <= 48);
      assert.ok(Math.abs(item.x - STORAGE_OFFSET.x - s.x) < 1e-9);
    });
  }
});

test('switching a piece off keeps its place; switching again updates the same item', () => {
  let cfg = withPiece({ lightingMode: 'auto', items: [] }, 'bear', { on: true, spot: 1 });
  cfg = withPiece(cfg, 'bear', { on: false, spot: 1 });
  assert.equal(cfg.items.length, 1);
  assert.deepEqual(readArrangement(cfg).get('bear'), { on: false, spot: 1 });
  assert.deepEqual(activePieces(readArrangement(cfg), planRoom(4)), []);
  cfg = withPiece(cfg, 'bear', { on: true, spot: 0 });
  assert.equal(activePieces(readArrangement(cfg), planRoom(4))[0].piece.id, 'bear');
});

test('a legacy bear record with glbUrl /models/furniture/bear.glb stays allow-listed, reads back unchanged and draws as made:teddy', () => {
  const legacyBearPath = '/models/furniture/bear.glb';
  const storedBear: Office3DDiyItem = {
    id: ITEM_PREFIX + 'bear',
    name: '小熊',
    shape: 'glb',
    glbUrl: legacyBearPath,
    x: -2.45 + STORAGE_OFFSET.x,
    y: 0,
    z: 2.2 + STORAGE_OFFSET.z,
    sx: 1,
    sy: 1,
    sz: 1,
    rotationY: 30,
    color: '#ffffff',
    material: 'matte',
    animation: 'none',
    visible: true,
  };
  const cfg = normalizeConfig({ lightingMode: 'auto', items: [storedBear] });
  assert.deepEqual(cfg.items, [storedBear]);
  assert.equal(isAllowedModelPath(legacyBearPath), true);
  assert.equal(isAllowedResourceUrl(ORIGIN + legacyBearPath, ORIGIN), true);
  const arrangement = readArrangement(cfg);
  assert.deepEqual(arrangement.get('bear'), { on: true, spot: 0 });
  const active = activePieces(arrangement, planRoom(4));
  assert.equal(active.length, 1);
  assert.equal(active[0].piece.id, 'bear');
  assert.equal(active[0].piece.model, legacyBearPath);
  assert.equal(drawnModel(active[0].piece.model), MADE_MODELS.teddy);
  const rewritten = withPiece({ lightingMode: 'auto', items: [] }, 'bear', { on: true, spot: 0 });
  assert.deepEqual(rewritten.items, [storedBear]);
});

test('an item with our prefix but a model that is not the piece\'s model is ignored', () => {
  const forged: Office3DDiyItem = { ...legacyBox, id: ITEM_PREFIX + 'plant', shape: 'glb', glbUrl: 'https://example.com/x.glb' };
  assert.equal(readArrangement({ items: [forged] }).size, 0);
  assert.equal(readArrangement({ items: [{ ...forged, glbUrl: FURNITURE_MODELS.plantSmall2, x: NaN }] }).size, 0);
});

test('stored configs are read defensively', () => {
  assert.deepEqual(normalizeConfig(null), { lightingMode: 'auto', items: [] });
  assert.equal(normalizeConfig({ lightingMode: 'disco', items: 'x' }).lightingMode, 'auto');
  assert.deepEqual(readArrangement(normalizeConfig({ items: [null, 1, 'x', {}] })), new Map());
  assert.equal(withLighting(oldConfig, 'off').lightingMode, 'off');
  assert.equal(withPiece(oldConfig, 'nope', { on: true, spot: 0 }), oldConfig);
});

test('old scene and quality keys are removed without crashing, whatever their values', () => {
  const store = new Map<string, string>([['ao.scene3d.theme', 'cyberlab'], ['ao.scene3d.quality', '{"broken"'], ['ao.theme.mode', 'light']]);
  cleanLegacySceneKeys({ removeItem: k => void store.delete(k) });
  assert.deepEqual([...store.keys()], ['ao.theme.mode']);
  assert.deepEqual([...LEGACY_SCENE_KEYS], ['ao.scene3d.theme', 'ao.scene3d.quality']);
  cleanLegacySceneKeys({ removeItem: () => { throw new Error('SecurityError'); } });
  cleanLegacySceneKeys(null);
});

test('each member keeps the same character, and people on screen do not share one while others are unused', () => {
  const ids = ['claude', 'codex', 'gemini', 'qwen'];
  const a = assignCharacterModels(ids);
  const b = assignCharacterModels([...ids].reverse());
  assert.deepEqual([...a.entries()].sort(), [...b.entries()].sort(), 'order of input does not matter');
  assert.equal(new Set(a.values()).size, ids.length);
  const eight = assignCharacterModels(['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h']);
  assert.equal(new Set(eight.values()).size, 8);
  const ten = assignCharacterModels(['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j']);
  assert.equal(ten.size, 10);
  assert.equal(stableHash('claude'), stableHash('claude'));
});

test('until profiles exist the display name is the tool name, shown once', () => {
  const p = buildProfile({ id: 'claude', toolName: 'Claude Code', kind: 'cli' }, CHARACTER_MODELS[0], { tileBg: '#D97757', tileBorder: '#fff' });
  assert.equal(p.displayName, 'Claude Code');
  assert.deepEqual(nameWithTool(p), { name: 'Claude Code', tool: null });
  assert.deepEqual(nameWithTool({ displayName: '小林', toolName: 'Claude Code' }), { name: '小林', tool: 'Claude Code' });
  assert.equal(p.voiceLine, undefined, 'no invented voice line');
});

test('light follows the local time: day, dusk, evening, night', () => {
  assert.equal(phaseAt(12 * 60), 'day');
  assert.equal(phaseAt(17 * 60 + 30), 'dusk');
  assert.equal(phaseAt(20 * 60), 'evening');
  assert.equal(phaseAt(2 * 60), 'night');
  const noon = lightAt(12 * 60);
  const night = lightAt(23 * 60);
  assert.ok(noon.sun.intensity > 1 && night.sun.intensity === 0);
  assert.equal(noon.lamps, 0);
  assert.equal(night.lamps, 1);
  assert.ok(lightAt(18 * 60 + 15).sun.color !== noon.sun.color, 'warmer light at dusk');
  for (let m = 0; m < 1440; m += 15) {
    for (const mode of ['auto', 'on', 'off'] as const) {
      const l = lightAt(m, mode);
      assert.ok(l.fill.intensity >= 0.9, `never a dark room (${m}, ${mode})`);
      assert.match(l.sun.color, /^#[0-9a-f]{6}$/);
    }
  }
});

test('lamps fade in from 17:30 to 18:30 and out from 06:30 to 07:30; the stored mode overrides the clock', () => {
  assert.equal(lampLevel(17 * 60 + 29, 'auto'), 0);
  assert.equal(lampLevel(18 * 60, 'auto'), 0.5);
  assert.equal(lampLevel(18 * 60 + 30, 'auto'), 1);
  assert.equal(lampLevel(7 * 60, 'auto'), 0.5);
  assert.equal(lampLevel(12 * 60, 'on'), 1);
  assert.equal(lampLevel(23 * 60, 'off'), 0);
  assert.ok(lightAt(23 * 60, 'off').fill.intensity > lightAt(23 * 60, 'auto').fill.intensity, 'lamps off at night: more fill');
});

test('the test clock is read only from a numeric global and ignored otherwise', () => {
  assert.equal(clockOverride({ __AO_OFFICE3D_CLOCK__: 1170 }), 1170);
  for (const bad of [undefined, null, {}, { __AO_OFFICE3D_CLOCK__: '1170' }, { __AO_OFFICE3D_CLOCK__: 2000 }, { __AO_OFFICE3D_CLOCK__: NaN }]) {
    assert.equal(clockOverride(bad), null);
  }
});

test('quality is picked from the device and steps down when frames are slow; every step has shadows', () => {
  const fast = initialQuality({ devicePixelRatio: 2, hardwareConcurrency: 8 });
  assert.deepEqual(fast, { level: 0, dpr: 2, shadowMapSize: 2048 });
  const soft = initialQuality({ devicePixelRatio: 1, softwareRenderer: true });
  assert.equal(soft.level, 2);
  assert.equal(nextQuality(fast, 16, 2), fast);
  const lower = nextQuality(fast, 50, 2);
  assert.ok(lower.level === 1 && lower.dpr === 1.5);
  let q = fast;
  for (let i = 0; i < 10; i++) q = nextQuality(q, 80, 2);
  assert.deepEqual(q, { level: 3, dpr: 1, shadowMapSize: 512 });
  assert.deepEqual([fast, lower, soft, q].map(isSimplest), [false, false, false, true]);
  // An office left alone never goes down to the step on which nobody walks.
  assert.deepEqual([fast, lower, soft, q].map(canBeCheaper), [true, true, false, false]);
  assert.deepEqual(cheaperQuality(fast, 2), lower);
  assert.equal(cheaperQuality(soft, 1), soft);
  // And back up a step at a time, to what the device began with and no further.
  const up: number[] = [];
  for (let i = 0; i < 5; i++) { q = dearerQuality(q, lower, 2); up.push(q.level); }
  assert.deepEqual(up, [2, 1, 1, 1, 1]);
  assert.deepEqual(q, lower);
  assert.equal(dearerQuality(q, q, 2), q);
});

// The asset manifest (public/models/ASSETS.json): the folder, the manifest and the code's allow-list must
// agree file by file, every file must be verified CC0, and THIRD-PARTY-NOTICES.md section 2 is generated from it.
const manifest = assets.readManifest();
const actualAssets = assets.readAssetFacts();
const registry = {
  models: new Set<string>([
    ...Object.values(FURNITURE_MODELS),
    ...CHARACTER_MODELS,
    ...ACCESSORY_MODELS,
  ]),
  isAllowedTexture: (p: string) => isAllowedResourceUrl(ORIGIN + p, ORIGIN),
};
const clone = <T>(v: T): T => structuredClone(v);

// Block B9 compared every file with the official kenney.nl zips (downloaded 2026-12-18) and block B9b
// replaced the character files with the official Mini Characters 2.0 ones. A file is "official" when it is
// byte-identical to a file in an official zip; a mirror copy would have to be listed here with the reason.
// The list is empty: one mirror file turns the test red.
const MIRROR_EXCEPTIONS: Readonly<Record<string, string>> = Object.freeze({});

type ManifestEntry = { file: string; provenance?: unknown; official?: { evidence?: string }; evidence?: string[] };
/** Every file is official (pointing at a recorded official-pack download) or a listed mirror exception. */
function provenanceProblems(m: { files: ManifestEntry[]; evidence: Record<string, { kind?: string }> },
  exceptions: Readonly<Record<string, string>>): string[] {
  const problems: string[] = [];
  const files = new Set(m.files.map(e => e.file));
  for (const e of m.files) {
    if (e.provenance === 'official') {
      const id = e.official?.evidence;
      const ev = typeof id === 'string' && Object.hasOwn(m.evidence, id) ? m.evidence[id] : undefined;
      if (ev?.kind !== 'official-pack') problems.push(`${e.file}: official but official.evidence ${id} is not a recorded official-pack download`);
      else if (!e.evidence?.includes(id!)) problems.push(`${e.file}: official.evidence ${id} is not in its evidence list`);
      if (Object.hasOwn(exceptions, e.file)) problems.push(`${e.file}: official but still in the mirror-exception list`);
    } else if (e.provenance === 'mirror') {
      if (!Object.hasOwn(exceptions, e.file)) problems.push(`${e.file}: mirror but not in the mirror-exception list`);
    } else {
      problems.push(`${e.file}: provenance ${JSON.stringify(e.provenance)} is neither official nor mirror`);
    }
  }
  for (const [f, why] of Object.entries(exceptions)) {
    if (!files.has(f)) problems.push(`${f}: in the mirror-exception list but not in the manifest`);
    if (!why.trim()) problems.push(`${f}: a mirror exception needs a reason`);
  }
  return problems;
}

test('the model folder, ASSETS.json and the allow-list agree; every asset is verified CC0 with recorded evidence', () => {
  assert.deepEqual(assets.checkAssets(manifest, actualAssets, registry), []);
  assert.equal(manifest.files.length, actualAssets.size);
  for (const e of manifest.files) {
    assert.equal(e.license, 'CC0-1.0', e.file);
    assert.equal(e.licenseStatus, 'verified', e.file);
  }
  assert.deepEqual(provenanceProblems(manifest, MIRROR_EXCEPTIONS), []);
  // Only the manifest itself, the human-readable licence note and the pictures made of the assets are not assets.
  const all = assets.listFiles(assets.MODELS_DIR);
  assert.deepEqual(all.filter((f: string) => !actualAssets.has(f) && !/^thumbs\/[a-z0-9.-]+\.png$/.test(f)), ['ASSETS.json', 'LICENSE-CC0.txt']);
});

test('THIRD-PARTY-NOTICES.md section 2 is exactly what the script generates from ASSETS.json', async () => {
  const { readFileSync } = await import('node:fs');
  const doc = readFileSync(assets.NOTICES_PATH, 'utf8').replace(/\r\n/g, '\n');
  assert.equal(assets.spliceNotices(doc, assets.renderNotices(manifest)), doc,
    'out of date: run node scripts/assets-notices.mjs --write');
  for (const e of manifest.files) assert.ok(doc.includes('`' + e.file + '`'), e.file);
});

test('the asset check turns red for an extra file, a missing file, a changed file or a non-CC0 licence', () => {
  const desk = 'furniture/desk.glb';
  const red = (m: unknown, actual: ReadonlyMap<string, AssetFacts>, reg = registry): string[] => assets.checkAssets(m, actual, reg);

  const extra = new Map<string, AssetFacts>(actualAssets);
  extra.set('furniture/pingPongTable.glb', { ...actualAssets.get(desk)! });
  assert.match(red(manifest, extra).join('\n'), /pingPongTable\.glb: in the folder but not in the manifest/);

  const missing = new Map<string, AssetFacts>(actualAssets);
  missing.delete(desk);
  assert.match(red(manifest, missing).join('\n'), /desk\.glb: in the manifest but not in the folder/);

  const changed = new Map<string, AssetFacts>(actualAssets);
  changed.set(desk, { ...actualAssets.get(desk)!, sha256: '0'.repeat(64) });
  assert.match(red(manifest, changed).join('\n'), /desk\.glb: sha256 differs/);

  for (const license of ['CC-BY-4.0', 'cc0', '', undefined]) {
    const m = clone(manifest);
    // Seen as an entry that may lack a licence, so the undefined case type-checks too.
    const entry: { license?: string } = m.files.find((e: { file: string }) => e.file === desk)!;
    entry.license = license;
    assert.match(red(m, actualAssets).join('\n'), /desk\.glb: licence .* is not CC0-1\.0/, String(license));
  }
  const unverified = clone(manifest);
  unverified.files.find((e: { file: string }) => e.file === desk)!.licenseStatus = 'unverified';
  assert.match(red(unverified, actualAssets).join('\n'), /desk\.glb: licence is not verified/);

  const noEvidence = clone(manifest);
  noEvidence.files.find((e: { file: string }) => e.file === desk)!.evidence = ['nowhere'];
  assert.match(red(noEvidence, actualAssets).join('\n'), /evidence nowhere is not recorded/);

  // Registry side: a model the code loads but the manifest does not list, and a listed model the code never loads.
  const moreCode = { ...registry, models: new Set([...registry.models, '/models/furniture/sofa.glb']) };
  assert.match(red(manifest, actualAssets, moreCode).join('\n'), /sofa\.glb: the code loads it but the manifest does not list it/);
  const lessCode = { ...registry, models: new Set([...registry.models].filter(m => !m.endsWith(desk))) };
  assert.match(red(manifest, actualAssets, lessCode).join('\n'), /desk\.glb: a model the code never loads/);

  // A texture a model references must be listed too.
  const noTexture = clone(manifest);
  noTexture.files = noTexture.files.filter((e: { file: string }) => !e.file.endsWith('colormap.png'));
  assert.match(red(noTexture, actualAssets).join('\n'), /references characters\/Textures\/colormap\.png, which is not in the manifest/);

  const badKey = clone(manifest);
  badKey.assetKeys['furniture/desk'] = { kind: 'file', file: desk };
  badKey.assetKeys['character.ghost.default'] = { kind: 'file', file: 'characters/ghost.glb' };
  const keyProblems = red(badKey, actualAssets).join('\n');
  assert.match(keyProblems, /asset key furniture\/desk: not <category>\.<item>\.<variant>/);
  assert.match(keyProblems, /asset key character\.ghost\.default: file characters\/ghost\.glb is not in the manifest/);
});

test('official files must point at a recorded kenney.nl download; mirror files must be listed exceptions with the official difference', () => {
  const desk = 'furniture/desk.glb';
  const male = 'characters/character-male-a.glb';
  const red = (m: unknown): string => assets.checkAssets(m, actualAssets, registry).join('\n');
  const pick = (m: { files: ManifestEntry[] }, f: string) => m.files.find(e => e.file === f) as Record<string, any>;

  // The exact set of mirror files is pinned: none. All 83 files (65 furniture, 16 characters, 1 face accessory, 1 colour map) are official.
  assert.deepEqual(manifest.files.filter((e: ManifestEntry) => e.provenance === 'mirror').map((e: ManifestEntry) => e.file).sort(),
    Object.keys(MIRROR_EXCEPTIONS).sort());
  assert.equal(manifest.files.filter((e: ManifestEntry) => e.provenance === 'official').length, 83);
  const B9B_REPLACED = new Set([
    'characters/Textures/colormap.png',
    'characters/character-female-a.glb',
    'characters/character-female-b.glb',
    'characters/character-female-c.glb',
    'characters/character-female-d.glb',
    'characters/character-male-a.glb',
    'characters/character-male-b.glb',
    'characters/character-male-c.glb',
    'characters/character-male-d.glb',
  ]);
  for (const e of manifest.files) {
    if (e.pack !== 'Mini Characters') continue;
    if (B9B_REPLACED.has(e.file)) {
      // The character files are the official 2.0 files; the mirror copies they replaced are kept as history.
      assert.equal(e.provenance, 'official', e.file);
      assert.equal(e.official?.evidence, 'kenney-mini-characters-official-zip', e.file);
      assert.equal(e.official?.pathInZip, 'Models/GLB format/' + e.file.slice('characters/'.length), e.file);
      assert.equal(manifest.evidence['kenney-mini-characters-official-zip'].packVersion, '2.0');
      assert.equal(e.previous?.provenance, 'mirror', e.file);
      assert.notEqual(e.previous?.sha256, e.sha256, e.file);
    } else {
      assert.equal(e.provenance, 'official', e.file);
      assert.equal(e.official?.evidence, 'kenney-mini-characters-official-zip', e.file);
      assert.equal(e.official?.pathInZip, 'Models/GLB format/' + e.file.slice('characters/'.length), e.file);
      assert.equal(Object.hasOwn(e, 'previous'), false, e.file);
    }
  }
  for (const e of manifest.files) {
    if (e.provenance !== 'official') continue;
    const ev = manifest.evidence[e.official.evidence];
    assert.equal(ev.kind, 'official-pack', e.file);
    assert.equal(new URL(ev.downloadUrl).hostname, 'kenney.nl', e.file);
    assert.match(ev.zipSha256, /^[0-9a-f]{64}$/, e.file);
  }

  // A file turned back to mirror: red in the provenance check and in the asset check (no officialComparison).
  const back = clone(manifest);
  pick(back, desk).provenance = 'mirror';
  assert.match(provenanceProblems(back, MIRROR_EXCEPTIONS).join('\n'), /desk\.glb: mirror but not in the mirror-exception list/);
  assert.match(red(back), /desk\.glb: a mirror copy needs officialComparison/);

  // A mirror copy (made up here from an official file: the checks are kept for any future mirror file) is
  // valid only as a listed exception that says how the official file differs.
  const mirrored = clone(manifest);
  const asMirror = pick(mirrored, male);
  delete asMirror.official;
  asMirror.provenance = 'mirror';
  asMirror.mirror = { repo: 'shorepine/kenney', commit: '0'.repeat(40), url: 'https://github.com/shorepine/kenney', gitBlobSha1: actualAssets.get(male)!.gitBlobSha1 };
  asMirror.officialComparison = { evidence: 'kenney-mini-characters-official-zip', pathInZip: 'Models/GLB format/character-male-a.glb', result: 'different', sha256: '1'.repeat(64), bytes: 1 };
  const listed = { [male]: 'made up for the test' };
  assert.equal(red(mirrored), '');
  assert.deepEqual(provenanceProblems(mirrored, listed), []);

  // The exception list may not grow or shrink.
  assert.match(provenanceProblems(mirrored, MIRROR_EXCEPTIONS).join('\n'), /character-male-a\.glb: mirror but not in the mirror-exception list/);
  assert.match(provenanceProblems(manifest, { ...MIRROR_EXCEPTIONS, [desk]: 'x' }).join('\n'), /desk\.glb: official but still in the mirror-exception list/);
  assert.match(provenanceProblems(manifest, { ...MIRROR_EXCEPTIONS, 'furniture/sofa.glb': 'x' }).join('\n'), /sofa\.glb: in the mirror-exception list but not in the manifest/);
  assert.match(provenanceProblems(mirrored, { [male]: ' ' }).join('\n'), /male-a\.glb: a mirror exception needs a reason/);
  assert.match(provenanceProblems(manifest, listed).join('\n'), /male-a\.glb: official but still in the mirror-exception list/);
  const odd = clone(manifest);
  pick(odd, desk).provenance = 'copied';
  assert.match(provenanceProblems(odd, MIRROR_EXCEPTIONS).join('\n'), /desk\.glb: provenance "copied" is neither official nor mirror/);

  // Official evidence that does not exist, is not an official-pack record, or is the wrong pack.
  const gone = clone(manifest);
  pick(gone, desk).official.evidence = 'kenney-furniture-kit-nowhere';
  assert.match(provenanceProblems(gone, MIRROR_EXCEPTIONS).join('\n'), /desk\.glb: official but official\.evidence kenney-furniture-kit-nowhere/);
  assert.match(red(gone), /desk\.glb: official\.evidence kenney-furniture-kit-nowhere is not recorded/);
  const pageOnly = clone(manifest);
  pick(pageOnly, desk).official.evidence = 'kenney-furniture-kit-page';
  assert.match(red(pageOnly), /desk\.glb: official\.evidence kenney-furniture-kit-page is not an official-pack record/);
  const wrongPack = clone(manifest);
  pick(wrongPack, desk).official.evidence = 'kenney-mini-characters-official-zip';
  pick(wrongPack, desk).evidence.push('kenney-mini-characters-official-zip');
  assert.match(red(wrongPack), /desk\.glb: official\.evidence kenney-mini-characters-official-zip is the Mini Characters pack, not Furniture Kit/);
  const unlisted = clone(manifest);
  pick(unlisted, desk).evidence = pick(unlisted, desk).evidence.filter((id: string) => id !== 'kenney-furniture-kit-official-zip');
  assert.match(red(unlisted), /desk\.glb: official\.evidence kenney-furniture-kit-official-zip is not in its evidence list/);
  const escape = clone(manifest);
  pick(escape, desk).official.pathInZip = '../desk.glb';
  assert.match(red(escape), /desk\.glb: official\.pathInZip must be a relative path inside the zip/);

  // The download record itself: kenney.nl only, with the zip's size and sha256.
  const elsewhere = clone(manifest);
  elsewhere.evidence['kenney-furniture-kit-official-zip'].downloadUrl = 'https://github.com/someone/kenney/raw/main/furniture.zip';
  elsewhere.evidence['kenney-furniture-kit-official-zip'].zipSha256 = 'abc';
  const els = red(elsewhere);
  assert.match(els, /kenney-furniture-kit-official-zip: an official pack's downloadUrl must be on kenney\.nl/);
  assert.match(els, /kenney-furniture-kit-official-zip: zipSha256 is not 64 hex digits/);

  // A mirror file whose recorded official counterpart is identical should have been made official.
  const same = clone(mirrored);
  pick(same, male).officialComparison.sha256 = pick(same, male).sha256;
  assert.match(red(same), /character-male-a\.glb: the official file is identical, so provenance must be official/);
  const noWhy = clone(mirrored);
  delete pick(noWhy, male).officialComparison;
  assert.match(red(noWhy), /character-male-a\.glb: a mirror copy needs officialComparison/);
});

test('every asset key of a catalog must be in the manifest or the UI registry, and file-backed keys must be CC0', () => {
  // World ruling 23. The real built-in catalog is checked by test/office3d/catalogArt.test.ts; this
  // unit test exercises checkCatalogAssetKeys edge cases and error branches with a minimal sample.
  const sample = { items: [
    { id: 'character.male-a', category: 'character', assetKey: 'character.male-a.default' },
    { id: 'apparel.sombrero-red', category: 'apparel', slot: 'head', assetKey: 'head.sombrero.red' },
  ] };
  assert.deepEqual(assets.checkCatalogAssetKeys(sample, manifest, ['head.sombrero.red']), []);
  assert.deepEqual(assets.checkCatalogAssetKeys(sample.items, manifest, ['head.sombrero.red']), [], 'a bare item list works too');
  assert.match(assets.checkCatalogAssetKeys(sample, manifest, []).join('\n'), /apparel\.sombrero-red: asset key head\.sombrero\.red is neither in the manifest nor in the UI registry/);

  const withProcedural = clone(manifest);
  withProcedural.assetKeys['head.sombrero.red'] = { kind: 'procedural' };
  assert.deepEqual(assets.checkCatalogAssetKeys(sample, withProcedural), [], 'a procedural key in the manifest counts');
  assert.deepEqual(assets.checkCatalogAssetKeys(sample, withProcedural, []), []);

  const notCc0 = clone(manifest);
  notCc0.files.find((e: { file: string }) => e.file === 'characters/character-male-a.glb')!.license = 'CC-BY-4.0';
  assert.match(assets.checkCatalogAssetKeys(sample, notCc0, ['head.sombrero.red']).join('\n'), /character\.male-a\.default points at .* not verified CC0/);

  for (const bad of ['../etc/passwd', 'kenney/character', 'character.male-a', 'Character.Male.A', 'a.b.c.d', 'c:x.y.z', '', 42, null]) {
    const problems = assets.checkCatalogAssetKeys([{ id: 'x', assetKey: bad }], manifest, [String(bad)]);
    assert.match(problems.join('\n'), /is malformed/, String(bad));
  }
  assert.deepEqual(assets.checkCatalogAssetKeys({}, manifest), ['catalog: no item list']);
  assert.match(assets.checkCatalogAssetKeys([{ id: 'x', assetKey: 'constructor.x.y' }], manifest).join('\n'), /neither/,
    'object prototype names are not keys');
});

test('the facts read from a GLB: triangle count and the textures it references', async () => {
  const { readFileSync } = await import('node:fs');
  const { join } = await import('node:path');
  const facts = assets.fileFacts(readFileSync(join(assets.MODELS_DIR, 'characters', 'character-male-a.glb')));
  assert.deepEqual(facts.images, ['Textures/colormap.png']);
  assert.equal(facts.triangles, 771);
  assert.equal(assets.fileFacts(Buffer.from('not a model')).triangles, null);
  // A git blob id is sha1("blob <size>\0" + bytes): the empty blob is a well-known value.
  assert.equal(assets.fileFacts(Buffer.alloc(0)).gitBlobSha1, 'e69de29bb2d1d6434b8b29ae775ad8c2e48c5391');
});

test('pieces stored by the first version of the view land on a sensible place in the resized room', () => {
  // The first version stored these spots (x, z inside the kernel's range); the room now follows the team.
  for (const piece of OPTIONAL_PIECES) {
    assert.equal(piece.spots.length, piece.anchors.length, `${piece.id}: one place in the room for each stored spot`);
    piece.spots.forEach((_s, spot) => {
      // A stored item a little off its spot (hand-edited or rounded) still reads as that spot.
      const item = { ...withPiece({ lightingMode: 'auto', items: [] }, piece.id, { on: true, spot }).items[0] };
      item.x += 0.07;
      item.z -= 0.05;
      const state = readArrangement({ items: [item] }).get(piece.id);
      assert.deepEqual(state, { on: true, spot });
      for (const n of [2, 4, 8, 12]) {
        const plan = planRoom(n);
        const [drawn] = activePieces(new Map([[piece.id, state!]]), plan);
        assert.deepEqual(drawn.at, plan.anchors[piece.anchors[spot]]);
        assert.ok(Math.abs(drawn.at.x) < plan.halfW && Math.abs(drawn.at.z) < plan.halfD, `${piece.id} ${spot} inside the room of ${n}`);
      }
    });
  }
  // An out-of-range spot number is clamped to a real place.
  const [far] = activePieces(new Map([['plant', { on: true, spot: 99 }]]), planRoom(2));
  assert.ok(far.at);
});
