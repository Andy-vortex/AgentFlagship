// What of a character's own model is taken away while something is worn or held: under a hat the hair above
// its rim, the bun, the pigtails, the hair band and the police cap; under a hair band or headphones the band
// and the cap only; behind glasses the glasses the model is born with; behind a face mask the beard; for a cup
// in the right hand the crutch on that arm (the other one stays). The heads of all characters are one skull
// with separate pieces on it, so a piece is recognised by where it is. scene/dress.ts applies this to a copy;
// the model's own geometry is never touched. Covered by test/office3d/accessories.test.ts on the real models.
import type { BufferAttribute, InterleavedBufferAttribute } from 'three';

type Attribute = BufferAttribute | InterleavedBufferAttribute;

/** What a wearable covers. */
export interface HeadCover {
  /** A hat over the whole top of the head. */
  hat?: boolean;
  /** A band, headphones or something small standing on the hair. */
  band?: boolean;
  eyes?: boolean;
  mouth?: boolean;
}

/** Middle of the skull at bind pose, in the character's own units (feet at 0); the origin of the head frame. */
export const SKULL_Y = 0.507;
/** Hair (and the scalp) entirely above this is inside any hat. */
const HAT_LINE = 0.59;
/** What is left above the rim of a hat is tucked into this box, clear of the thinnest hat. */
const RIM = 0.548;
const TUCKED = { x: 0.122, y: 0.6, z: 0.122 };
/** Just under the rim, long hair lies against the skull instead of standing out from under the hat. */
const UNDER_RIM = { from: 0.5, out: 0.172 };

/** Tucks the hair that reaches up into a hat, in place. Only for a copy of the model's positions. */
export function tuckHair(position: Attribute): void {
  const within = (v: number, limit: number) => Math.max(-limit, Math.min(limit, v));
  for (let i = 0; i < position.count; i++) {
    const y = position.getY(i);
    if (y > RIM) position.setXYZ(i, within(position.getX(i), TUCKED.x), Math.min(y, TUCKED.y), within(position.getZ(i), TUCKED.z));
    else if (y > UNDER_RIM.from) position.setXYZ(i, within(position.getX(i), UNDER_RIM.out), y, within(position.getZ(i), UNDER_RIM.out));
  }
}

interface Piece { min: [number, number, number]; max: [number, number, number]; col: number; row: number }

function hidden(piece: Piece, cover: HeadCover): boolean {
  const { min, max, col, row } = piece;
  const middle = Math.abs(min[0] + max[0]) < 0.04;
  const half = (max[0] - min[0]) / 2;
  // Everything that starts above the eyes and is not the hair itself: bun, pigtails, hair band, police cap.
  const onTop = min[1] > 0.5;
  if (cover.hat && onTop) return true;
  // Hair band, cap and helmet go from side to side; the only small things this high up are the cap's badge, the
  // ridge of the helmet and the aerial of the robot.
  if (cover.band && onTop && middle && (half > 0.15 || min[1] > 0.65 || (half < 0.06 && max[1] > 0.75))) return true;
  // Built-in glasses: flat pieces around the eyes in the two cells the eyes and the hair never use, or an eye patch
  // with its band: in the colour of the eyes, but standing out from the face.
  if (cover.eyes && row === 3 && (col === 2 || col === 7 || (col === 3 && max[2] > 0.165)) && min[1] > 0.43 && max[1] < 0.6 && max[2] > 0.16) return true;
  // Beard and moustache: in front of the face, below the eyes, sticking out of it or reaching below the chin.
  if (cover.mouth && max[1] < 0.46 && middle && (max[2] > 0.17 || min[1] < 0.3)) return true;
  return false;
}

interface ModelAttributes { position: Attribute; uv: Attribute; index: Attribute | null }

/**
 * The triangles of a mesh that stay, as a new index; null when all of them do. A piece is made of triangles
 * joined by shared corners (vertices at the same place with the same colour are one corner). Positions must
 * be the character's bind pose (they are, in the files).
 */
function keepTriangles({ position, uv, index }: ModelAttributes, drop: (piece: Piece, corners: readonly number[]) => boolean): Uint16Array | null {
  if (!index) return null;
  const parent = Array.from({ length: position.count }, (_, i) => i);
  const find = (i: number): number => {
    while (parent[i] !== i) i = parent[i] = parent[parent[i]];
    return i;
  };
  const cell = (i: number) => [Math.min(7, Math.floor(uv.getX(i) * 8)), Math.min(3, Math.floor(uv.getY(i) * 4))];
  const at = new Map<string, number>();
  for (let i = 0; i < position.count; i++) {
    const key = [...cell(i), position.getX(i).toFixed(4), position.getY(i).toFixed(4), position.getZ(i).toFixed(4)].join();
    const same = at.get(key);
    if (same === undefined) at.set(key, i);
    else parent[find(i)] = find(same);
  }
  for (let t = 0; t < index.count; t += 3) {
    parent[find(index.getX(t))] = find(index.getX(t + 1));
    parent[find(index.getX(t + 1))] = find(index.getX(t + 2));
  }
  const pieces = new Map<number, Piece>();
  for (let t = 0; t < index.count; t++) {
    const i = index.getX(t);
    const p = [position.getX(i), position.getY(i), position.getZ(i)] as const;
    let piece = pieces.get(find(i));
    if (!piece) {
      const [col, row] = cell(i);
      pieces.set(find(i), (piece = { min: [...p], max: [...p], col, row }));
    }
    for (let k = 0; k < 3; k++) {
      piece.min[k] = Math.min(piece.min[k], p[k]);
      piece.max[k] = Math.max(piece.max[k], p[k]);
    }
  }
  const out: number[] = [];
  for (let t = 0; t < index.count; t += 3) {
    const corners = [index.getX(t), index.getX(t + 1), index.getX(t + 2)];
    if (!drop(pieces.get(find(corners[0]))!, corners)) out.push(...corners);
  }
  return out.length === index.count ? null : Uint16Array.from(out);
}

/** The triangles of a head mesh that stay visible under `cover`; null when nothing is hidden. */
export function visibleHeadIndex(attrs: ModelAttributes, cover: HeadCover): Uint16Array | null {
  if (!(cover.hat || cover.band || cover.eyes || cover.mouth)) return null;
  return keepTriangles(attrs, (piece, corners) => hidden(piece, cover) || (!!cover.hat && corners.every(i => attrs.position.getY(i) > HAT_LINE)));
}

/**
 * The triangles of a body mesh without the crutch on the right arm (its shaft, grip, cuff and foot are four
 * pieces in two cells no hand or sleeve of that arm uses); null for a model that has none.
 */
export function freeRightHandIndex(attrs: ModelAttributes, model: string): Uint16Array | null {
  if (!model.endsWith('character-female-a.glb')) return null;
  return keepTriangles(attrs, ({ max, col, row }) => max[0] < -0.24 && ((col === 0 && row === 1) || (col === 2 && row === 3)));
}

/** A body mesh without either of the crutches a model is born with: its owner uses another aid. Null when it has none. */
export function withoutOwnCrutches(attrs: ModelAttributes, model: string): Uint16Array | null {
  if (!model.endsWith('character-female-a.glb')) return null;
  return keepTriangles(attrs, ({ min, max, col, row }) => (max[0] < -0.24 || min[0] > 0.24) && ((col === 0 && row === 1) || (col === 2 && row === 3)));
}
