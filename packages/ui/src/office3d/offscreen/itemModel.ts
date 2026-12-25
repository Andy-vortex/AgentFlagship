// What a catalog item looks like, as plain triangles for offscreen/raster.ts: the very geometry the 3D office draws
// (dress.ts, accessoryShapes.ts, madeFurniture.ts, the shipped models), so a thumbnail cannot show something else than
// the room does. Used by scripts/make-thumbs.mjs, which hands in how to read a model file; not part of the app's bundle.
import * as THREE from 'three';
import { clone as cloneSkinned } from 'three/examples/jsm/utils/SkeletonUtils.js';
import { isApparelSlot, type CatalogCategory, type WorldCatalogItem } from '@agent-office/shared/world';
import { lookupAsset, type AppearanceEntry } from '../logic/appearance.ts';
import { catalogArt, furnitureScale } from '../logic/catalogArt.ts';
import { facilityPlaces, isFacilityId } from '../logic/facilities.ts';
import { isCushionModel } from '../logic/furniture.ts';
import { lookupGear } from '../logic/gear.ts';
import { petOf } from '../logic/pets.ts';
import type { CharacterModel } from '../logic/profile.ts';
import { handParts, mergeParts, ornamentParts, wearableParts } from '../scene/accessoryShapes.ts';
import { dressPerson, loadAccessoryParts } from '../scene/dress.ts';
import { facilityParts, swingBeam, swingBenchParts } from '../scene/facilityParts.ts';
import { gearGeometry } from '../scene/gearShapes.ts';
import { bakeModel, mergeParts as mergeRoomParts } from '../scene/instancing.ts';
import type { ModelCache } from '../scene/modelCache.ts';
import { GLAD_SECONDS, petPose, poseMatrices } from '../scene/petPose.ts';
import { petGeometry } from '../scene/petShapes.ts';
import type { Soup, View } from './raster.ts';

/** The colour picture the characters share: linear r, g, b at a place (u, v from the top left). */
export type ColorMap = (u: number, v: number) => readonly [number, number, number];

export interface Models {
  /** The scene of a shipped model or of a piece drawn by code. */
  load(model: string): Promise<THREE.Object3D>;
  colors: ColorMap;
}

export interface ItemModel { soup: Soup; view: View }

type Item = Pick<WorldCatalogItem, 'id' | 'category' | 'assetKey' | 'slot' | 'decorSlot'>;

/** Whose clothes show a top (on a figure without a head) and a bottom (on one without arms too), and who shows what is worn on the face. */
const TAILOR = { top: '/models/characters/character-male-b.glb', bottom: '/models/characters/character-male-d.glb' } as const satisfies Record<string, CharacterModel>;
const FACE = '/models/characters/character-female-d.glb' satisfies CharacterModel;
/** Long thin things to hold. */
const ON_A_STICK: ReadonlySet<string> = new Set(['candied-haws', 'dango', 'popsicle', 'candy-cane']);
/** Hats worn tipped to the back: seen as if they were level. */
const PUSHED_BACK: ReadonlySet<string> = new Set(['straw-hat']);
const PLAIN = { top: 'top.shirt.white', bottom: 'bottom.pants.grey' } as const;

/** Draws the items of one category; null for a key it does not know. */
export type Drawer = (item: Item, models: Models) => Promise<ItemModel | null>;

/**
 * Who draws which kind of thing. A category is here, or has its reason in logic/thumbs.ts `thumbExemption`, or is in
 * `NOT_IN_THE_SHOP` as long as the catalog has nothing of it: test/office3d/thumbs.test.ts allows nothing else. Whoever
 * brings the first items of a category writes its drawer from the geometry of the room (`soupOf`) in the same change.
 */
export const DRAWERS: Readonly<Partial<Record<CatalogCategory, Drawer>>> = {
  furniture: furnitureItem, character: appearanceItem, apparel: appearanceItem, gear: gearItem, pet: petItem, facility: facilityItem,
};

/** Categories the contract knows and the catalog has no item of yet. */
export const NOT_IN_THE_SHOP: readonly CatalogCategory[] = [];

/** What an item looks like; null when nobody draws its category or its key (decor, rooms, unknown keys). */
export async function itemModel(item: Item, models: Models, drawers = DRAWERS): Promise<ItemModel | null> {
  return (await drawers[item.category]?.(item, models)) ?? null;
}

async function furnitureItem(item: Item, models: Models): Promise<ItemModel | null> {
  const art = catalogArt(item);
  if (art.kind !== 'furniture') return null;
  const scene = await models.load(art.model);
  const g = bakeModel(scene, new THREE.Vector3());
  g.computeBoundingBox();
  const size = g.boundingBox!.getSize(new THREE.Vector3());
  // Rugs lie flat: they are looked at from above.
  const flat = size.y * furnitureScale(art.model) < 0.02;
  // Cushions are low and have their pattern on top.
  const view: View = flat ? { yaw: 28, pitch: 52 } : { yaw: 28, pitch: isCushionModel(art.model) ? 40 : 20, shadow: true };
  return { soup: soupOf([g]), view };
}

