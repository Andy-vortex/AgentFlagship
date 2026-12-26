// The lamps among the placed furniture shine when the office's lamps are on: their glowing parts once more in plain
// bright colours over the painted ones, and soft round lights around them and on the floor. Two meshes for the whole
// room, drawn with the same two kinds of material as the lamps of the light decor (scene/DecorLayer.tsx), so there is
// no shader program for this. By day nothing is mounted. No React; test/office3d/lampGlow.test.ts.
import * as THREE from 'three';
import { mergeGeometries } from 'three/examples/jsm/utils/BufferGeometryUtils.js';
import { DEFAULT_AZIMUTH, DEFAULT_POLAR } from '../logic/cameraControl.ts';
import { SEASON_MODELS, type MadeModel } from '../logic/furniture.ts';
import { placeMatrix, type PieceView } from './instancing.ts';
import { madeGeometry } from './madeFurniture.ts';
import type { Vec3 } from './accessoryShapes.ts';

interface Light {
  /** Its middle in the piece's own frame, and how far the glow reaches. */
  at: Vec3;
  reach: number;
  color: string;
  /** How far in front of its middle the glow stands: 0 = around the lamp, more = over its front too. */
  before?: number;
}
export interface Shine {
  /** Colours of the parts that shine … */
  tones: readonly string[];
  /** … and what they turn into at the height of a light, `soft` above and below it back to their own. */
  hot: string;
  soft: number;
  lights: readonly Light[];
  /** The pool of light on the floor. */
  floor: { reach: number; color: string };
}

/** Every piece that is a lamp by its name or look. */
export const SHINING: Readonly<Partial<Record<string, Shine>>> = {
  [SEASON_MODELS.pumpkins]: {
    tones: ['#ffd95e', '#ffb03a'], hot: '#fff3b8', soft: 0.09,
    lights: [
      { at: [-0.03, 0.165, -0.04], reach: 0.31, color: '#d9731d', before: 0.26 },
      { at: [0.165, 0.112, -0.09], reach: 0.13, color: '#e0a050', before: 0.05 },
    ],
    floor: { reach: 0.52, color: '#c8701f' },
  },
  [SEASON_MODELS.moonLamp]: {
    tones: ['#ffdf83', '#f2c65f'], hot: '#fff4c9', soft: 0.2,
    lights: [{ at: [0, 0.29, 0], reach: 0.42, color: '#d9b765' }],
    floor: { reach: 0.55, color: '#a98a45' },
  },
  [SEASON_MODELS.lanternStand]: {
    tones: ['#d2352f'], hot: '#ffb45c', soft: 0.1,
    lights: [{ at: [-0.12, 0.7, 0], reach: 0.24, color: '#d9562f' }, { at: [0.12, 0.53, 0], reach: 0.24, color: '#d9562f' }],
    floor: { reach: 0.5, color: '#a8452a' },
  },
};

const FLOOR_Y = 0.014;

const known = new Map<string, { parts: THREE.BufferGeometry; shift: THREE.Matrix4 }>();
/** What shines of a model, and the shift that puts its middle on its place, as modelCache.ts does; made once, never drawn itself. */
function shining(model: MadeModel, shine: Shine): { parts: THREE.BufferGeometry; shift: THREE.Matrix4 } {
  const hit = known.get(model);
  if (hit) return hit;
  const whole = madeGeometry(model);
  whole.computeBoundingBox();
  const box = whole.boundingBox!;
  const middle = box.getCenter(new THREE.Vector3());
  const made = { parts: shiningParts(whole, shine), shift: new THREE.Matrix4().makeTranslation(-middle.x, -box.min.y, -middle.z) };
  known.set(model, made);
  return made;
}

