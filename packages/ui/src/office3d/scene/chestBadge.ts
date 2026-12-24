// The position badge on a person's chest (block U16): a card in the position's colour with the position's shape in
// white, or the other way round (org/badgeShapes.ts), on a lanyard. The shape tells the position, the colour only
// helps; from afar the card is larger and the lanyard goes. All badges are one InstancedMesh of one flat square, so
// they cost one draw call however many people wear one, none to the shadow pass, and nothing at all when nobody has a
// position. Drawn with the shader program of the desk screens, like the confetti: no program of its own. Cosmetic: what is worn comes from
// logic/positions.ts and says nothing about what a member may do. test/office3d/chestBadge.test.ts.
import * as THREE from 'three';
import { BADGE_SHAPES, type BadgeLook, type BadgeShape } from '../../org/badgeShapes.ts';
import { GLOW_ATTRIBUTE, screenMaterial } from './instancing.ts';

/** Where the card hangs at bind pose, the same height on every character (they share one skeleton). */
export const CARD = { x: 0, y: 0.226, width: 0.094, height: 0.088, depth: 0.008 } as const;
/** The shape's square on the card. */
const SHAPE = 0.072;
/** How much larger the card is from afar, where it is a few pixels. */
const FAR_SCALE = 1.35;
/** The lanyard's ends on the shoulders, under the chin. */
const SHOULDER = { x: 0.05, y: 0.335 };
/** How far in front of the clothes the card's middle is. */
const GAP = 0.005;
const WHITE = '#fbfbf8';
/** Bright enough by itself to tell the colours apart at night. */
const GLOW = 0.12;

interface Piece { at: [number, number, number]; size: [number, number, number]; turn?: number; color: string | null }

const strap = (side: 1 | -1): Piece => {
  const bottom = CARD.y + CARD.height / 2 - 0.004;
  const dx = SHOULDER.x - 0.006;
  const dy = SHOULDER.y - bottom;
  return { at: [side * (0.006 + dx / 2), bottom + dy / 2, -0.001], size: [0.011, Math.hypot(dx, dy), 0.004], turn: side * -Math.atan2(dx, dy), color: null };
};

/** Relative to the chest's front (z = 0 there). `color` null: the position's own. The shape and the card first: they are all of it from afar. */
function piecesOf(shape: BadgeShape): readonly Piece[] {
  return [
    { at: [CARD.x, CARD.y, GAP], size: [CARD.width, CARD.height, CARD.depth], color: null },
    ...BADGE_SHAPES[shape].bars.map(({ x, y, w, h, turn }): Piece => ({
      at: [CARD.x + x * SHAPE, CARD.y + y * SHAPE, GAP + 0.003], size: [w * SHAPE, h * SHAPE, CARD.depth], turn, color: WHITE,
    })),
    strap(1),
    strap(-1),
  ];
}
const STRAPS = 2;

/** The front of a unit box: a badge is too thin for its sides to show, and nobody sees its back. */
export function badgeGeometry(): THREE.BufferGeometry {
  const front = new THREE.PlaneGeometry(1, 1).translate(0, 0, 0.5);
  front.deleteAttribute('uv');
  return front;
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

const place = ({ at, size, turn = 0 }: Piece) => new THREE.Matrix4().compose(
  new THREE.Vector3(...at), new THREE.Quaternion().setFromAxisAngle(new THREE.Vector3(0, 0, 1), turn), new THREE.Vector3(...size),
);
/** Larger about the card's middle, and no further in front. */
const AFAR = new THREE.Matrix4().makeTranslation(CARD.x, CARD.y, 0)
  .scale(new THREE.Vector3(FAR_SCALE, FAR_SCALE, 1)).multiply(new THREE.Matrix4().makeTranslation(-CARD.x, -CARD.y, 0));

interface Drawing { near: readonly THREE.Matrix4[]; far: readonly THREE.Matrix4[]; colors: readonly (string | null)[] }
const DRAWINGS = Object.fromEntries((Object.keys(BADGE_SHAPES) as BadgeShape[]).map((shape) => {
  const pieces = piecesOf(shape);
  const near = pieces.map(place);
  return [shape, { near, far: near.slice(0, -STRAPS).map((m) => AFAR.clone().multiply(m)), colors: pieces.map((p) => p.color) }];
})) as unknown as Readonly<Record<BadgeShape, Drawing>>;
/** The most squares one badge takes: the budget of a full office counts on it (scripts/verify-office3d-perf.mjs). */
export const MOST_PIECES = Math.max(...Object.values(DRAWINGS).map((d) => d.near.length));

export interface Worn { color: string; look: BadgeLook }

/** What everyone on screen wears: the badge of their own position; nobody without one is in it. */
export function wornBy(people: readonly { id: string }[], positions: ReadonlyMap<string, { badgeColor: string; badgeLook: BadgeLook }>): Map<string, Worn> {
  return new Map(people.flatMap(({ id }) => {
    const position = positions.get(id);
    return position ? [[id, { color: position.badgeColor, look: position.badgeLook }] as const] : [];
  }));
}

export interface BadgeRoom {
  chests: ReadonlyMap<string, Chest>;
  isNear: (id: string) => boolean;
}

/**
 * All badges of the office. They follow the chests when the renderer updates the scene's matrices, after every
 * animation of the frame has been applied, so a badge never trails behind its wearer.
 */
export class BadgeMesh extends THREE.InstancedMesh<THREE.BufferGeometry, THREE.MeshStandardMaterial> {
  private wearers: ReadonlyMap<string, Worn> = new Map();
  private readonly room: BadgeRoom;
  private readonly m = new THREE.Matrix4();
  private readonly c = new THREE.Color();
  /** Who has which instances now, to write the colours only when that changes. */
  private written = '';

  constructor(room: BadgeRoom, people: number) {
    const capacity = people * MOST_PIECES;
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

  /** What each member wears, by member id. */
  setWearers(wearers: ReadonlyMap<string, Worn>): void {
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
    for (const [id, { color, look: { shape, inverse } }] of this.wearers) {
      const chest = this.room.chests.get(id);
      if (!chest || n + MOST_PIECES > this.instanceMatrix.count) continue;
      const { near, far, colors } = DRAWINGS[shape];
      const pieces = this.room.isNear(id) ? near : far;
      chest.bone.updateWorldMatrix(true, false);
      pieces.forEach((piece, i) => {
        this.setMatrixAt(n + i, this.m.multiplyMatrices(chest.bone.matrixWorld, chest.front).multiply(piece));
        const plain = colors[i];
        // Inverse swaps the card with its shape; the lanyard, after them, keeps the colour.
        drawn.push(inverse && i < far.length ? (plain ? color : WHITE) : plain ?? color);
      });
      who += `${id}:${pieces.length};`;
      n += pieces.length;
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
