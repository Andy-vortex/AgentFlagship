// The camera always looks down into the room (ORBIT_LIMITS in logic/cameraControl.ts: at least 25° below the horizon,
// and half the 30° picture on top of that is still 10° down), so a face that points straight down is never in the
// picture, wherever the camera goes. The light looks at the far side of things, though (three draws the back of a
// surface into the shadow map), so there these faces are needed. They stand at the end of the index: the picture
// draws the list without them, the shadow map all of it. Nothing looks different and no shadow changes; a full
// office draws some 2,800 triangles fewer, and 1,600 fewer again without what is inside the furniture. Pure but for the mesh hooks; test/office3d/unseen.test.ts.
import * as THREE from 'three';

/** A face whose normal is less than this many degrees from straight down cannot turn towards any ray of the picture. */
export const DOWN_DEG = 9;
const DOWN = -Math.cos((DOWN_DEG * Math.PI) / 180);

/** The triangles of `geometry` a picture draws (its draw range), and those left to the shadow behind them, as corners. */
function lists(geometry: THREE.BufferGeometry): { seen: number[]; unseen: number[] } {
  const from = geometry.index;
  const total = from ? from.count : geometry.getAttribute('position').count;
  const all = Array.from({ length: total }, (_, i) => (from ? from.getX(i) : i));
  const drawn = Math.min(total, geometry.drawRange.count);
  return { seen: all.slice(0, drawn), unseen: all.slice(drawn) };
}

/** Leaves those of the drawn triangles for which `hidden` says so to the shadow; how many are left out in all. */
function leaveOut(geometry: THREE.BufferGeometry, hidden: (corners: readonly number[]) => boolean): number {
  const { seen, unseen } = lists(geometry);
  const kept: number[] = [];
  const out: number[] = [];
  for (let i = 0; i + 2 < seen.length; i += 3) {
    const corners = [seen[i], seen[i + 1], seen[i + 2]];
    (hidden(corners) ? out : kept).push(...corners);
  }
  if (out.length > 0) {
    geometry.setIndex([...kept, ...out, ...unseen]);
    geometry.setDrawRange(0, kept.length);
  }
  return (out.length + unseen.length) / 3;
}

/** Sorts the index of `geometry` (one it owns, upright in the room) and draws only what can be seen; the count left out. */
export function hideDownFaces(geometry: THREE.BufferGeometry): number {
  const position = geometry.getAttribute('position');
  const [a, b, c] = [new THREE.Vector3(), new THREE.Vector3(), new THREE.Vector3()];
  return leaveOut(geometry, corners => {
    a.fromBufferAttribute(position, corners[0]);
    b.fromBufferAttribute(position, corners[1]).sub(a);
    c.fromBufferAttribute(position, corners[2]).sub(a);
    return b.cross(c).normalize().y < DOWN;
  });
}

const DEG = Math.PI / 180;
/** Ways to the camera, from flatter than any ray of the picture to straight up, all around. */
const TO_CAMERA: ReadonlyArray<readonly [number, number, number]> = [DOWN_DEG, 14, 20, 28, 38, 50, 64, 80, 90].flatMap(up =>
  Array.from({ length: up === 90 ? 1 : 24 }, (_, i) => [
    Math.cos(up * DEG) * Math.cos(i * 15 * DEG), Math.sin(up * DEG), Math.cos(up * DEG) * Math.sin(i * 15 * DEG),
  ] as const));
/** Where on a triangle it is looked at (weights of its corners): a net over all of it, the outermost points just inside. */
const LOOKED_AT = Array.from({ length: 5 }, (_, i) => Array.from({ length: 5 - i }, (_, k) => [i, k, 4 - i - k].map(v => (v + 0.03) / 4.09))).flat();

/**
 * The same for what lies inside a closed model: the back of a drawer front, the ends of legs under a top, the walls of a
 * fridge behind its door. A triangle is left out when from no point of it a way to the camera is free of the model's
 * own faces. For solid models only (nothing see-through), with outward faces; some milliseconds for a model.
 */
export function hideInsideFaces(geometry: THREE.BufferGeometry): number {
  const position = geometry.getAttribute('position');
  const { seen } = lists(geometry);
  // Corner, two edges and normal of every drawn triangle.
  const faces = Array.from({ length: seen.length / 3 }, (_, t) => {
    const [a, b, c] = [0, 1, 2].map(k => new THREE.Vector3().fromBufferAttribute(position, seen[t * 3 + k]));
    b.sub(a);
    c.sub(a);
    return { a, b, c, n: b.clone().cross(c).normalize() };
  });
  /** Whether `face` covers what is at `p` for a camera along `d` (Moller and Trumbore, front faces only). */
  const covers = ({ a, b, c }: (typeof faces)[number], p: THREE.Vector3, d: readonly [number, number, number]) => {
    const [px, py, pz] = [d[1] * c.z - d[2] * c.y, d[2] * c.x - d[0] * c.z, d[0] * c.y - d[1] * c.x];
    const det = b.x * px + b.y * py + b.z * pz;
    if (det > -1e-12) return false;
    const [sx, sy, sz] = [p.x - a.x, p.y - a.y, p.z - a.z];
    const u = (sx * px + sy * py + sz * pz) / det;
    if (u < 0 || u > 1) return false;
    const [qx, qy, qz] = [sy * b.z - sz * b.y, sz * b.x - sx * b.z, sx * b.y - sy * b.x];
    const v = (d[0] * qx + d[1] * qy + d[2] * qz) / det;
    return v >= 0 && u + v <= 1 && (c.x * qx + c.y * qy + c.z * qz) / det > 1e-6;
  };
  let t = -1;
  /** The faces, those that covered something lately first: neighbouring ways are mostly covered by the same one. */
  const order = faces.map((_, i) => i);
  const p = new THREE.Vector3();
  return leaveOut(geometry, () => {
    const face = faces[++t];
    const { a, b, c, n } = face;
    return LOOKED_AT.every(([, v, w]) => {
      p.copy(a).addScaledVector(b, v).addScaledVector(c, w).addScaledVector(n, 1e-5);
      return TO_CAMERA.every(d => {
        if (d[0] * n.x + d[1] * n.y + d[2] * n.z <= 0) return true;
        for (let k = 0; k < order.length; k++) {
          const by = order[k];
          if (by === t || !covers(faces[by], p, d)) continue;
          order.copyWithin(1, 0, k);
          order[0] = by;
          return true;
        }
        return false;
      });
    });
  });
}

/** Several geometries were merged into `merged`, one after the other: what each left out is left out of it too. */
export function mergeUnseen(merged: THREE.BufferGeometry, parts: readonly THREE.BufferGeometry[]): void {
  const seen: number[] = [];
  const unseen: number[] = [];
  let first = 0;
  for (const part of parts) {
    const l = lists(part);
    for (const i of l.seen) seen.push(first + i);
    for (const i of l.unseen) unseen.push(first + i);
    first += part.getAttribute('position').count;
  }
  if (unseen.length === 0) return;
  merged.setIndex(seen.concat(unseen));
  merged.setDrawRange(0, seen.length);
}

/** The shadow of `mesh` is that of its whole geometry (after the functions above). */
export function wholeShadow(mesh: THREE.Mesh): void {
  const { count } = mesh.geometry.drawRange;
  if (count === Infinity) return;
  mesh.onBeforeShadow = (_renderer, _object, _camera, _shadowCamera, geometry) => geometry.setDrawRange(0, Infinity);
  mesh.onAfterShadow = (_renderer, _object, _camera, _shadowCamera, geometry) => geometry.setDrawRange(0, count);
}
