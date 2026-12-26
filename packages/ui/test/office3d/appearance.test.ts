import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { CATALOG_COUNTS } from '../fixtures/catalogCounts.ts';
import { fileURLToPath } from 'node:url';
import * as THREE from 'three';
import type { EquippedItem, WorldMemberProfile } from '@agent-office/shared';
import {
  APPEARANCE_REGISTRY, ASSET_KEY_MAX, BOTTOM_COLORS, LOOK_SLOTS, SLOTS, TOP_COLORS, characterKeyOf, characterModelOf, defaultAppearance,
  defaultAppearances, isAssetKey, lookupAsset, looksOverride, paletteColor, placeOfKey, resolveAppearance, resolveAppearances,
  type LookPlace, type LookProfile,
} from '../../src/office3d/logic/appearance.ts';
import { CHARACTER_MODELS, assignCharacterModels } from '../../src/office3d/logic/profile.ts';
import { FURNITURE_BY_ASSET_KEY } from '../../src/office3d/logic/catalogArt.ts';
import { isMadeModel } from '../../src/office3d/logic/furniture.ts';
import { DECOR_REGISTRY } from '../../src/office3d/logic/decor.ts';
import { FACILITY_IDS } from '../../src/office3d/logic/facilities.ts';
import { OUTFIT_REGIONS, SHOE_TOP, outfitRegionsOf } from '../../src/office3d/scene/palette.ts';

const TEAM = ['claude', 'codex', 'gemini', 'qwen', 'cursor', 'kimi', 'copilot', 'opencode', 'aider', 'goose', 'grok', 'codebuddy'];

function equip(assetKey: string): EquippedItem {
  return { ownedId: 'own-' + assetKey, itemId: 'item-' + assetKey, assetKey };
}

function profile(over: Partial<LookProfile> = {}): LookProfile {
  return { characterKey: null, equipment: {}, ...over };
}

test('the default look of an id is locked: the same on every machine and in every session', () => {
  // If this changes, every member's clothes change on screen; change it only on purpose.
  assert.deepEqual(defaultAppearance('claude'), {
    character: 'character.female-d.default', top: 'top.shirt.orange', bottom: 'bottom.pants.khaki', head: null, face: null, hand: null, desk: null,
  });
  assert.deepEqual(defaultAppearance('codex'), {
    character: 'character.male-c.default', top: 'top.shirt.purple', bottom: 'bottom.pants.brown', head: null, face: null, hand: null, desk: null,
  });
  assert.deepEqual(defaultAppearance('opencode'), {
    character: 'character.male-a.default', top: 'top.shirt.red', bottom: 'bottom.pants.denim', head: null, face: null, hand: null, desk: null,
  });
  for (const id of TEAM) assert.deepEqual(defaultAppearance(id), defaultAppearance(id));
});

test('default characters are exactly the ones assignCharacterModels gives, member by member', () => {
  const sets: string[][] = [
    TEAM, TEAM.slice(0, 1), TEAM.slice(0, 4), TEAM.slice(0, 8), TEAM.slice(3, 11), [...TEAM].reverse(),
    Array.from({ length: 20 }, (_, i) => 'member-' + i), ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j'],
  ];
  for (const ids of sets) {
    const models = assignCharacterModels(ids);
    const looks = defaultAppearances(ids);
    assert.equal(looks.size, models.size);
    for (const [id, model] of models) {
      assert.equal(looks.get(id)!.character, characterKeyOf(model), `${id} in [${ids.join(',')}]`);
      assert.equal(characterModelOf(looks.get(id)!, id), model);
    }
  }
  // A member alone gets the model its id prefers, which is what defaultAppearance gives.
  for (const id of TEAM) assert.equal(defaultAppearance(id).character, characterKeyOf(assignCharacterModels([id]).get(id)!));
  // The clothes do not depend on who else is in the room.
  const alone = defaultAppearance('gemini');
  const inTeam = defaultAppearances(TEAM).get('gemini')!;
  assert.deepEqual({ ...inTeam, character: alone.character }, alone);
});

