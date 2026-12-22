// The position badge on a person's chest (block U16): a card in the position's colour with a photo and a name
// line, on a lanyard. All badges are one InstancedMesh of one box, so they cost one draw call however many people
// wear one, none to the shadow pass, and nothing at all when nobody has a position. Drawn with the shader program
// of the desk screens, like the confetti: no program of its own. Cosmetic: the colour comes from logic/positions.ts
// and says nothing about what a member may do. test/office3d/chestBadge.test.ts.
import * as THREE from 'three';
import { GLOW_ATTRIBUTE, screenMaterial } from './instancing.ts';

/** Where the card hangs at bind pose, the same height on every character (they share one skeleton). */
export const CARD = { x: 0, y: 0.226, width: 0.074, height: 0.088, depth: 0.008 } as const;
/** The lanyard's ends on the shoulders, under the chin. */
const SHOULDER = { x: 0.05, y: 0.335 };
/** How far in front of the clothes the card's middle is. */
const GAP = 0.005;
const WHITE = '#fbfbf8';
const INK = '#4a5264';
/** Bright enough by itself to tell the colours apart at night. */
const GLOW = 0.12;

interface Piece { at: [number, number, number]; size: [number, number, number]; turn?: number; color: string | null }

const strap = (side: 1 | -1): Piece => {
  const bottom = CARD.y + CARD.height / 2 - 0.004;
  const dx = SHOULDER.x - 0.006;
  const dy = SHOULDER.y - bottom;
  return { at: [side * (0.006 + dx / 2), bottom + dy / 2, -0.001], size: [0.011, Math.hypot(dx, dy), 0.004], turn: side * -Math.atan2(dx, dy), color: null };
};

/** Relative to the chest's front (z = 0 there). `color` null: the position's own. */
const PIECES: readonly Piece[] = [
  { at: [CARD.x, CARD.y, GAP], size: [CARD.width, CARD.height, CARD.depth], color: null },
  { at: [CARD.x, CARD.y - 0.009, GAP + 0.003], size: [CARD.width - 0.014, CARD.height - 0.03, CARD.depth], color: WHITE },
  { at: [CARD.x, CARD.y + 0.002, GAP + 0.0055], size: [0.026, 0.026, CARD.depth], color: null },
  { at: [CARD.x, CARD.y - 0.025, GAP + 0.0055], size: [0.04, 0.008, CARD.depth], color: INK },
  strap(1),
  strap(-1),
];
/** From afar: the card and its white label. */
const FAR_PIECES = 2;
export const PIECES_PER_BADGE = PIECES.length;

/** A unit box without its back, which is never seen. */
export function badgeGeometry(): THREE.BufferGeometry {
  const box = new THREE.BoxGeometry(1, 1, 1);
  const normal = box.getAttribute('normal');
  const index = [...box.index!.array].filter((_, i, all) => normal.getZ(all[i - (i % 3)]) > -0.5);
  box.setIndex(index);
  box.clearGroups();
  box.deleteAttribute('uv');
  return box;
}

/** The chest of one person: the bone the badge follows and where its front is in that bone's space. */
export interface Chest {
  bone: THREE.Object3D;
  front: THREE.Matrix4;
}

const fronts = new WeakMap<THREE.BufferGeometry, number>();

/** How far forward the clothes reach behind the card and the lanyard (ties, collars and pockets included). */
function chestFront(geometry: THREE.BufferGeometry): number {
  const known = fronts.get(geometry);
  if (known !== undefined) return known;
  const mesh = new THREE.Mesh(geometry, new THREE.MeshBasicMaterial({ side: THREE.DoubleSide }));
  const ray = new THREE.Raycaster();
  const ahead = new THREE.Vector3(0, 0, -1);
  let front = -Infinity;
  for (const x of [-1, 0, 1]) {
    for (const y of [-1, 0, 1]) {
      ray.set(new THREE.Vector3(CARD.x + (x * CARD.width) / 2, CARD.y + (y * CARD.height) / 2, 1), ahead);
      front = Math.max(front, ray.intersectObject(mesh)[0]?.point.z ?? -Infinity);
    }
  }
  mesh.material.dispose();
  const z = Number.isFinite(front) ? front : 0.08;
  fronts.set(geometry, z);
  return z;
}