/** Somebody's own chair, screens or desk. Screens are seen from the side of whoever sits there. */
async function gearItem(item: Item): Promise<ItemModel | null> {
  const entry = lookupGear(item.assetKey, item.slot);
  if (!entry) return null;
  const yaw = item.slot === 'chair' ? 28 : item.slot === 'monitor' ? 204 : 24;
  return { soup: soupOf([gearGeometry(entry.shape)]), view: { yaw, pitch: 18, shadow: true } };
}

/** A pet at rest: sitting, or as it always is when it stays in one place (the tank, the stand). */
async function petItem(item: Item): Promise<ItemModel | null> {
  const pet = petOf(item.assetKey);
  if (!pet) return null;
  const { geometry, parts, pivots } = petGeometry(pet.kind, 'near');
  const act = pet.settled ? 'stand' : 'sit';
  const pose = petPose({ kind: pet.kind, act, glad: GLAD_SECONDS, time: 1, seed: 0, gait: 0 }, pivots, poseMatrices());
  const [position, normal] = [geometry.getAttribute('position'), geometry.getAttribute('normal')];
  const v = new THREE.Vector3();
  // Parts are only turned and scaled as a whole, so a normal turns with its part.
  for (let i = 0; i < position.count; i++) {
    const m = pose[parts[i]];
    v.fromBufferAttribute(position, i).applyMatrix4(m);
    position.setXYZ(i, v.x, v.y, v.z);
    v.fromBufferAttribute(normal, i).transformDirection(m);
    normal.setXYZ(i, v.x, v.y, v.z);
  }
  return { soup: soupOf([geometry]), view: { yaw: 30, pitch: 14, shadow: true } };
}

/** A facility with all its things where they stand. The roof garden is a strip nine units long: its picture is the swing with its bench. */
async function facilityItem(item: Item): Promise<ItemModel | null> {
  if (!isFacilityId(item.id)) return null;
  const all = facilityPlaces(Infinity, new Set([item.id]), { at: (x, z) => ({ x, z }), corridor: 0, aisleZ: 0 });
  const beam = swingBeam(all);
  const places = beam ? all.map(p => ({ ...p, things: p.things.filter(t => t.name === 'swing') })) : all;
  const bench = beam ? swingBenchParts(places).map(p => ({ ...p, geometry: p.geometry.translate(beam.x, beam.y, beam.z) })) : [];
  return { soup: soupOf(mergeRoomParts([...facilityParts(places), ...bench]).map(g => g.geometry)), view: { yaw: 30, pitch: 30 } };
}

async function appearanceItem(item: Item, models: Models): Promise<ItemModel | null> {
  const worn = item.category === 'apparel' && (item.slot === 'hand' || isApparelSlot(item.slot)) ? item.slot : null;
  const place = item.category === 'character' ? 'character' : worn;
  const entry = place ? lookupAsset(item.assetKey, place) : null;
  return entry ? entryModel(entry, models) : null;
}

async function entryModel(entry: AppearanceEntry, models: Models): Promise<ItemModel> {
  switch (entry.place) {
    case 'character':
      return { soup: await personSoup(entry.model, { top: null, bottom: null, head: null, face: null }, models), view: { yaw: 14, pitch: 6 } };
    case 'top':
      return { soup: await personSoup(TAILOR.top, { top: entry.key, bottom: PLAIN.bottom, head: null, face: null }, models, 'arms'), view: { yaw: 16, pitch: 8 } };
    case 'bottom':
      return { soup: await personSoup(TAILOR.bottom, { top: PLAIN.top, bottom: entry.key, head: null, face: null }, models, 'legs'), view: { yaw: 18, pitch: 8 } };
    case 'face':
      return {
        soup: await personSoup(FACE, { ...PLAIN, head: null, face: entry.key }, models),
        view: { yaw: 10, pitch: 2, crop: { min: [-0.2, 0.33, 0], max: [0.2, 0.7, 0] } },
      };
    case 'head':
      return { soup: soupOf([mergeParts(wearableParts(entry.shape, entry.color, entry.accent))]), view: { yaw: 22, pitch: PUSHED_BACK.has(entry.shape) ? 38 : 12 } };
    case 'hand': {
      // Its front looks at whoever holds it when it is a page or a screen; those are turned round.
      const own = ['tablet', 'book'].includes(entry.shape);
      return { soup: soupOf([mergeParts(handParts(entry.shape, entry.color, entry.accent))]), view: { yaw: own ? 202 : 22, pitch: 14, roll: ON_A_STICK.has(entry.shape) ? 32 : 0 } };
    }
    case 'desk':
      return { soup: soupOf([mergeParts(ornamentParts(entry.shape, entry.color))]), view: { yaw: 24, pitch: 18, shadow: true } };
  }
}