test('a missing profile, a null characterKey and an empty equipment all mean the default look', () => {
  const fallback = defaultAppearance('claude');
  assert.deepEqual(resolveAppearance(undefined, 'claude'), fallback);
  assert.deepEqual(resolveAppearance(null, 'claude'), fallback);
  assert.deepEqual(resolveAppearance(profile(), 'claude'), fallback);
});

test('a profile with only some slots changes those and keeps the default for the rest', () => {
  const look = resolveAppearance(profile({ equipment: { head: equip('head.cap.blue'), bottom: equip('bottom.pants.olive') } }), 'codex');
  assert.deepEqual(look, { ...defaultAppearance('codex'), head: 'head.cap.blue', bottom: 'bottom.pants.olive' });
  const full = resolveAppearance(profile({
    characterKey: 'character.female-b.default',
    equipment: { top: equip('top.shirt.teal'), bottom: equip('bottom.pants.black'), head: equip('head.headphones.black'),
      face: equip('face.glasses.round'), hand: equip('hand.mug.coffee'), desk: equip('desk.duck.yellow') },
  }), 'codex');
  assert.deepEqual(full, { character: 'character.female-b.default', top: 'top.shirt.teal', bottom: 'bottom.pants.black',
    head: 'head.headphones.black', face: 'face.glasses.round', hand: 'hand.mug.coffee', desk: 'desk.duck.yellow' });
});

test('keys the registry does not know, or that belong to another place, fall back to the default without an error', () => {
  const unknown: Array<[string, LookPlace]> = [];
  const look = resolveAppearance(profile({
    characterKey: 'character.robot-z.default',
    equipment: {
      top: equip('top.hoodie.rainbow'), bottom: equip('head.cap.blue'), head: equip('face.glasses.round'), face: equip(''),
      desk: equip('desk.lamp.../x'),
    },
  }), 'gemini', { onUnknown: (key, place) => unknown.push([key, place]) });
  assert.deepEqual(look, defaultAppearance('gemini'));
  assert.deepEqual(unknown, [['character.robot-z.default', 'character'], ['top.hoodie.rainbow', 'top'], ['head.cap.blue', 'bottom'],
    ['face.glasses.round', 'head'], ['', 'face'], ['desk.lamp.../x', 'desk']]);
  // Junk from a newer or broken kernel does not throw either.
  const junk = { characterKey: 42, equipment: { top: { assetKey: null }, head: null, toString: 'x' } } as unknown as LookProfile;
  assert.deepEqual(resolveAppearance(junk, 'gemini'), defaultAppearance('gemini'));
  assert.equal(lookupAsset('toString', 'top'), null);
  assert.equal(lookupAsset('__proto__', 'top'), null);
});

test('characterKey is a catalog item id: with the catalog its assetKey picks the model', () => {
  const catalog = new Map([['character.kenney.female-c', { id: 'character.kenney.female-c', assetKey: 'character.female-c.default' }]]);
  const look = resolveAppearance(profile({ characterKey: 'character.kenney.female-c' }), 'claude', { catalog });
  assert.equal(look.character, 'character.female-c.default');
  assert.equal(characterModelOf(look, 'claude'), '/models/characters/character-female-c.glb');
  // Without the catalog an id that is not itself a registry key is unknown: default.
  assert.equal(resolveAppearance(profile({ characterKey: 'character.kenney.female-c' }), 'claude').character, defaultAppearance('claude').character);
  // A characterKey that is already a registry key also works without a catalog.
  assert.equal(resolveAppearance(profile({ characterKey: 'character.male-b.default' }), 'claude').character, 'character.male-b.default');
});

