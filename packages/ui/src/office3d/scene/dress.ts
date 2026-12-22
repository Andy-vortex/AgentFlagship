// Dressing a cloned character: headwear and things on the face on the head bone, something in the right
// hand, top and bottom colours (scene/palette.ts), and the desk ornament. The shapes are small low-poly
// geometry coloured per vertex, flat shaded (scene/accessoryShapes.ts). Everything is shared: one material
// for all of them, one merged geometry per headwear+face combination (so the head adds at most one draw call
// and the hand one, none to the shadow pass), one geometry per held thing and desk ornament, and one trimmed
// copy of a head per character model and kind of cover (scene/hiddenPieces.ts). Shared resources are
// reference counted and disposed when the last wearer goes, so an unmounted scene keeps nothing behind.
// No React here (scene/Accessories.tsx has the components); test/office3d/accessories.test.ts.
import * as THREE from 'three';
import { lookupAsset, paletteColor, type AccessoryModel, type Appearance, type AppearanceEntry, type HandShape, type WearableShape } from '../logic/appearance.ts';
import { SEAT_Y } from '../logic/layout.ts';
import { CHARACTER_MODELS, type CharacterModel } from '../logic/profile.ts';
import { handParts, mergeParts, modelPart, ornamentParts, wearableParts, type Part } from './accessoryShapes.ts';
import { SKULL_Y, freeRightHandIndex, tuckHair, visibleHeadIndex, type HeadCover } from './hiddenPieces.ts';
import { DESK_TOP } from './instancing.ts';
import type { ModelCache } from './modelCache.ts';
import { dressBody } from './palette.ts';
import { HOLD_TURN } from './personMotion.ts';

// ---- Shared material and geometry, reference counted --------------------------------------------

let sharedMaterial: { material: THREE.MeshStandardMaterial; users: number } | null = null;

function acquireMaterial(): THREE.MeshStandardMaterial {
  if (!sharedMaterial) {
    sharedMaterial = { material: new THREE.MeshStandardMaterial({ vertexColors: true, flatShading: true, roughness: 0.62, metalness: 0 }), users: 0 };
    sharedMaterial.material.name = 'ao-accessory';
  }
  sharedMaterial.users += 1;
  return sharedMaterial.material;
}

function releaseMaterial(): void {
  if (!sharedMaterial) return;
  sharedMaterial.users -= 1;
  if (sharedMaterial.users <= 0) {
    sharedMaterial.material.dispose();
    sharedMaterial = null;
  }
}

const geometries = new Map<string, { geometry: THREE.BufferGeometry; users: number }>();

function acquireGeometry(key: string, build: () => THREE.BufferGeometry): THREE.BufferGeometry {
  let entry = geometries.get(key);
  if (!entry) {
    entry = { geometry: build(), users: 0 };
    geometries.set(key, entry);
  }
  entry.users += 1;
  return entry.geometry;
}

function releaseGeometry(key: string): void {
  const entry = geometries.get(key);
  if (!entry) return;
  entry.users -= 1;
  if (entry.users <= 0) {
    entry.geometry.dispose();
    geometries.delete(key);
  }
}

/** Test and leak checks: how many shared accessory resources are alive right now. */
export function accessoryResourceCount(): { geometries: number; materials: number } {
  return { geometries: geometries.size, materials: sharedMaterial ? 1 : 0 };
}

// ---- On the head ----------------------------------------------------------------------------------

type HeadEntry = Extract<AppearanceEntry, { place: 'head' | 'face' }>;

/** What each shape hides of the character's own head. */
const COVER: Record<WearableShape, HeadCover> = {
  cap: { hat: true }, beanie: { hat: true }, 'bucket-hat': { hat: true }, beret: { hat: true }, 'chef-hat': { hat: true },
  'santa-hat': { hat: true }, 'pumpkin-hat': { hat: true }, crown: { hat: true },
  headphones: { band: true }, 'party-hat': { band: true }, 'flower-crown': { band: true }, 'cat-ears': { band: true }, 'bunny-ears': { band: true },
  'glasses-round': { eyes: true }, 'glasses-square': { eyes: true }, 'glasses-heart': { eyes: true }, monocle: { eyes: true },
  'face-mask': { mouth: true }, blush: {}, freckles: {},
};
const MODEL_COVER: Record<AccessoryModel, HeadCover> = {
  '/models/characters/aid-sunglasses.glb': { eyes: true },
  '/models/characters/aid-mask.glb': { mouth: true },
};