/** Geometries with a colour in every corner, as they stand. */
export function soupOf(geometries: readonly THREE.BufferGeometry[]): Soup {
  const parts = geometries.map(g => {
    const flat = g.index ? g.toNonIndexed() : g;
    return (['position', 'normal', 'color'] as const).map(name => flat.getAttribute(name));
  });
  const join = (k: number) => {
    const out = new Float32Array(parts.reduce((sum, p) => sum + p[k].count * 3, 0));
    let at = 0;
    for (const p of parts) {
      for (let i = 0; i < p[k].count; i++, at += 3) out.set([p[k].getX(i), p[k].getY(i), p[k].getZ(i)], at);
    }
    return out;
  };
  return { position: join(0), normal: join(1), color: join(2) };
}

interface Look { top: string | null; bottom: string | null; head: string | null; face: string | null }

/**
 * Somebody standing with the arms down, dressed like in the room; a null colour is what the model comes in. `only`:
 * a tailor's figure without a head, with its arms or without.
 */
export async function personSoup(model: CharacterModel, look: Look, models: Models, only?: 'arms' | 'legs'): Promise<Soup> {
  const root = cloneSkinned(await models.load(model));
  const loader = { load: async (path: string) => ({ gltf: { scene: await models.load(path) } }) } as unknown as Pick<ModelCache, 'load'>;
  const parts = await loadAccessoryParts(look as Parameters<typeof loadAccessoryParts>[0], loader);
  const undo = dressPerson(root, model, look as Parameters<typeof dressPerson>[2], parts);
  const bone = (name: string) => root.getObjectByName(name);
  bone('arm-left')?.rotateZ(-1.12);
  bone('arm-right')?.rotateZ(1.12);
  root.updateMatrixWorld(true);
  const found: THREE.BufferGeometry[] = [];
  root.traverse(o => {
    const mesh = o as THREE.Mesh;
    if (mesh.isMesh && !(only && /head/i.test(mesh.name))) found.push(posed(mesh, models.colors, only === 'legs'));
  });
  const soup = soupOf(found);
  undo();
  return soup;
}

/** A mesh where its bones put it, painted with its colours; `armless`: without what moves with an arm. */
function posed(mesh: THREE.Mesh, colors: ColorMap, armless = false): THREE.BufferGeometry {
  const source = mesh.geometry.index ? mesh.geometry.toNonIndexed() : mesh.geometry;
  const [position, uv, region] = [source.getAttribute('position'), source.getAttribute('uv'), source.getAttribute('aOutfit')];
  const skinned = (mesh as THREE.SkinnedMesh).isSkinnedMesh ? (mesh as THREE.SkinnedMesh) : null;
  const own = source.getAttribute('color');
  const [at, ink] = [new Float32Array(position.count * 3), new Float32Array(position.count * 3)];
  const v = new THREE.Vector3();
  const outfit = (mesh.material as THREE.Material).userData.outfit as Record<'uTop' | 'uBottom', { value: THREE.Color }> & Record<'uTopRef' | 'uBottomRef', { value: THREE.Vector2 }> | undefined;
  const whole = skinned ? new THREE.SkinnedMesh(source, mesh.material) : null;
  if (whole && skinned) whole.bind(skinned.skeleton, skinned.bindMatrix);
  for (let i = 0; i < position.count; i++) {
    v.fromBufferAttribute(position, i);
    if (whole) whole.applyBoneTransform(i, v);
    v.applyMatrix4(mesh.matrixWorld).toArray(at, i * 3);
    let paint = own ? [own.getX(i), own.getY(i), own.getZ(i)] : [...colors(uv.getX(i), uv.getY(i))];
    // The same rule as the outfit shader in scene/palette.ts: the cloth's colour with the model's own shade.
    const part = outfit && region ? Math.round(region.getX(i)) : 0;
    if (outfit && part > 0) {
      const [cloth, ref] = part === 1 ? [outfit.uTop.value, outfit.uTopRef.value] : [outfit.uBottom.value, outfit.uBottomRef.value];
      const lum = ([r, g, b]: readonly number[]) => 0.2126 * r + 0.7152 * g + 0.0722 * b;
      const shade = Math.min(1.2, Math.max(0.45, lum(paint) / Math.max(lum(colors(ref.x, ref.y)), 1e-4)));
      paint = [cloth.r * shade, cloth.g * shade, cloth.b * shade];
    }
    ink.set(paint, i * 3);
  }
  const [joint, weight] = [source.getAttribute('skinIndex'), source.getAttribute('skinWeight')];
  const onArm = (i: number) => {
    const most = [0, 1, 2, 3].reduce((a, b) => (weight.getComponent(i, b) > weight.getComponent(i, a) ? b : a));
    return /^arm/.test(skinned!.skeleton.bones[joint.getComponent(i, most)]?.name ?? '');
  };
  const kept = (from: Float32Array) => (armless && skinned
    ? Float32Array.from(Array.from({ length: position.count / 3 }, (_, t) => t).filter(t => !onArm(t * 3)).flatMap(t => [...from.subarray(t * 9, t * 9 + 9)]))
    : from);
  const g = new THREE.BufferGeometry();
  g.setAttribute('position', new THREE.BufferAttribute(kept(at), 3));
  g.setAttribute('color', new THREE.BufferAttribute(kept(ink), 3));
  g.computeVertexNormals();
  return g;
}