test('a team: chosen characters win, everyone else keeps the default assignment', () => {
  const profiles = new Map<string, LookProfile>([['codex', profile({ characterKey: 'character.male-d.default', equipment: { face: equip('face.glasses.square') } })]]);
  const looks = resolveAppearances(TEAM, profiles);
  const defaults = defaultAppearances(TEAM);
  for (const id of TEAM) {
    if (id === 'codex') assert.deepEqual(looks.get(id), { ...defaults.get(id)!, character: 'character.male-d.default', face: 'face.glasses.square' });
    else assert.deepEqual(looks.get(id), defaults.get(id));
  }
});

test('every registry key is well formed, its prefix names its place, and the lists are complete', () => {
  const entries = Object.entries(APPEARANCE_REGISTRY);
  for (const [key, entry] of entries) {
    assert.equal(entry.key, key);
    assert.ok(isAssetKey(key), key);
    assert.ok(key.length <= ASSET_KEY_MAX, key);
    assert.equal(placeOfKey(key), entry.place, key);
    assert.ok(entry.label.trim().length > 0, key);
    if (entry.kind !== 'model') assert.match(entry.color, /^#[0-9a-f]{6}$/, key);
  }
  const count = (place: LookPlace) => entries.filter(([, e]) => e.place === place).length;
  assert.deepEqual(['character', ...LOOK_SLOTS].map(p => [p, count(p as LookPlace)]),
    [['character', CATALOG_COUNTS.character], ['top', 30], ['bottom', 13], ['head', 25], ['face', 14], ['desk', 9], ['hand', 16]]);
  assert.deepEqual(LOOK_SLOTS, [...SLOTS, 'hand'], 'the hand comes on top of the apparel slots');
  assert.deepEqual(entries.filter(([, e]) => e.kind === 'model').map(([, e]) => e.kind === 'model' && e.model).sort(), [...CHARACTER_MODELS].sort());
  assert.equal(new Set(entries.map(([, e]) => e.label)).size, entries.length, 'labels are unique');
  assert.equal(TOP_COLORS.length, 12);
  assert.equal(BOTTOM_COLORS.length, 8);
  for (const bad of ['', 'top.shirt', 'Top.shirt.red', 'top.shirt.red.x', 'top..red', 'top.shirt.red ', 'a'.repeat(31) + '.' + 'b'.repeat(31) + '.cc', 7, null]) {
    assert.equal(isAssetKey(bad), false, String(bad));
    if (typeof bad === 'string') assert.equal(placeOfKey(bad), null, bad);
  }
  assert.equal(placeOfKey('hat.cap.blue'), null, 'an unknown prefix has no place');
  assert.equal(paletteColor('top.shirt.red', 'top'), '#d9534f');
  assert.equal(paletteColor('top.shirt.red', 'bottom'), null);
});

test('test looks from the page global are read defensively and only as looks', () => {
  assert.equal(looksOverride(undefined), null);
  assert.equal(looksOverride({}), null);
  assert.equal(looksOverride({ __AO_OFFICE3D_LOOKS__: 'x' }), null);
  const parsed = looksOverride({ __AO_OFFICE3D_LOOKS__: [
    { agentId: 'claude', characterKey: 'character.male-a.default', equipment: { head: 'head.cap.blue', face: { assetKey: 'face.glasses.round' }, hand: 'hand.book.red', top: 3 } },
    { agentId: '' }, null, 'x', { agentId: 'codex', equipment: 'nope' },
  ] })!;
  assert.equal(parsed.length, 2);
  const [claude, codex] = parsed as [WorldMemberProfile, WorldMemberProfile];
  assert.equal(claude.characterKey, 'character.male-a.default');
  assert.deepEqual(Object.keys(claude.equipment).sort(), ['face', 'hand', 'head']);
  assert.equal(claude.equipment.face!.assetKey, 'face.glasses.round');
  assert.deepEqual(resolveAppearance(claude, 'claude'), { ...defaultAppearance('claude'), character: 'character.male-a.default',
    head: 'head.cap.blue', face: 'face.glasses.round', hand: 'hand.book.red' });
  assert.deepEqual(codex.equipment, {});
});

// ---- Outfit regions on the real models -------------------------------------------------------------

const charactersDir = join(dirname(fileURLToPath(import.meta.url)), '..', '..', 'public', 'models', 'characters');

/** The body mesh of a character GLB as three attributes, read straight from the file. */
function readBody(file: string) {
  const buf = readFileSync(join(charactersDir, file));
  const jsonLength = buf.readUInt32LE(12);
  const json = JSON.parse(buf.toString('utf8', 20, 20 + jsonLength));
  const bin = buf.subarray(20 + jsonLength + 8);
  const attribute = (i: number) => {
    const a = json.accessors[i];
    const view = json.bufferViews[a.bufferView];
    const size = ({ SCALAR: 1, VEC2: 2, VEC3: 3, VEC4: 4 } as Record<string, number>)[a.type];
    // Component types of glTF: float, unsigned byte, unsigned short, unsigned int; read as numbers.
    const read: Record<number, [bytes: number, get: (v: DataView, o: number) => number]> = {
      5126: [4, (v, o) => v.getFloat32(o, true)], 5121: [1, (v, o) => v.getUint8(o)],
      5123: [2, (v, o) => v.getUint16(o, true)], 5125: [4, (v, o) => v.getUint32(o, true)],
    };
    const [bytes, get] = read[a.componentType];
    const stride = view.byteStride ?? size * bytes;
    const data = new DataView(bin.buffer, bin.byteOffset + (view.byteOffset ?? 0) + (a.byteOffset ?? 0));
    const copy = new Float32Array(a.count * size);
    for (let k = 0; k < a.count; k++) for (let j = 0; j < size; j++) copy[k * size + j] = get(data, k * stride + j * bytes);
    return new THREE.BufferAttribute(copy, size);
  };
  const node = json.nodes.find((n: { name?: string }) => n.name === 'body-mesh');
  const [prim] = json.meshes[node.mesh].primitives;
  const bones: string[] = json.skins[0].joints.map((j: number) => json.nodes[j].name);
  return {
    attrs: { uv: attribute(prim.attributes.TEXCOORD_0), skinIndex: attribute(prim.attributes.JOINTS_0), skinWeight: attribute(prim.attributes.WEIGHTS_0),
      position: attribute(prim.attributes.POSITION), index: attribute(prim.indices) },
    bones,
  };
}

test('every character model has the clips the scene plays and the bones the wearables and outfits use', () => {
  // scene/Person.tsx plays CLIPS (idle, walk, sit); design 4.4 keeps these others for later blocks.
  const clips = ['idle', 'walk', 'sit', 'emote-yes', 'emote-no', 'interact-right', 'pick-up', 'holding-right', 'sprint', 'jump'];
  const joints = ['root', 'leg-left', 'leg-right', 'torso', 'arm-left', 'arm-right', 'head'];
  for (const model of CHARACTER_MODELS) {
    const buf = readFileSync(join(charactersDir, model.slice(model.lastIndexOf('/') + 1)));
    const json = JSON.parse(buf.toString('utf8', 20, 20 + buf.readUInt32LE(12)));
    const names: string[] = json.animations.map((a: { name: string }) => a.name);
    assert.equal(names.length, 32, model);
    for (const clip of clips) assert.ok(names.includes(clip), `${model}: no ${clip} clip`);
    const meshes = new Map<string, string[]>();
    for (const node of json.nodes) {
      if (node.skin !== undefined) meshes.set(node.name, json.skins[node.skin].joints.map((j: number) => json.nodes[j].name));
    }
    // Accessories.tsx hangs wearables on the bone named head of the skinned mesh named *head*; palette.ts
    // finds the body by name and its torso, arm and leg bones.
    assert.deepEqual([...meshes.keys()].sort(), ['body-mesh', 'head-mesh'], model);
    for (const bones of meshes.values()) assert.deepEqual(bones, joints, model);
  }
});

test('every model has a top and a bottom region on the right bones, and shoes keep their colour', () => {
  for (const model of CHARACTER_MODELS) {
    const { attrs, bones } = readBody(model.slice(model.lastIndexOf('/') + 1));
    const region = outfitRegionsOf(attrs, bones, OUTFIT_REGIONS[model]);
    let top = 0;
    let bottom = 0;
    for (let i = 0; i < region.length; i++) {
      let best = 0;
      for (let k = 1; k < 4; k++) if (attrs.skinWeight.getComponent(i, k) > attrs.skinWeight.getComponent(i, best)) best = k;
      const bone = bones[attrs.skinIndex.getComponent(i, best)];
      if (region[i] === 1) {
        top++;
        assert.ok(['torso', 'arm-left', 'arm-right'].includes(bone), `${model}: top on ${bone}`);
      } else if (region[i] === 2) {
        bottom++;
        assert.ok(['torso', 'leg-left', 'leg-right'].includes(bone), `${model}: bottom on ${bone}`);
        assert.ok(attrs.position.getY(i) > 0.02, `${model}: a sole is not trousers`);
      }
    }
    assert.ok(top >= 40, `${model}: top has ${top} vertices`);
    assert.ok(bottom >= 30, `${model}: bottom has ${bottom} vertices`);
  }
  // The suits share one cell for trousers and shoes: the shoes (all below SHOE_TOP) stay out.
  const suit = '/models/characters/character-male-d.glb' as const;
  const { attrs, bones } = readBody('character-male-d.glb');
  const region = outfitRegionsOf(attrs, bones, OUTFIT_REGIONS[suit]);
  let shoes = 0;
  for (let i = 0; i < region.length; i++) if (region[i] === 0 && attrs.position.getY(i) < SHOE_TOP && bones[attrs.skinIndex.getX(i)].startsWith('leg')) shoes++;
  assert.ok(shoes >= 40, `shoe vertices left alone: ${shoes}`);
});

test('the registries and the asset manifest list exactly the same keys: characters and furniture are files on disk, the rest (a few pieces of furniture too) is drawn by code', () => {
  const modelsDir = join(charactersDir, '..');
  const manifest = JSON.parse(readFileSync(join(modelsDir, 'ASSETS.json'), 'utf8')) as { assetKeys: Record<string, { kind: string; file?: string }> };
  const facilities = FACILITY_IDS.map(id => id + '.default');
  assert.deepEqual(Object.keys(manifest.assetKeys).sort(), [...Object.keys(APPEARANCE_REGISTRY), ...Object.keys(FURNITURE_BY_ASSET_KEY), ...Object.keys(DECOR_REGISTRY), ...facilities].sort());
  for (const key of [...Object.keys(DECOR_REGISTRY), ...facilities]) assert.deepEqual(manifest.assetKeys[key], { kind: 'procedural' }, key);
  // Furniture the shop sells (logic/catalogArt.ts): each key points at its model file, or is drawn by code (scene/madeFurniture.ts).
  for (const [key, model] of Object.entries(FURNITURE_BY_ASSET_KEY)) {
    if (isMadeModel(model)) {
      assert.deepEqual(manifest.assetKeys[key], { kind: 'procedural' }, key);
      continue;
    }
    assert.deepEqual(manifest.assetKeys[key], { kind: 'file', file: model.slice('/models/'.length) }, key);
    assert.ok(existsSync(join(modelsDir, manifest.assetKeys[key].file ?? '')), key);
  }
  for (const [key, entry] of Object.entries(APPEARANCE_REGISTRY)) {
    const listed = manifest.assetKeys[key];
    if (entry.kind === 'model' || entry.kind === 'accessory-model') {
      assert.equal(listed.kind, 'file', key);
      assert.equal('/models/' + listed.file, entry.model, key);
      assert.ok(existsSync(join(modelsDir, listed.file ?? '')), key);
    } else {
      assert.deepEqual(listed, { kind: 'procedural' }, key);
    }
  }
});
