import assert from 'node:assert/strict';
import test from 'node:test';
import type { Office3DDiyConfig, Office3DDiyItem } from '@agent-office/shared';
import {
  FURNITURE_MODELS, ITEM_PREFIX, OPTIONAL_PIECES, STORAGE_OFFSET, activePieces, isAllowedModelPath, isAllowedResourceUrl,
  normalizeConfig, readArrangement, withLighting, withPiece,
} from '../../src/office3d/logic/furniture.ts';
import { planRoom } from '../../src/office3d/logic/layout.ts';
import { LEGACY_SCENE_KEYS, cleanLegacySceneKeys } from '../../src/office3d/logic/legacy.ts';
import { CHARACTER_MODELS, assignCharacterModels, buildProfile, nameWithTool, stableHash } from '../../src/office3d/logic/profile.ts';
import { initialQuality, nextQuality } from '../../src/office3d/logic/quality.ts';
import { clockOverride, lampLevel, lightAt, phaseAt } from '../../src/office3d/logic/lighting.ts';

const ORIGIN = 'http://127.0.0.1:3001';

const legacyBox: Office3DDiyItem = { id: 'diy_1', name: '自定义立方体 1', shape: 'box', x: 8, y: 0, z: 6, sx: 1, sy: 1, sz: 1,
  rotationY: 0, color: '#38bdf8', material: 'matte', animation: 'none', visible: true };
const legacyRemote: Office3DDiyItem = { ...legacyBox, id: 'diy_2', shape: 'glb', glbUrl: 'https://example.com/model.glb' };
const legacyLocalUnknown: Office3DDiyItem = { ...legacyBox, id: 'diy_3', shape: 'glb', glbUrl: '/models/furniture/pingPongTable.glb' };
const oldConfig: Office3DDiyConfig = { lightingMode: 'on', items: [legacyBox, legacyRemote, legacyLocalUnknown],
  avatarGlbUrl: 'https://example.com/avatar.glb', updatedAt: 1 };

test('only the 8 characters and the 16 Kenney furniture models can be loaded', () => {
  assert.equal(Object.keys(FURNITURE_MODELS).length, 16);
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

test('quality is picked from the device once and only steps down when frames are slow', () => {
  const fast = initialQuality({ devicePixelRatio: 2, hardwareConcurrency: 8 });
  assert.deepEqual(fast, { level: 0, dpr: 2, shadowMapSize: 2048 });
  const soft = initialQuality({ devicePixelRatio: 1, softwareRenderer: true });
  assert.equal(soft.level, 2);
  assert.equal(nextQuality(fast, 16, 2), fast);
  const lower = nextQuality(fast, 50, 2);
  assert.ok(lower.level === 1 && lower.dpr === 1.5);
  let q = fast;
  for (let i = 0; i < 10; i++) q = nextQuality(q, 80, 2);
  assert.deepEqual(q, { level: 3, dpr: 1, shadowMapSize: 0 });
});

test('the model folder holds exactly the allow-listed files and nothing else', async () => {
  const { readdirSync } = await import('node:fs');
  const { join, relative, sep } = await import('node:path');
  const { fileURLToPath } = await import('node:url');
  const publicDir = fileURLToPath(new URL('../../public', import.meta.url));
  const found: string[] = [];
  const walk = (dir: string): void => {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, e.name);
      if (e.isDirectory()) walk(full);
      else found.push('/' + relative(publicDir, full).split(sep).join('/'));
    }
  };
  walk(join(publicDir, 'models'));
  const expected = [...Object.values(FURNITURE_MODELS), ...CHARACTER_MODELS,
    '/models/characters/Textures/colormap.png', '/models/LICENSE-CC0.txt'].sort();
  assert.deepEqual(found.sort(), expected);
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
