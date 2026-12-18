// What a person wears besides the model itself: top and bottom colours (scene/palette.ts), headwear and
// glasses on the head bone, and the desk ornament. Headwear and glasses are small low-poly shapes built
// here from three's primitives (no outside assets), coloured per vertex, flat shaded. Everything is
// shared: one material for all of them, one merged geometry per headwear+glasses combination (so a person
// adds at most one draw call, and none to the shadow pass), one geometry per desk ornament. Shared
// resources are reference counted and disposed when the last wearer goes, so an unmounted scene keeps
// no geometry or material behind.
import { useEffect, useMemo } from 'react';
import { useThree } from '@react-three/fiber';
import * as THREE from 'three';
import { mergeGeometries } from 'three/examples/jsm/utils/BufferGeometryUtils.js';
import { lookupAsset, paletteColor, type OrnamentShape, type WearableShape } from '../logic/appearance.ts';
import { CHARACTER_MODELS, type CharacterModel } from '../logic/profile.ts';
import { useMemberLook } from '../hooks/useMemberProfile';
import { dressBody } from './palette';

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

// ---- Building shapes ------------------------------------------------------------------------------

type Part = THREE.BufferGeometry;

/** A part placed and painted: non-indexed, with a colour attribute, ready to merge. */
function part(geometry: THREE.BufferGeometry, color: string, at: [number, number, number] = [0, 0, 0],
  rotation: [number, number, number] = [0, 0, 0], scale: [number, number, number] = [1, 1, 1]): Part {
  const g = geometry.index ? geometry.toNonIndexed() : geometry;
  if (g !== geometry) geometry.dispose();
  g.deleteAttribute('uv');
  g.applyMatrix4(new THREE.Matrix4().compose(new THREE.Vector3(...at), new THREE.Quaternion().setFromEuler(new THREE.Euler(...rotation)), new THREE.Vector3(...scale)));
  const c = new THREE.Color(color);
  const colors = new Float32Array(g.getAttribute('position').count * 3);
  for (let i = 0; i < colors.length; i += 3) {
    colors[i] = c.r;
    colors[i + 1] = c.g;
    colors[i + 2] = c.b;
  }
  g.setAttribute('color', new THREE.BufferAttribute(colors, 3));
  return g;
}

function merge(parts: Part[]): THREE.BufferGeometry {
  const merged = mergeGeometries(parts, false);
  for (const p of parts) p.dispose();
  if (!merged) throw new Error('accessory parts do not merge');
  merged.computeVertexNormals();
  merged.computeBoundingSphere();
  return merged;
}

function shade(hex: string, factor: number): string {
  const c = new THREE.Color(hex);
  return '#' + c.multiplyScalar(factor).getHexString();
}

/**
 * Headwear and glasses in the head frame: the head's bounding box is the cube -0.5..0.5 on each axis,
 * +y up, +z the face. Scaled to each model's head when worn.
 */
function wearableParts(shape: WearableShape, color: string): Part[] {
  switch (shape) {
    case 'cap':
      return [
        part(new THREE.SphereGeometry(0.55, 10, 4, 0, Math.PI * 2, 0, Math.PI / 2), color, [0, 0.22, -0.02], [0, 0, 0], [1.02, 0.62, 1.04]),
        part(new THREE.BoxGeometry(0.72, 0.05, 0.36), shade(color, 0.82), [0, 0.24, 0.6]),
        part(new THREE.SphereGeometry(0.06, 6, 3), shade(color, 1.15), [0, 0.57, -0.02]),
      ];
    case 'beanie':
      return [
        part(new THREE.SphereGeometry(0.53, 10, 4, 0, Math.PI * 2, 0, Math.PI / 2), color, [0, 0.12, 0], [0, 0, 0], [1, 1.05, 1.02]),
        part(new THREE.CylinderGeometry(0.55, 0.55, 0.2, 12, 1, true), shade(color, 0.8), [0, 0.15, 0], [0, 0, 0], [1, 1, 1.02]),
        part(new THREE.IcosahedronGeometry(0.11, 0), '#f4f1ea', [0, 0.66, 0]),
      ];
    case 'headphones':
      return [
        part(new THREE.TorusGeometry(0.58, 0.045, 4, 14, Math.PI), color, [0, 0.02, 0], [0, 0, 0], [1, 0.95, 1]),
        part(new THREE.CylinderGeometry(0.15, 0.15, 0.12, 10), color, [-0.58, 0.0, 0], [0, 0, Math.PI / 2]),
        part(new THREE.CylinderGeometry(0.15, 0.15, 0.12, 10), color, [0.58, 0.0, 0], [0, 0, Math.PI / 2]),
        part(new THREE.CylinderGeometry(0.11, 0.11, 0.13, 10), '#d9534f', [-0.6, 0.0, 0], [0, 0, Math.PI / 2]),
        part(new THREE.CylinderGeometry(0.11, 0.11, 0.13, 10), '#d9534f', [0.6, 0.0, 0], [0, 0, Math.PI / 2]),
      ];
    case 'party-hat':
      return [
        part(new THREE.ConeGeometry(0.24, 0.5, 8), color, [0.05, 0.67, 0], [0, 0, -0.18]),
        part(new THREE.CylinderGeometry(0.245, 0.245, 0.05, 8), '#e2533f', [0.01, 0.44, 0], [0, 0, -0.18]),
        part(new THREE.IcosahedronGeometry(0.07, 0), '#f4f1ea', [0.14, 0.92, 0]),
      ];
    case 'glasses-round':
    case 'glasses-square': {
      const round = shape === 'glasses-round';
      const y = -0.06;
      const z = 0.53;
      const rim = (x: number) => round
        ? part(new THREE.TorusGeometry(0.14, 0.028, 4, 14), color, [x, y, z])
        : part(new THREE.TorusGeometry(0.17, 0.034, 4, 4), color, [x, y, z], [0, 0, Math.PI / 4], [1.1, 0.8, 1]);
      return [
        rim(-0.2), rim(0.2),
        part(new THREE.BoxGeometry(0.12, 0.03, 0.03), color, [0, y + 0.02, z]),
        part(new THREE.BoxGeometry(0.03, 0.03, 0.55), color, [-0.36, y + 0.02, z - 0.27]),
        part(new THREE.BoxGeometry(0.03, 0.03, 0.55), color, [0.36, y + 0.02, z - 0.27]),
      ];
    }
  }
}

