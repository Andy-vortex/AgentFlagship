// A flat drawing laid onto a round thing (block SW-E): a carved face on a pumpkin, eyes on a hat, a crater on the moon.
// The drawing is cut along the faces of what it lies on and lies a hair in front of them, so from no side does it float
// beside the thing or sink into it. Pure; test/office3d/laidOn.test.ts.
import * as THREE from 'three';
import { part, type Part, type Vec3 } from './accessoryShapes.ts';

/** How far in front of the surface a drawing lies, back the way it was pushed (room units): enough for the depth buffer, too little to see. */
export const LIFT = 0.002;
/** Faces turned further away than this (cosine to the way the drawing is pushed) are not drawn on. */
const FACING = 0.08;

export type Point = readonly [number, number];
/** A flat drawing in the xy plane, seen from +z: convex pieces, counter-clockwise, side by side. */
export type Drawing = ReadonlyArray<readonly Point[]>;

const side = (a: Point, b: Point, p: Point) => (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
const convex = (p: readonly Point[]) => p.every((a, i) => side(a, p[(i + 1) % p.length], p[(i + 2) % p.length]) > -1e-12);

export function discDrawing(radius: number, sides: number): Drawing {
  return [Array.from({ length: sides }, (_, i) => [Math.cos((i / sides) * Math.PI * 2) * radius, Math.sin((i / sides) * Math.PI * 2) * radius] as const)];
}

/** A rectangle around the middle, turned by `turn`. */
export function tileDrawing(width: number, height: number, turn = 0): Drawing {
  const [c, s] = [Math.cos(turn), Math.sin(turn)];
  return [([[-1, -1], [1, -1], [1, 1], [-1, 1]] as const).map(([i, j]) => [(i * width * c - j * height * s) / 2, (i * width * s + j * height * c) / 2] as const)];
}

/** Any outline, as few convex pieces: its triangles, joined again wherever two of them make a convex piece. */
export function shapeDrawing(outline: readonly Point[]): Drawing {
  const at = outline.map(([x, y]) => new THREE.Vector2(x, y));
  if (THREE.ShapeUtils.area(at) < 0) at.reverse();
  const pieces = THREE.ShapeUtils.triangulateShape(at, []).map(t => t.map(i => [at[i].x, at[i].y] as const));
  for (let i = 0; i < pieces.length; i++) for (let k = i + 1; k < pieces.length; k++) {
    const joined = join(pieces[i], pieces[k]);
    if (!joined) continue;
    pieces[i] = joined;
    pieces.splice(k, 1);
    k = i;
  }
  return pieces;
}

function join(p: readonly Point[], q: readonly Point[]): Array<readonly [number, number]> | null {
  const same = (a: Point, b: Point) => a[0] === b[0] && a[1] === b[1];
  for (let i = 0; i < p.length; i++) for (let k = 0; k < q.length; k++) {
    if (!same(p[i], q[(k + 1) % q.length]) || !same(p[(i + 1) % p.length], q[k])) continue;
    const out = [...p.slice(0, i + 1), ...Array.from({ length: q.length - 2 }, (_, n) => q[(k + 2 + n) % q.length]), ...p.slice(i + 1)];
    if (convex(out)) return out;
  }
  return null;
}

/** What of the convex `shape` lies inside the triangle `by` (both counter-clockwise). */
function cut(shape: readonly Point[], by: readonly Point[]): Point[] {
  let out = [...shape];
  for (let k = 0; k < 3 && out.length > 0; k++) {
    const [a, b] = [by[k], by[(k + 1) % 3]];
    const from = out;
    out = [];
    from.forEach((p, i) => {
      const q = from[(i + 1) % from.length];
      const [dp, dq] = [side(a, b, p), side(a, b, q)];
      if (dp >= 0) out.push(p);
      if ((dp > 0 && dq < 0) || (dp < 0 && dq > 0)) out.push([p[0] + ((q[0] - p[0]) * dp) / (dp - dq), p[1] + ((q[1] - p[1]) * dp) / (dp - dq)]);
    });
  }
  return out;
}

/**
 * `drawing` moved to `at` and turned like any part, then pushed along its own -z onto `surface`, one round part. What
 * reaches past the edge of the part is cut off. `layer` 2 lies on a drawing of layer 1.
 */
export function laidOn(surface: Part, drawing: Drawing, color: string, at: Vec3, rotation: Vec3 = [0, 0, 0], layer = 1): Part {
  const frame = new THREE.Matrix4().compose(new THREE.Vector3(...at), new THREE.Quaternion().setFromEuler(new THREE.Euler(...rotation)), new THREE.Vector3(1, 1, 1));
  const under = surface.clone().applyMatrix4(frame.clone().invert());
  const ground = under.getAttribute('position');
  const out: number[] = [];
  const [a, b, c] = [new THREE.Vector3(), new THREE.Vector3(), new THREE.Vector3()];
  for (let i = 0; i < ground.count; i += 3) {
    [a, b, c].forEach((v, k) => v.fromBufferAttribute(ground, i + k));
    const n = b.clone().sub(a).cross(c.clone().sub(a));
    if (n.length() < 1e-10 || n.normalize().z < FACING) continue;
    const by: Point[] = [a, b, c].map(v => [v.x, v.y] as const);
    // All faces lift the same way, so pieces that meet at an edge still do.
    const lay = ([x, y]: Point) => [x, y, a.z - (n.x * (x - a.x) + n.y * (y - a.y)) / n.z + LIFT * layer];
    for (const shape of drawing) {
      const piece = cut(shape, by);
      for (let k = 1; k + 1 < piece.length; k++) {
        if (side(piece[0], piece[k], piece[k + 1]) > 1e-7) out.push(...lay(piece[0]), ...lay(piece[k]), ...lay(piece[k + 1]));
      }
    }
  }
  under.dispose();
  const g = new THREE.BufferGeometry();
  g.setAttribute('position', new THREE.Float32BufferAttribute(out, 3));
  g.applyMatrix4(frame);
  g.computeVertexNormals();
  return part(g, color);
}
