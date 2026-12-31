// Dressing a cloned character: headwear and things on the face on the head bone, something in the right
// hand, top and bottom colours (scene/palette.ts), and the desk ornament. The shapes are small low-poly
// geometry coloured per vertex, flat shaded (scene/accessoryShapes.ts). Everything is shared: one material
// for all of them, one merged geometry per headwear+face combination (so the head adds at most one draw call
// and the hand one, none to the shadow pass), one geometry per held thing and desk ornament, and one cut copy
// of a head or body per character model and kind of cut (scene/meshCuts.ts). Everything comes in two versions:
// the full one for a person near the camera, and a simple one (scene/farShapes.ts) for the usual view. Shared
// resources are reference counted and disposed when the last wearer goes, so an unmounted scene keeps nothing.
// No React here (scene/Accessories.tsx has the components); test/office3d/accessories.test.ts.
import * as THREE from 'three';
import type { MemberAid } from '@agent-office/shared';
import { clothOf, lookupAsset, skinToneOf, type AccessoryModel, type Appearance, type AppearanceEntry, type HandShape, type SkinTone, type WearableShape } from '../logic/appearance.ts';
import { isHandAid } from '../logic/aids.ts';
import type { Detail } from '../logic/detail.ts';
import { MAX_HANDOFFS } from '../logic/handoff.ts';
import { SEAT_Y, type Spot } from '../logic/layout.ts';
import { easeInOutSine } from '../logic/motion.ts';
import { CHARACTER_MODELS, type CharacterModel } from '../logic/profile.ts';
import { handParts, mergeParts, modelPart, ornamentParts, part, wearableParts, type Part } from './accessoryShapes.ts';
import type { AidFit, AidPlace } from './aids.ts';
import { farHandParts, farOrnamentParts, farWearableParts } from './farShapes.ts';
import { hang, type Hanging } from './hanging.ts';
import { SKULL_Y, type HeadCover } from './hiddenPieces.ts';
import { DESK_TOP } from './instancing.ts';
import { wornMaterial } from './materials.ts';
import { cutMesh } from './meshCuts.ts';
import type { ModelCache } from './modelCache.ts';
import { dressBody } from './palette.ts';
import { HOLD_TURN, aidSwing, type HoldingArm } from './personMotion.ts';
import { acquireGeometry, releaseGeometry, sharedGeometryCount } from './sharedGeometry.ts';

// ---- Shared material and geometry, reference counted --------------------------------------------

let sharedMaterial: { material: THREE.MeshStandardMaterial; users: number } | null = null;