/** Desk ornaments in world units (a desk top is about 0.73 × 0.56), standing on y = 0. */
function ornamentParts(shape: OrnamentShape, color: string): Part[] {
  switch (shape) {
    case 'cactus':
      return [
        part(new THREE.CylinderGeometry(0.045, 0.035, 0.055, 8), '#c8693f', [0, 0.0275, 0]),
        part(new THREE.CylinderGeometry(0.028, 0.03, 0.1, 7), color, [0, 0.1, 0]),
        part(new THREE.SphereGeometry(0.028, 7, 4), color, [0, 0.15, 0]),
        part(new THREE.CylinderGeometry(0.014, 0.014, 0.05, 6), color, [0.035, 0.11, 0], [0, 0, -0.5]),
        part(new THREE.SphereGeometry(0.018, 6, 4), '#f08fb0', [0, 0.18, 0]),
      ];
    case 'trophy':
      return [
        part(new THREE.BoxGeometry(0.08, 0.025, 0.08), '#4a3b2f', [0, 0.0125, 0]),
        part(new THREE.CylinderGeometry(0.012, 0.018, 0.05, 6), color, [0, 0.05, 0]),
        part(new THREE.CylinderGeometry(0.045, 0.022, 0.06, 8), color, [0, 0.105, 0]),
        part(new THREE.TorusGeometry(0.022, 0.006, 4, 8, Math.PI), color, [-0.046, 0.11, 0], [0, 0, Math.PI / 2]),
        part(new THREE.TorusGeometry(0.022, 0.006, 4, 8, Math.PI), color, [0.046, 0.11, 0], [0, 0, -Math.PI / 2]),
      ];
    case 'duck':
      return [
        part(new THREE.SphereGeometry(0.045, 8, 5), color, [0, 0.038, 0], [0, 0, 0], [1, 0.8, 1.25]),
        part(new THREE.SphereGeometry(0.03, 8, 5), color, [0, 0.09, 0.03]),
        part(new THREE.ConeGeometry(0.014, 0.03, 6), '#ee8a3c', [0, 0.085, 0.066], [Math.PI / 2, 0, 0]),
        part(new THREE.SphereGeometry(0.006, 4, 3), '#1f2228', [-0.016, 0.1, 0.054]),
        part(new THREE.SphereGeometry(0.006, 4, 3), '#1f2228', [0.016, 0.1, 0.054]),
      ];
  }
}

/** Merged geometry of what a person wears on the head (headwear and/or glasses), shared per combination. */
function wearableGeometryKey(head: string | null, face: string | null): string | null {
  const h = lookupAsset(head, 'head');
  const f = lookupAsset(face, 'face');
  if (!h && !f) return null;
  return `wear:${h?.key ?? '-'}+${f?.key ?? '-'}`;
}

function buildWearable(head: string | null, face: string | null): THREE.BufferGeometry {
  const parts: Part[] = [];
  for (const entry of [lookupAsset(head, 'head'), lookupAsset(face, 'face')]) {
    if (entry?.kind === 'procedural' && (entry.place === 'head' || entry.place === 'face')) parts.push(...wearableParts(entry.shape, entry.color));
  }
  return merge(parts);
}

// ---- The head frame of a model --------------------------------------------------------------------

interface HeadFrame {
  /** The head bone the wearables hang from. */
  bone: THREE.Bone;
  /** Head frame (box centre, box size) expressed in the bone's local space. */
  matrix: THREE.Matrix4;
}

const headBoxes = new WeakMap<THREE.BufferGeometry, THREE.Box3>();

/**
 * Finds the head bone and the head's box at bind pose. The head mesh's vertices all follow the head bone;
 * bindMatrix × vertex is the bind-pose position, boneInverse turns it into the bone's own space, so a
 * child of the bone with that matrix follows the head through every animation.
 */