/** The geometries of the accessory models a look needs, once loaded. */
export type AccessoryParts = Partial<Record<AccessoryModel, THREE.BufferGeometry>>;

function headEntries(head: string | null, face: string | null): HeadEntry[] {
  return [lookupAsset(head, 'head'), lookupAsset(face, 'face')].filter((e): e is HeadEntry => e?.place === 'head' || e?.place === 'face');
}

/**
 * Loads the accessory model `face` is drawn from, through the scene's own cache. Resolves to nothing for
 * things drawn by code, and when the file cannot be loaded (the person then simply goes without it).
 */
export async function loadAccessoryParts({ face }: Pick<Appearance, 'face'>, models: Pick<ModelCache, 'load'>): Promise<AccessoryParts> {
  const entry = lookupAsset(face, 'face');
  if (entry?.kind !== 'accessory-model') return {};
  try {
    const { gltf } = await models.load(entry.model);
    let geometry: THREE.BufferGeometry | null = null;
    gltf.scene.traverse(o => {
      if (!geometry && (o as THREE.Mesh).isMesh) geometry = (o as THREE.Mesh).geometry;
    });
    return geometry ? { [entry.model]: geometry } : {};
  } catch {
    return {};
  }
}

function wearableGeometry(entries: readonly HeadEntry[], loaded: AccessoryParts): THREE.BufferGeometry {
  const parts: Part[] = [];
  for (const e of entries) {
    if (e.kind === 'procedural') parts.push(...wearableParts(e.shape, e.color, e.accent));
    else parts.push(modelPart(e.model, loaded[e.model]!, e.color, e.accent));
  }
  return mergeParts(parts);
}

function skinnedMesh(root: THREE.Object3D, name: RegExp): THREE.SkinnedMesh | null {
  let found: THREE.SkinnedMesh | null = null;
  root.traverse(o => {
    const m = o as THREE.SkinnedMesh;
    if (!found && m.isSkinnedMesh && name.test(m.name)) found = m;
  });
  return found;
}

/**
 * Gives a mesh of a cloned character a copy of its geometry with fewer triangles, shared by everyone of the
 * same model and `kind`. Returns the undo; null when nothing is left out.
 */
function trimMesh(
  mesh: THREE.SkinnedMesh, kind: string,
  keep: (attrs: { position: THREE.BufferAttribute | THREE.InterleavedBufferAttribute; uv: THREE.BufferAttribute | THREE.InterleavedBufferAttribute; index: THREE.BufferAttribute | null }) => Uint16Array | null,
  shape?: (position: THREE.BufferAttribute | THREE.InterleavedBufferAttribute) => void,
): (() => void) | null {
  const full = mesh.geometry;
  const { position, uv } = full.attributes;
  const index = position && uv ? keep({ position, uv, index: full.index }) : null;
  if (!index) return null;
  // The model's geometry is one object per loaded file, so its uuid names the model.
  const key = `trim:${full.uuid}:${kind}`;
  mesh.geometry = acquireGeometry(key, () => {
    // Its own copy of the attributes: disposing it must not take the model's buffers with it.
    const trimmed = full.clone();
    trimmed.setIndex(new THREE.BufferAttribute(index, 1));
    shape?.(trimmed.getAttribute('position'));
    return trimmed;
  });
  return () => {
    mesh.geometry = full;
    releaseGeometry(key);
  };
}

/** A small mesh with shared geometry and material; none of them casts a shadow. */
function accessoryMesh(name: string, geometry: THREE.BufferGeometry, material: THREE.Material): THREE.Mesh {
  const mesh = new THREE.Mesh(geometry, material);
  mesh.name = name;
  mesh.castShadow = false;
  mesh.receiveShadow = false;
  mesh.matrixAutoUpdate = false;
  return mesh;
}