/** The chest of a cloned character; null for a model without a torso bone. Read before it is dressed (the cuts change the body). */
export function chestOf(root: THREE.Object3D): Chest | null {
  let found: Chest | null = null;
  root.traverse((o) => {
    const body = o as THREE.SkinnedMesh;
    if (found || !body.isSkinnedMesh || !/body/i.test(body.name)) return;
    const i = body.skeleton.bones.findIndex((b) => b.name === 'torso');
    if (i < 0) return;
    found = {
      bone: body.skeleton.bones[i],
      front: body.skeleton.boneInverses[i].clone().multiply(new THREE.Matrix4().makeTranslation(0, 0, chestFront(body.geometry))),
    };
  });
  return found;
}

const PLACED = PIECES.map(({ at, size, turn = 0 }) => new THREE.Matrix4().compose(
  new THREE.Vector3(...at), new THREE.Quaternion().setFromAxisAngle(new THREE.Vector3(0, 0, 1), turn), new THREE.Vector3(...size),
));

export interface BadgeRoom {
  chests: ReadonlyMap<string, Chest>;
  isNear: (id: string) => boolean;
}

/**
 * All badges of the office. They follow the chests when the renderer updates the scene's matrices, after every
 * animation of the frame has been applied, so a badge never trails behind its wearer.
 */
export class BadgeMesh extends THREE.InstancedMesh<THREE.BufferGeometry, THREE.MeshStandardMaterial> {
  private wearers: ReadonlyMap<string, string> = new Map();
  private readonly room: BadgeRoom;
  private readonly m = new THREE.Matrix4();
  private readonly c = new THREE.Color();
  /** Who has which instances now, to write the colours only when that changes. */
  private written = '';

  constructor(room: BadgeRoom, people: number) {
    const capacity = people * PIECES_PER_BADGE;
    const geometry = badgeGeometry();
    geometry.setAttribute(GLOW_ATTRIBUTE, new THREE.InstancedBufferAttribute(new Float32Array(capacity).fill(GLOW), 1));
    const material = screenMaterial();
    material.roughness = 0.62;
    super(geometry, material, capacity);
    this.room = room;
    this.name = 'ao-chest-badges';
    this.count = 0;
    this.frustumCulled = false;
    this.castShadow = false;
    this.receiveShadow = false;
    this.instanceMatrix.setUsage(THREE.DynamicDrawUsage);
    this.setColorAt(0, this.c.set('#ffffff'));
  }

  /** Badge colour by member id. */
  setWearers(wearers: ReadonlyMap<string, string>): void {
    this.wearers = wearers;
    this.written = '';
  }

  override updateMatrixWorld(force?: boolean): void {
    super.updateMatrixWorld(force);
    this.follow();
  }

  private follow(): void {
    let n = 0;
    let who = '';
    const drawn: string[] = [];
    for (const [id, color] of this.wearers) {
      const chest = this.room.chests.get(id);
      if (!chest || n + PIECES_PER_BADGE > this.instanceMatrix.count) continue;
      const pieces = this.room.isNear(id) ? PIECES_PER_BADGE : FAR_PIECES;
      chest.bone.updateWorldMatrix(true, false);
      for (let i = 0; i < pieces; i++) {
        this.setMatrixAt(n + i, this.m.multiplyMatrices(chest.bone.matrixWorld, chest.front).multiply(PLACED[i]));
        drawn.push(PIECES[i].color ?? color);
      }
      who += `${id}:${pieces};`;
      n += pieces;
    }
    this.count = n;
    this.visible = n > 0;
    this.instanceMatrix.needsUpdate = n > 0;
    if (who === this.written) return;
    this.written = who;
    drawn.forEach((color, i) => this.setColorAt(i, this.c.set(color)));
    if (this.instanceColor) this.instanceColor.needsUpdate = true;
  }

  /** Not `dispose`: React Three Fiber takes that one away from an object it must leave alone (dispose={null}). */
  free(): void {
    this.geometry.dispose();
    this.material.dispose();
    this.dispatchEvent({ type: 'dispose' } as never);
  }
}