export function headFrameOf(root: THREE.Object3D): HeadFrame | null {
  let head: THREE.SkinnedMesh | null = null;
  root.traverse(o => {
    const m = o as THREE.SkinnedMesh;
    if (!head && m.isSkinnedMesh && /head/i.test(m.name)) head = m;
  });
  if (!head) return null;
  const mesh: THREE.SkinnedMesh = head;
  const index = mesh.skeleton.bones.findIndex(b => b.name === 'head');
  if (index < 0) return null;
  let box = headBoxes.get(mesh.geometry);
  if (!box) {
    box = new THREE.Box3();
    const pos = mesh.geometry.getAttribute('position');
    const v = new THREE.Vector3();
    for (let i = 0; i < pos.count; i++) box.expandByPoint(v.fromBufferAttribute(pos, i).applyMatrix4(mesh.bindMatrix));
    headBoxes.set(mesh.geometry, box);
  }
  const centre = box.getCenter(new THREE.Vector3());
  const size = box.getSize(new THREE.Vector3());
  const matrix = mesh.skeleton.boneInverses[index].clone().multiply(new THREE.Matrix4().compose(centre, new THREE.Quaternion(), size));
  return { bone: mesh.skeleton.bones[index], matrix };
}

/**
 * Puts headwear and glasses on a cloned character. Returns the undo (takes them off and releases the
 * shared geometry and material); null when nothing is worn or the model has no head bone.
 */
export function wearOnHead(root: THREE.Object3D, head: string | null, face: string | null): (() => void) | null {
  const key = wearableGeometryKey(head, face);
  if (!key) return null;
  const frame = headFrameOf(root);
  if (!frame) return null;
  const geometry = acquireGeometry(key, () => buildWearable(head, face));
  const mesh = new THREE.Mesh(geometry, acquireMaterial());
  mesh.name = 'ao-wearable';
  mesh.castShadow = false;
  mesh.receiveShadow = false;
  mesh.matrixAutoUpdate = false;
  mesh.matrix.copy(frame.matrix);
  frame.bone.add(mesh);
  return () => {
    frame.bone.remove(mesh);
    releaseGeometry(key);
    releaseMaterial();
  };
}

function isCharacterModel(model: string): model is CharacterModel {
  return (CHARACTER_MODELS as readonly string[]).includes(model);
}

/** Dresses a cloned character: outfit colours and head wearables. Returns the undo of both. */
export function dressPerson(root: THREE.Object3D, model: string, look: { top: string; bottom: string; head: string | null; face: string | null }): () => void {
  const top = paletteColor(look.top, 'top');
  const bottom = paletteColor(look.bottom, 'bottom');
  const outfit = isCharacterModel(model) && top && bottom ? dressBody(root, model, top, bottom) : null;
  const worn = wearOnHead(root, look.head, look.face);
  return () => {
    worn?.();
    outfit?.undo();
  };
}

/** The look of member `id` on its cloned character `root` (rendered inside Person). */
export function Accessories({ id, model, root }: { id: string; model: string; root: THREE.Object3D }) {
  const look = useMemberLook(id);
  const invalidate = useThree(s => s.invalidate);
  const { top, bottom, head, face } = look;
  useEffect(() => {
    const undo = dressPerson(root, model, { top, bottom, head, face });
    invalidate();
    return () => {
      undo();
      invalidate();
    };
  }, [root, model, top, bottom, head, face, invalidate]);
  return null;
}

/**
 * Fills `mesh` with the shared geometry and material of desk ornament `assetKey`. Returns the release;
 * null (and the mesh untouched) when the key is not a desk ornament.
 */
export function holdOrnament(mesh: THREE.Mesh, assetKey: string | null): (() => void) | null {
  const entry = lookupAsset(assetKey, 'desk');
  if (entry?.kind !== 'procedural' || entry.place !== 'desk') return null;
  const key = 'desk:' + entry.key;
  mesh.geometry = acquireGeometry(key, () => merge(ornamentParts(entry.shape, entry.color)));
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
const EMPTY_GEOMETRY = new THREE.BufferGeometry();

/**
 * A desk ornament, standing at `position` (on the desk top) and turned by `rotationY`. Where it stands is
 * the layout's decision; a key that is not a desk ornament draws nothing.
 */
export function DeskOrnament({ assetKey, position, rotationY = 0 }: { assetKey: string | null; position: [number, number, number]; rotationY?: number }) {
  const invalidate = useThree(s => s.invalidate);
  // A plain holder; the shared geometry and material are put in and taken out by the effect.
  const mesh = useMemo(() => {
    const m = new THREE.Mesh(EMPTY_GEOMETRY, []);
    m.name = 'ao-desk-ornament';
    m.castShadow = false;
    m.receiveShadow = true;
    m.visible = false;
    return m;
  }, []);
  useEffect(() => {
    const release = holdOrnament(mesh, assetKey);
    invalidate();
    return () => {
      release?.();
      invalidate();
    };
  }, [mesh, assetKey, invalidate]);
  // dispose={null}: what the mesh holds is shared and released above, never by React Three Fiber.
  return <primitive object={mesh} position={position} rotation={[0, rotationY, 0]} dispose={null} />;
}