/**
 * Puts headwear and things on the face on a cloned character and hides what they cover (scene/hiddenPieces.ts).
 * boneInverse turns a bind-pose place into the head bone's own space, so a child of the bone with that
 * matrix follows the head through every animation. Returns the undo (takes them off, puts the model's own
 * head back and releases what was shared); null when nothing is worn or the model has no head bone. A model
 * that is not in `loaded` (yet) is left out.
 */
export function wearOnHead(root: THREE.Object3D, head: string | null, face: string | null, loaded: AccessoryParts = {}): (() => void) | null {
  const entries = headEntries(head, face).filter(e => e.kind === 'procedural' || loaded[e.model]);
  const own = skinnedMesh(root, /head/i);
  const bone = own?.skeleton.bones.findIndex(b => b.name === 'head') ?? -1;
  if (entries.length === 0 || !own || bone < 0) return null;

  const key = 'wear:' + entries.map(e => e.key).join('+');
  const mesh = accessoryMesh('ao-wearable', acquireGeometry(key, () => wearableGeometry(entries, loaded)), acquireMaterial());
  mesh.matrix.copy(own.skeleton.boneInverses[bone]).multiply(new THREE.Matrix4().makeTranslation(0, SKULL_Y, 0));
  const parent = own.skeleton.bones[bone];
  parent.add(mesh);

  const cover: HeadCover = Object.assign({}, ...entries.map(e => (e.kind === 'procedural' ? COVER[e.shape] : MODEL_COVER[e.model])));
  const kind = Object.keys(cover).sort().join('+');
  const untrim = trimMesh(own, kind, attrs => visibleHeadIndex(attrs, cover), cover.hat ? tuckHair : undefined);
  return () => {
    parent.remove(mesh);
    releaseGeometry(key);
    releaseMaterial();
    untrim?.();
  };
}

// ---- In the hand ----------------------------------------------------------------------------------

/** Middle of the right hand at bind pose (arms spread), the same in every character; held things sit at its end. */
const GRIP = new THREE.Vector3(-0.385, 0.29, 0.057);
/** Where a held thing stands while its owner sits at the desk, in the person's own frame: right of the mouse. */
const ON_DESK = new THREE.Vector3(0.31, DESK_TOP - SEAT_Y, 0.485);
/** How it is put down: standing as it is, or (flat things) lying on its back and turned a little. */
const PUT_DOWN: Record<HandShape, THREE.Euler> = {
  mug: new THREE.Euler(0, 2.4, 0), thermos: new THREE.Euler(), 'bubble-tea': new THREE.Euler(), fan: new THREE.Euler(0, Math.PI - 0.3, 0), balloon: new THREE.Euler(),
  tablet: new THREE.Euler(Math.PI / 2, 0, 0.12), notebook: new THREE.Euler(-Math.PI / 2, 0, -0.12), book: new THREE.Euler(Math.PI / 2 - 0.1, 0, 0.1),
};
/** Flat things lie down, a little smaller than in the hand: they fit between the mouse and the things behind it. */
const LAID: Partial<Record<HandShape, number>> = { tablet: 0.78, notebook: 0.78, book: 0.66 };

/** Something held in the right hand of one person. */
export class HeldItem {
  readonly mesh: THREE.Mesh;
  private readonly arm: THREE.Bone;
  private readonly inHand = new THREE.Matrix4();
  private readonly onDesk = new THREE.Matrix4();

  constructor(mesh: THREE.Mesh, arm: THREE.Bone, armInverse: THREE.Matrix4, shape: HandShape) {
    this.mesh = mesh;
    this.arm = arm;
    // Upright once the arm is turned to HOLD_TURN.
    this.inHand.copy(armInverse).multiply(new THREE.Matrix4().compose(GRIP, HOLD_TURN.clone().invert(), new THREE.Vector3(1, 1, 1)));
    const laid = LAID[shape];
    const turn = new THREE.Matrix4().makeRotationFromEuler(PUT_DOWN[shape]);
    if (laid) turn.scale(new THREE.Vector3(laid, laid, laid));
    const box = new THREE.Box3();
    const position = mesh.geometry.getAttribute('position');
    const v = new THREE.Vector3();
    for (let i = 0; i < position.count; i++) box.expandByPoint(v.fromBufferAttribute(position, i).applyMatrix4(turn));
    const middle = laid ? box.getCenter(new THREE.Vector3()) : new THREE.Vector3();
    this.onDesk.makeTranslation(ON_DESK.x - middle.x, ON_DESK.y - box.min.y + 0.002, ON_DESK.z - middle.z).multiply(turn);
  }