/** The shining triangles, in the model's own frame, coloured as they look when lit; frees `whole`. */
function shiningParts(whole: THREE.BufferGeometry, shine: Shine): THREE.BufferGeometry {
  const g = whole.toNonIndexed();
  whole.dispose();
  const { position, normal, color } = g.attributes;
  const tones = shine.tones.map(t => new THREE.Color(t));
  const hot = new THREE.Color(shine.hot);
  const [at, tint, facing] = [[] as number[], [] as number[], new THREE.Vector3()];
  const c = new THREE.Color();
  for (let i = 0; i < position.count; i += 3) {
    c.fromBufferAttribute(color as THREE.BufferAttribute, i);
    const own = tones.find(t => Math.abs(t.r - c.r) + Math.abs(t.g - c.g) + Math.abs(t.b - c.b) < 0.004);
    if (!own) continue;
    for (let k = i; k < i + 3; k++) {
      const y = position.getY(k);
      const off = Math.min(...shine.lights.map(l => Math.abs(l.at[1] - y))) / shine.soft;
      // A little darker where it turns away, so it stays round.
      const round = 0.86 + 0.14 * Math.max(0, facing.fromBufferAttribute(normal as THREE.BufferAttribute, k).z);
      c.copy(own).lerp(hot, 0.75 * Math.max(0, 1 - off)).multiplyScalar(round);
      at.push(position.getX(k), y, position.getZ(k));
      tint.push(c.r, c.g, c.b);
    }
  }
  g.dispose();
  const out = new THREE.BufferGeometry();
  out.setAttribute('position', new THREE.Float32BufferAttribute(at, 3));
  out.setAttribute('color', new THREE.Float32BufferAttribute(tint, 3));
  return out;
}

/** A square of `reach` to each side in the colour of the light, with the corners of the round picture it is drawn with. */
function round(reach: number, color: string): THREE.BufferGeometry {
  const g = new THREE.PlaneGeometry(reach * 2, reach * 2).toNonIndexed();
  g.deleteAttribute('normal');
  const c = new THREE.Color(color);
  g.setAttribute('color', new THREE.Float32BufferAttribute(Array.from({ length: 6 }, () => [c.r, c.g, c.b]).flat(), 3));
  return g;
}

export interface LampGlow { glow: THREE.BufferGeometry; halo: THREE.BufferGeometry }

/** What shines among `pieces`, in the room; null when none of them is a lamp. The caller owns the two geometries. */
export function lampGlow(pieces: readonly PieceView[]): LampGlow | null {
  const [glow, halo] = [[] as THREE.BufferGeometry[], [] as THREE.BufferGeometry[]];
  // The lights look at the usual view; whoever turns the camera as far as it goes still sees most of them.
  const towards = new THREE.Vector3().setFromSphericalCoords(1, DEFAULT_POLAR, DEFAULT_AZIMUTH);
  const facing = new THREE.Matrix4().lookAt(towards, new THREE.Vector3(), new THREE.Vector3(0, 1, 0));
  for (const p of pieces) {
    const shine = SHINING[p.model];
    if (!shine) continue;
    const place = placeMatrix(p.at.x, p.at.y, p.at.z, (p.at.rotationY * Math.PI) / 180, p.scale);
    const { parts, shift } = shining(p.model as MadeModel, shine);
    glow.push(parts.clone().applyMatrix4(place.clone().multiply(shift)));
    for (const l of shine.lights) {
      const at = new THREE.Vector3(...l.at).applyMatrix4(shift).applyMatrix4(place).addScaledVector(towards, (l.before ?? 0) * p.scale);
      halo.push(round(l.reach * p.scale, l.color).applyMatrix4(facing.clone().setPosition(at)));
    }
    halo.push(round(shine.floor.reach * p.scale, shine.floor.color).rotateX(-Math.PI / 2).translate(p.at.x, p.at.y + FLOOR_Y, p.at.z));
  }
  if (glow.length === 0) return null;
  const merged = [glow, halo].map(list => {
    const g = mergeGeometries(list, false);
    for (const one of list) one.dispose();
    if (!g) throw new Error('office3d: the lamps could not be merged');
    return g;
  });
  return { glow: merged[0], halo: merged[1] };
}