function acquireMaterial(): THREE.MeshStandardMaterial {
  if (!sharedMaterial) {
    sharedMaterial = { material: wornMaterial({ rim: true }), users: 0 };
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

/** Test and leak checks: how many shared accessory resources are alive right now. */
export function accessoryResourceCount(): { geometries: number; materials: number } {
  return { geometries: sharedGeometryCount(), materials: sharedMaterial ? 1 : 0 };
}

// ---- On the head ----------------------------------------------------------------------------------

type HeadEntry = Extract<AppearanceEntry, { place: 'head' | 'face' }>;

/** What each shape hides of the character's own head. */
const COVER: Record<WearableShape, HeadCover> = {
  cap: { hat: true }, beanie: { hat: true }, 'bucket-hat': { hat: true }, beret: { hat: true }, 'chef-hat': { hat: true },
  'santa-hat': { hat: true }, 'pumpkin-hat': { hat: true }, crown: { hat: true },
  headphones: { band: true }, 'party-hat': { band: true }, 'flower-crown': { band: true }, 'cat-ears': { band: true }, 'bunny-ears': { band: true },
  'glasses-round': { eyes: true }, 'glasses-square': { eyes: true }, 'glasses-heart': { eyes: true }, monocle: { eyes: true },
  'face-mask': { mouth: true }, 'cat-muzzle': { mouth: true }, blush: {}, freckles: {},
  'tiger-hat': { hat: true }, 'straw-hat': { hat: true }, antlers: { band: true }, 'glasses-star': { eyes: true },
};
const MODEL_COVER: Record<AccessoryModel, HeadCover> = {
  '/models/characters/aid-sunglasses.glb': { eyes: true },
};

/** The geometries of the accessory models a look needs, once loaded. */
export type AccessoryParts = Partial<Record<AccessoryModel, THREE.BufferGeometry>>;

function headEntries(head: string | null, face: string | null): HeadEntry[] {
  return [lookupAsset(head, 'head'), lookupAsset(face, 'face')].filter((e): e is HeadEntry => e?.place === 'head' || e?.place === 'face');
}

/**
 * Loads the accessory model `face` is drawn from, through the scene's own cache. Resolves to nothing for
 * things drawn by code, and when the file cannot be loaded (the person then keeps the simple version).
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

function wearableGeometry(entries: readonly HeadEntry[], loaded: AccessoryParts, skin: SkinTone, detail: Detail): THREE.BufferGeometry {
  const parts: Part[] = [];
  for (const e of entries) {
    if (detail === 'far' || !ready(e, loaded)) parts.push(...farWearableParts(e.kind === 'procedural' ? e.shape : 'sunglasses', e.color, e.accent, skin));
    else if (e.kind === 'procedural') parts.push(...wearableParts(e.shape, e.color, e.accent, skin));
    else parts.push(modelPart(e.model, loaded[e.model]!, e.color, e.accent));
  }
  return mergeParts(parts);
}

/** False for something drawn from a file that is not there (yet). */
function ready(e: HeadEntry, loaded: AccessoryParts): boolean {
  return e.kind === 'procedural' || !!loaded[e.model];
}

function skinnedMesh(root: THREE.Object3D, name: RegExp): THREE.SkinnedMesh | null {
  let found: THREE.SkinnedMesh | null = null;
  root.traverse(o => {
    const m = o as THREE.SkinnedMesh;
    if (!found && m.isSkinnedMesh && name.test(m.name)) found = m;
  });
  return found;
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
 * that is not in `loaded` (yet) is drawn in its simple version, which needs no file, so nobody stands there without
 * their sunglasses while the file comes. `model` is who wears it.
 */
export function wearOnHead(
  root: THREE.Object3D, head: string | null, face: string | null, loaded: AccessoryParts = {}, { model = '', detail = 'near' }: { model?: string; detail?: Detail } = {},
): (() => void) | null {
  const entries = headEntries(head, face);
  const own = skinnedMesh(root, /head/i);
  const bone = own?.skeleton.bones.findIndex(b => b.name === 'head') ?? -1;
  if (entries.length === 0 || !own || bone < 0) return null;

  // Only freckles depend on the skin they are on.
  const skin = entries.some(e => e.kind === 'procedural' && e.shape === 'freckles') ? skinToneOf(model) : 'light';
  const key = ['wear:' + entries.map(e => e.key + (detail === 'near' && !ready(e, loaded) ? ' (simple)' : '')).join('+'), skin, detail].join('|');
  const mesh = accessoryMesh('ao-wearable', acquireGeometry(key, () => wearableGeometry(entries, loaded, skin, detail)), acquireMaterial());
  mesh.matrix.copy(own.skeleton.boneInverses[bone]).multiply(new THREE.Matrix4().makeTranslation(0, SKULL_Y, 0));
  const parent = own.skeleton.bones[bone];
  parent.add(mesh);

  const cover: HeadCover = Object.assign({}, ...entries.map(e => (e.kind === 'procedural' ? COVER[e.shape] : MODEL_COVER[e.model])));
  const uncover = cutMesh(own, { cover });
  return () => {
    parent.remove(mesh);
    releaseGeometry(key);
    releaseMaterial();
    uncover();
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
  // Things on a stick and flat things lie down; the bucket stands.
  'red-envelope': new THREE.Euler(-Math.PI / 2, 0, -0.2), mooncake: new THREE.Euler(-Math.PI / 2, 0, 0), 'candied-haws': new THREE.Euler(-Math.PI / 2, 0, -0.35),
  'candy-cane': new THREE.Euler(-Math.PI / 2, 0, -0.35), popsicle: new THREE.Euler(-Math.PI / 2, 0, -0.35), dango: new THREE.Euler(-Math.PI / 2, 0, -0.35),
  watermelon: new THREE.Euler(-Math.PI / 2, 0, -0.2), 'pumpkin-bucket': new THREE.Euler(0, -0.3, 0),
};
/** Flat things lie down, a little smaller than in the hand: they fit between the mouse and the things behind it. */
const LAID: Partial<Record<HandShape, number>> = { tablet: 0.78, notebook: 0.78, book: 0.66, 'red-envelope': 0.86, mooncake: 1, 'candied-haws': 0.78, 'candy-cane': 0.85, popsicle: 0.9, watermelon: 0.62, dango: 0.85 };

/** Something held in the right hand of one person. */
export class HeldItem {
  readonly mesh: THREE.Mesh;
  private readonly arm: THREE.Bone;
  private readonly inHand = new THREE.Matrix4();
  private readonly onDesk = new THREE.Matrix4();
  /** Hangs in the air on a string: stands straight up whatever the hand does. */
  private readonly floats: boolean;

  constructor(mesh: THREE.Mesh, arm: THREE.Bone, armInverse: THREE.Matrix4, shape: HandShape) {
    this.mesh = mesh;
    this.arm = arm;
    this.floats = shape === 'balloon';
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

  /** Once per frame, after the arm has moved: a balloon goes where the hand goes but never tips over. `owner` is the person's own group. */
  follow(owner: THREE.Object3D): void {
    if (!this.floats || this.mesh.parent !== this.arm) return;
    this.arm.updateWorldMatrix(true, false);
    owner.matrixWorld.decompose(scratch.at, scratch.turn, scratch.scale);
    scratch.at.setFromMatrixPosition(scratch.matrix.multiplyMatrices(this.arm.matrixWorld, this.inHand));
    scratch.matrix.compose(scratch.at, scratch.turn, scratch.scale);
    this.mesh.matrix.copy(this.arm.matrixWorld).invert().multiply(scratch.matrix);
    this.mesh.matrixWorldNeedsUpdate = true;
  }
}

const scratch = { at: new THREE.Vector3(), turn: new THREE.Quaternion(), scale: new THREE.Vector3(), matrix: new THREE.Matrix4() };

/**
 * Once per frame, after the clips: somebody sitting at a desk has put the thing down on it; everybody else holds it,
 * with the arm up as far as `grip` says (0: a gesture uses it). `owner` is the person's own group.
 */
export function keepHeld(item: HeldItem, arm: HoldingArm, owner: THREE.Object3D, spot: Pick<Spot, 'kind' | 'pose'>, { walking, gesturing, grip = gesturing ? 0 : 1 }: { walking: boolean; gesturing: boolean; grip?: number }): void {
  const atDesk = spot.kind === 'desk' && spot.pose === 'sit' && !walking;
  item.place(atDesk ? owner : null);
  if (!atDesk) arm.apply(easeInOutSine(grip));
  item.follow(owner);
}

/**
 * Each frame, for a cane or a crutch: in the left hand on the way and while standing, the arm on it and swinging along
 * with the steps; sitting, it is put aside (against the desk, beside a nap pod, or beside the knees) and the arm is free.
 */
export function keepAid(worn: Pick<WornAid, 'place'> | null, aid: MemberAid, arm: Pick<HoldingArm, 'apply'>, spot: Pick<Spot, 'kind' | 'pose'>, { walking, swing, elapsed, inPod = false }: { walking: boolean; swing: boolean; elapsed: number; inPod?: boolean }): void {
  const seated = !walking && spot.pose === 'sit';
  worn?.place(!seated ? 'use' : inPod ? 'pod' : spot.kind === 'desk' ? 'desk' : 'knees');
  if (!seated) arm.apply(1, aidSwing(aid, walking && swing, elapsed), true);
}

/** Gives a cloned character of `model` the thing `assetKey` to hold; null when it is not one or the model has no arm bone. */
export function holdInHand(root: THREE.Object3D, model: string, assetKey: string | null, detail: Detail = 'near'): { item: HeldItem; undo: () => void } | null {
  const entry = lookupAsset(assetKey, 'hand');
  const body = skinnedMesh(root, /body/i);
  const bone = body?.skeleton.bones.findIndex(b => b.name === 'arm-right') ?? -1;
  if (entry?.kind !== 'procedural' || entry.place !== 'hand' || !body || bone < 0) return null;
  const key = `hand:${entry.key}|${detail}`;
  const partsOf = detail === 'far' ? farHandParts : handParts;
  const mesh = accessoryMesh('ao-held', acquireGeometry(key, () => mergeParts(partsOf(entry.shape, entry.color, entry.accent))), acquireMaterial());
  const item = new HeldItem(mesh, body.skeleton.bones[bone], body.skeleton.boneInverses[bone], entry.shape);
  item.place(null);
  const uncut = cutMesh(body, { freeHand: model });
  return {
    item,
    undo: () => {
      mesh.removeFromParent();
      uncut();
      releaseGeometry(key);
      releaseMaterial();
    },
  };
}

/** The folder of a hand-over: upright in the hand that is held out (`holding-*` clips), in the arm's own frame. */
const FOLDER_COLOR = '#f2b84b';
const FOLDER_SIZE = [0.13, 0.17, 0.02] as const;

const FOLDER = {
  name: 'ao-folder', capacity: MAX_HANDOFFS, geometry: () => mergeParts([part(new THREE.BoxGeometry(...FOLDER_SIZE), FOLDER_COLOR)]),
} as const;

/** A folder to carry over, on `arm`, the arm bone of somebody in `scene`: all of them are one draw call (scene/hanging.ts). */
export function hangFolder(scene: THREE.Object3D, arm: THREE.Object3D): Hanging {
  return hang(scene, FOLDER, arm);
}

// ---- An aid ---------------------------------------------------------------------------------------

/** The aid of one person, part of the body mesh (scene/bodyParts.ts). A held one can be put aside and taken up again. */
export class WornAid {
  readonly aid: MemberAid;
  private readonly body: THREE.SkinnedMesh;
  private readonly model: string;
  private readonly fit: AidFit;
  private at: AidPlace;
  private undo: () => void;

  constructor(body: THREE.SkinnedMesh, model: string, aid: MemberAid, at: AidPlace, fit: AidFit) {
    this.body = body;
    this.fit = fit;
    this.model = model;
    this.aid = aid;
    this.at = at;
    this.undo = cutMesh(body, { aid: { aid, aidPlace: at, aidFit: fit, model } });
  }

  /** Cheap when nothing changes. */
  place(at: AidPlace): void {
    if (at === this.at || !isHandAid(this.aid)) return;
    this.at = at;
    // Takes the place of the cut before it: one mesh has one aid.
    this.undo = cutMesh(this.body, { aid: { aid: this.aid, aidPlace: at, aidFit: this.fit, model: this.model } });
  }

  remove(): void {
    this.undo();
  }
}

/** Gives a cloned character of `model` its aid; null without one. After dressPerson, so the body has what the outfit adds. */
export function giveAid(root: THREE.Object3D, model: string, aid: MemberAid | null, at: AidPlace = 'use'): WornAid | null {
  const body = aid ? skinnedMesh(root, /body/i) : null;
  const { position, scale } = root;
  const fit: AidFit = { scale: [scale.x, scale.y, scale.z], x: position.x, z: position.z };
  return body && aid ? new WornAid(body, model, aid, isHandAid(aid) ? at : 'use', fit) : null;
}

// ---- One person -----------------------------------------------------------------------------------

function isCharacterModel(model: string): model is CharacterModel {
  return (CHARACTER_MODELS as readonly string[]).includes(model);
}

/**
 * Dresses a cloned character: outfit colours, what is worn on the head, and with `detail` far the simple version
 * of the character itself. Returns the undo of all of it.
 */
export function dressPerson(
  root: THREE.Object3D, model: string, look: Pick<Appearance, 'top' | 'bottom' | 'head' | 'face'>, loaded: AccessoryParts = {}, detail: Detail = 'near',
): () => void {
  const top = clothOf(look.top, 'top');
  const bottom = clothOf(look.bottom, 'bottom');
  const outfit = isCharacterModel(model) && top && bottom ? dressBody(root, model, top, bottom) : null;
  const simple = detail === 'far' ? [/head/i, /body/i].map(name => skinnedMesh(root, name)).map(mesh => (mesh ? cutMesh(mesh, { far: true }) : null)) : [];
  const shirt = lookupAsset(look.top, 'top');
  const body = outfit && shirt?.kind === 'palette' && shirt.cut === 'hoodie' ? skinnedMesh(root, /body/i) : null;
  const hoodie = body ? cutMesh(body, { hoodie: true }) : null;
  const worn = wearOnHead(root, look.head, look.face, loaded, { model, detail });
  return () => {
    worn?.();
    hoodie?.();
    for (const undo of simple) undo?.();
    outfit?.undo();
  };
}

/** Headwear is taken off while sleeping in a nap pod so tall hats never poke out of the hood shell. */
export function shownHeadwear(head: string | null, inNapPod: boolean): string | null {
  return inNapPod ? null : head;
}

/**
 * dressPerson for a mounted person: dresses at once, and again when a model file the look needs has loaded (only the
 * full version needs one). `changed` is called after every change. Returns the undo, which also stops the waiting.
 */
export function dressMounted(
  root: THREE.Object3D, model: string, look: Pick<Appearance, 'top' | 'bottom' | 'head' | 'face'>, detail: Detail, models: Pick<ModelCache, 'load'>, changed: () => void,
): () => void {
  let undo = dressPerson(root, model, look, {}, detail);
  let alive = true;
  if (detail === 'near') void loadAccessoryParts(look, models).then(loaded => {
    if (!alive || Object.keys(loaded).length === 0) return;
    undo();
    undo = dressPerson(root, model, look, loaded, detail);
    changed();
  });
  changed();
  return () => {
    alive = false;
    undo();
    changed();
  };
}

// ---- On the desk ----------------------------------------------------------------------------------

/**
 * Fills `mesh` with the shared geometry and material of desk ornament `assetKey`. Returns the release;
 * null (and the mesh untouched) when the key is not a desk ornament.
 */
export function holdOrnament(mesh: THREE.Mesh, assetKey: string | null, detail: Detail = 'near'): (() => void) | null {
  const entry = lookupAsset(assetKey, 'desk');
  if (entry?.kind !== 'procedural' || entry.place !== 'desk') return null;
  const key = `desk:${entry.key}|${detail}`;
  mesh.geometry = acquireGeometry(key, () => mergeParts((detail === 'far' ? farOrnamentParts : ornamentParts)(entry.shape, entry.color)));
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