  /** Puts it into the hand, or on the desk when `desk` (the person's own group) is given. Cheap when nothing changes. */
  place(desk: THREE.Object3D | null): void {
    const parent = desk ?? this.arm;
    if (this.mesh.parent === parent) return;
    parent.add(this.mesh);
    this.mesh.matrix.copy(desk ? this.onDesk : this.inHand);
    this.mesh.matrixWorldNeedsUpdate = true;
  }
}

/** Gives a cloned character of `model` the thing `assetKey` to hold; null when it is not one or the model has no arm bone. */
export function holdInHand(root: THREE.Object3D, model: string, assetKey: string | null): { item: HeldItem; undo: () => void } | null {
  const entry = lookupAsset(assetKey, 'hand');
  const body = skinnedMesh(root, /body/i);
  const bone = body?.skeleton.bones.findIndex(b => b.name === 'arm-right') ?? -1;
  if (entry?.kind !== 'procedural' || entry.place !== 'hand' || !body || bone < 0) return null;
  const key = 'hand:' + entry.key;
  const mesh = accessoryMesh('ao-held', acquireGeometry(key, () => mergeParts(handParts(entry.shape, entry.color, entry.accent))), acquireMaterial());
  const item = new HeldItem(mesh, body.skeleton.bones[bone], body.skeleton.boneInverses[bone], entry.shape);
  item.place(null);
  const untrim = trimMesh(body, 'right-hand', attrs => freeRightHandIndex(attrs, model));
  return {
    item,
    undo: () => {
      mesh.removeFromParent();
      untrim?.();
      releaseGeometry(key);
      releaseMaterial();
    },
  };
}

// ---- One person -----------------------------------------------------------------------------------

function isCharacterModel(model: string): model is CharacterModel {
  return (CHARACTER_MODELS as readonly string[]).includes(model);
}

/** Dresses a cloned character: outfit colours, and what is worn on the head. Returns the undo of both. */
export function dressPerson(root: THREE.Object3D, model: string, look: Pick<Appearance, 'top' | 'bottom' | 'head' | 'face'>, loaded: AccessoryParts = {}): () => void {
  const top = paletteColor(look.top, 'top');
  const bottom = paletteColor(look.bottom, 'bottom');
  const outfit = isCharacterModel(model) && top && bottom ? dressBody(root, model, top, bottom) : null;
  const worn = wearOnHead(root, look.head, look.face, loaded);
  return () => {
    worn?.();
    outfit?.undo();
  };
}

// ---- On the desk ----------------------------------------------------------------------------------

/**
 * Fills `mesh` with the shared geometry and material of desk ornament `assetKey`. Returns the release;
 * null (and the mesh untouched) when the key is not a desk ornament.
 */
export function holdOrnament(mesh: THREE.Mesh, assetKey: string | null): (() => void) | null {
  const entry = lookupAsset(assetKey, 'desk');
  if (entry?.kind !== 'procedural' || entry.place !== 'desk') return null;
  const key = 'desk:' + entry.key;
  mesh.geometry = acquireGeometry(key, () => mergeParts(ornamentParts(entry.shape, entry.color)));
  mesh.material = acquireMaterial();
  mesh.visible = true;
  return () => {
    mesh.visible = false;
    mesh.geometry = EMPTY_GEOMETRY;
    mesh.material = [];
    releaseGeometry(key);
    releaseMaterial();
  };
}

/** Never uploaded: an empty mesh is invisible and draws nothing. */
export const EMPTY_GEOMETRY = new THREE.BufferGeometry();
