// Fewer triangles for a character seen from far away: corners of the mesh are pulled onto a neighbour, the ones
// that change the shape least first (quadric error, Garland and Heckbert). Only the index is new; places,
// colours and bone weights of the corners that stay are the model's own, so the same skeleton and the same
// material fit. A corner never moves to another bone or another colour cell, small pieces (eyes, mouth) are
// left alone, and a fold or a hole is never made. What lies wholly under something of the same bone (the skull
// under the hair) goes first: nobody sees it, and it would show through once the hair has fewer corners.
// Pure; test/office3d/simplify.test.ts.
import type { BufferAttribute, BufferGeometry, InterleavedBufferAttribute } from 'three';

type Attribute = BufferAttribute | InterleavedBufferAttribute;

/** Pieces with at most this many triangles stay as they are (eyes, mouth, badges), and no piece gets smaller. */
const SMALL_PIECE = 9;
/** A patch of one colour (a button on a strap) keeps at least this many: it does not vanish from what it is on. */
const SMALL_PATCH = 4;
/** The outline of an open edge counts this much more than a surface. */
const EDGE_WEIGHT = 12;
/** A triangle may not turn further than this (cosine) when a corner moves. */
const MAX_TURN = 0.35;

/** Something this close above a triangle covers it. */
const COVER_REACH = 0.07;

type Quadric = Float64Array;

function addPlane(q: Quadric, a: number, b: number, c: number, d: number, w: number): void {
  q[0] += w * a * a; q[1] += w * a * b; q[2] += w * a * c; q[3] += w * a * d;
  q[4] += w * b * b; q[5] += w * b * c; q[6] += w * b * d;
  q[7] += w * c * c; q[8] += w * c * d; q[9] += w * d * d;
}

function errorAt(q: Quadric, x: number, y: number, z: number): number {
  return q[0] * x * x + 2 * q[1] * x * y + 2 * q[2] * x * z + 2 * q[3] * x
    + q[4] * y * y + 2 * q[5] * y * z + 2 * q[6] * y + q[7] * z * z + 2 * q[8] * z + q[9];
}

/** Colour cell and strongest bone of a corner, as one number: what may not change when it moves. */
function kindOf(uv: Attribute, skinIndex: Attribute | undefined, skinWeight: Attribute | undefined, i: number): number {
  const cell = Math.min(7, Math.floor(uv.getX(i) * 8)) + 8 * Math.min(3, Math.floor(uv.getY(i) * 4));
  if (!skinIndex || !skinWeight) return cell;
  let best = 0;
  for (let k = 1; k < 4; k++) if (skinWeight.getComponent(i, k) > skinWeight.getComponent(i, best)) best = k;
  return cell + 32 * skinIndex.getComponent(i, best);
}

/** Numbers of the triangles that lie wholly under others of the same bone, seen along their own normal. */
export function coveredTriangles(geometry: BufferGeometry): Set<number> {
  const { position, skinIndex, skinWeight } = geometry.attributes as Record<string, Attribute>;
  const index = geometry.index!;
  const bone = (i: number) => {
    if (!skinIndex || !skinWeight) return 0;
    let best = 0;
    for (let k = 1; k < 4; k++) if (skinWeight.getComponent(i, k) > skinWeight.getComponent(i, best)) best = k;
    return skinIndex.getComponent(i, best);
  };
  const all = Array.from({ length: index.count / 3 }, (_, t) => {
    const c = [0, 1, 2].map(k => index.getX(t * 3 + k));
    const [a, b, d] = c.map(i => [position.getX(i), position.getY(i), position.getZ(i)]);
    const [e, f] = [[b[0] - a[0], b[1] - a[1], b[2] - a[2]], [d[0] - a[0], d[1] - a[1], d[2] - a[2]]];
    const n = [e[1] * f[2] - e[2] * f[1], e[2] * f[0] - e[0] * f[2], e[0] * f[1] - e[1] * f[0]];
    const l = Math.hypot(n[0], n[1], n[2]) || 1;
    return { a, b, d, e, f, n: n.map(v => v / l), bone: bone(c[0]) };
  });
  const under = (p: readonly number[], n: readonly number[], self: number) => all.some((t, i) => {
    if (i === self || t.bone !== all[self].bone) return false;
    // From below through its back (Möller and Trumbore).
    if (n[0] * t.n[0] + n[1] * t.n[1] + n[2] * t.n[2] < 0.2) return false;
    const h = [n[1] * t.f[2] - n[2] * t.f[1], n[2] * t.f[0] - n[0] * t.f[2], n[0] * t.f[1] - n[1] * t.f[0]];
    const det = t.e[0] * h[0] + t.e[1] * h[1] + t.e[2] * h[2];
    if (Math.abs(det) < 1e-12) return false;
    const s = [p[0] - t.a[0], p[1] - t.a[1], p[2] - t.a[2]];
    const u = (s[0] * h[0] + s[1] * h[1] + s[2] * h[2]) / det;
    if (u < 0 || u > 1) return false;
    const q = [s[1] * t.e[2] - s[2] * t.e[1], s[2] * t.e[0] - s[0] * t.e[2], s[0] * t.e[1] - s[1] * t.e[0]];
    const v = (n[0] * q[0] + n[1] * q[1] + n[2] * q[2]) / det;
    if (v < 0 || u + v > 1) return false;
    const far = (t.f[0] * q[0] + t.f[1] * q[1] + t.f[2] * q[2]) / det;
    return far > 1e-4 && far < COVER_REACH;
  });
  const out = new Set<number>();
  all.forEach((t, i) => {
    const middle = [0, 1, 2].map(k => (t.a[k] + t.b[k] + t.d[k]) / 3);
    const corners = [t.a, t.b, t.d].map(c => c.map((v, k) => v + (middle[k] - v) * 0.08));
    // A large face can have a beard, a fringe and an eye patch just over its corners: look between them too.
    const between = corners.flatMap((c, k) => [0.25, 0.5, 0.75].map(at => c.map((v, axis) => v + (corners[(k + 1) % 3][axis] - v) * at)));
    const points = [middle, ...corners, ...between, ...between.map(p => p.map((v, axis) => (v + middle[axis]) / 2))];
    if (points.every(p => under(p, t.n, i))) out.add(i);
  });
  return out;
}

/**
 * An index for `geometry` with about `keep` (0..1) of its triangles; more when the shape does not allow it.
 * The geometry needs an index, positions, normals and uvs, and is not changed. `mostError`: no corner moves when that
 * costs more than this (area times squared distance), the line where two colours meet counts as an edge, and
 * nothing is taken for covered, so the thing looks the same whatever `keep` says.
 */
export function simplifiedIndex(geometry: BufferGeometry, keep: number, mostError = Infinity): Uint16Array {
  const { position, normal, uv, skinIndex, skinWeight } = geometry.attributes as Record<string, Attribute>;
  const index = geometry.index!;
  // Corners at the same place are one point; `corner` keeps which of them (normal, colour) a triangle uses.
  const pointAt = new Map<string, number>();
  const point = new Int32Array(position.count);
  const at: number[][] = [];
  const cornersOf: number[][] = [];
  for (let i = 0; i < position.count; i++) {
    const p = [position.getX(i), position.getY(i), position.getZ(i)];
    const key = p.map(v => v.toFixed(4)).join();
    let id = pointAt.get(key);
    if (id === undefined) {
      id = at.length;
      pointAt.set(key, id);
      at.push(p);
      cornersOf.push([]);
    }
    point[i] = id;
    cornersOf[id].push(i);
  }
  const kind = Int32Array.from({ length: position.count }, (_, i) => kindOf(uv, skinIndex, skinWeight, i));

  const triangles: number[][] = [];
  const around: Set<number>[] = at.map(() => new Set());
  const covered = mostError === Infinity ? coveredTriangles(geometry) : new Set<number>();
  for (let t = 0; t < index.count; t += 3) {
    if (covered.has(t / 3)) continue;
    const corners = [index.getX(t), index.getX(t + 1), index.getX(t + 2)];
    const [a, b, c] = corners.map(i => point[i]);
    if (a === b || b === c || a === c) continue;
    for (const p of [a, b, c]) around[p].add(triangles.length);
    triangles.push(corners);
  }

  const normalOf = (a: readonly number[], b: readonly number[], c: readonly number[]) => {
    const [ux, uy, uz, vx, vy, vz] = [b[0] - a[0], b[1] - a[1], b[2] - a[2], c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    const n = [uy * vz - uz * vy, uz * vx - ux * vz, ux * vy - uy * vx];
    const l = Math.hypot(n[0], n[1], n[2]);
    return l > 1e-12 ? [n[0] / l, n[1] / l, n[2] / l, l / 2] : [0, 0, 0, 0];
  };

  // The error of a point: distance to the planes of its triangles, and to its open edges.
  const quadrics = at.map(() => new Float64Array(10));
  const edges = new Map<string, number>();
  const edgeKey = (a: number, b: number) => (a < b ? `${a},${b}` : `${b},${a}`);
  /** The colour next to an edge; null once two different ones meet there. */
  const beside = new Map<string, number | null>();
  for (const corners of triangles) {
    const p = corners.map(i => point[i]);
    const [nx, ny, nz, area] = normalOf(at[p[0]], at[p[1]], at[p[2]]);
    const d = -(nx * at[p[0]][0] + ny * at[p[0]][1] + nz * at[p[0]][2]);
    for (const q of p) addPlane(quadrics[q], nx, ny, nz, d, area);
    for (let k = 0; k < 3; k++) {
      const key = edgeKey(p[k], p[(k + 1) % 3]);
      edges.set(key, (edges.get(key) ?? 0) + 1);
      beside.set(key, beside.has(key) && beside.get(key) !== kind[corners[0]] ? null : kind[corners[0]]);
    }
  }
  for (const corners of triangles) {
    const p = corners.map(i => point[i]);
    const [nx, ny, nz] = normalOf(at[p[0]], at[p[1]], at[p[2]]);
    for (let k = 0; k < 3; k++) {
      const [a, b] = [p[k], p[(k + 1) % 3]];
      if (edges.get(edgeKey(a, b)) !== 1 && (mostError === Infinity || beside.get(edgeKey(a, b)) !== null)) continue;
      const e = [at[b][0] - at[a][0], at[b][1] - at[a][1], at[b][2] - at[a][2]];
      const m = [e[1] * nz - e[2] * ny, e[2] * nx - e[0] * nz, e[0] * ny - e[1] * nx];
      const l = Math.hypot(m[0], m[1], m[2]) || 1;
      const [mx, my, mz] = m.map(v => v / l);
      const d = -(mx * at[a][0] + my * at[a][1] + mz * at[a][2]);
      for (const q of [a, b]) addPlane(quadrics[q], mx, my, mz, d, EDGE_WEIGHT * l * l);
    }
  }

  // Points of small pieces do not move.
  const parent = at.map((_, i) => i);
  const find = (i: number): number => {
    while (parent[i] !== i) i = parent[i] = parent[parent[i]];
    return i;
  };
  for (const [a, b, c] of triangles) {
    parent[find(point[a])] = find(point[b]);
    parent[find(point[b])] = find(point[c]);
  }
  const size = new Map<number, number>();
  for (const [a] of triangles) size.set(find(point[a]), (size.get(find(point[a])) ?? 0) + 1);
  const fixed = at.map((_, i) => (size.get(find(i)) ?? 0) <= SMALL_PIECE);
  // The same for a small patch of one colour in a larger piece (a lens in its frame).
  const patch = new Map<number, number[]>();
  const inPatch = kind.map((_, i) => i);
  const root = (i: number): number => {
    while (inPatch[i] !== i) i = inPatch[i] = inPatch[inPatch[i]];
    return i;
  };
  for (const list of cornersOf) for (const c of list) for (const d of list) if (kind[c] === kind[d]) inPatch[root(c)] = root(d);
  for (const [a, b, c] of triangles) {
    inPatch[root(a)] = root(b);
    inPatch[root(b)] = root(c);
  }
  for (const corners of triangles) patch.set(root(corners[0]), [...(patch.get(root(corners[0])) ?? []), ...corners]);
  for (const corners of patch.values()) if (corners.length / 3 <= SMALL_PIECE) for (const c of corners) fixed[point[c]] = true;

  const patchLeft = new Map([...patch].map(([k, corners]) => [k, corners.length / 3]));

  const known: Array<Set<number> | null> = at.map(() => null);
  const neighbours = (p: number): Set<number> => {
    const hit = known[p];
    if (hit) return hit;
    const out = new Set<number>();
    for (const t of around[p]) for (const c of triangles[t]) if (point[c] !== p) out.add(point[c]);
    known[p] = out;
    return out;
  };

  /** The cheapest move of every point. */
  const best: Array<{ to: number; cost: number } | null> = at.map(() => null);
  /** What moving point `u` onto its neighbour `v` costs; null when it may not. */
  const cost = (u: number, v: number): number | null => {
    // Cheap things first: it cannot become the best move of `u` when it costs more than the one found.
    const [x, y, z] = at[v];
    const error = errorAt(quadrics[u], x, y, z) + 1e-9 * Math.hypot(x - at[u][0], y - at[u][1], z - at[u][2]);
    if (best[u] && error >= best[u]!.cost) return null;
    const nv = neighbours(v);
    let common = 0;
    for (const n of neighbours(u)) if (nv.has(n)) common++;
    let gone = 0;
    const taken = new Map<number, number>();
    for (const t of around[u]) {
      const corners = triangles[t];
      const p = corners.map(c => point[c]);
      if (p.includes(v)) {
        gone++;
        taken.set(root(corners[0]), (taken.get(root(corners[0])) ?? 0) + 1);
        continue;
      }
      const mine = corners[p.indexOf(u)];
      if (!cornersOf[v].some(c => kind[c] === kind[mine])) return null;
      const before = normalOf(at[p[0]], at[p[1]], at[p[2]]);
      const moved = p.map(q => at[q === u ? v : q]);
      const after = normalOf(moved[0], moved[1], moved[2]);
      if (after[3] < 1e-9 || before[0] * after[0] + before[1] * after[1] + before[2] * after[2] < MAX_TURN) return null;
    }
    // Points next to both that are not in a triangle with both: the surface would be pinched together.
    if (common !== gone || size.get(find(u))! - gone < SMALL_PIECE) return null;
    for (const [k, n] of taken) if (patchLeft.get(k)! - n < SMALL_PATCH) return null;
    return error;
  };

  const update = (u: number) => {
    best[u] = null;
    if (fixed[u] || around[u].size === 0) return;
    for (const v of neighbours(u)) {
      const c = cost(u, v);
      if (c !== null && (best[u] === null || c < best[u]!.cost)) best[u] = { to: v, cost: c };
    }
  };
  for (let u = 0; u < at.length; u++) update(u);

  let left = triangles.length;
  const target = Math.round((index.count / 3) * keep);
  while (left > target) {
    let u = -1;
    for (let i = 0; i < best.length; i++) if (best[i] && (u < 0 || best[i]!.cost < best[u]!.cost)) u = i;
    if (u < 0 || best[u]!.cost > mostError) break;
    const v = best[u]!.to;
    const touched = neighbours(u);
    const piece = find(u);
    for (const t of [...around[u]]) {
      const corners = triangles[t];
      const p = corners.map(c => point[c]);
      if (p.includes(v)) {
        for (const q of p) around[q].delete(t);
        left--;
        size.set(piece, size.get(piece)! - 1);
        patchLeft.set(root(corners[0]), patchLeft.get(root(corners[0]))! - 1);
        continue;
      }
      // Of the corners at the new place with the same colour and bone, the one whose light fits best.
      const [nx, ny, nz] = normalOf(...(p.map(q => at[q === u ? v : q]) as [number[], number[], number[]]));
      const k = p.indexOf(u);
      let pick = -1;
      let light = -Infinity;
      for (const c of cornersOf[v]) {
        if (kind[c] !== kind[corners[k]]) continue;
        const l = nx * normal.getX(c) + ny * normal.getY(c) + nz * normal.getZ(c);
        if (l > light) [pick, light] = [c, l];
      }
      corners[k] = pick;
      around[v].add(t);
    }
    around[u].clear();
    for (const p of [u, v, ...touched]) known[p] = null;
    best[u] = null;
    for (let i = 0; i < 10; i++) quadrics[v][i] += quadrics[u][i];
    const again = new Set(touched);
    for (const n of neighbours(v)) for (const m of neighbours(n)) again.add(m);
    for (const p of again) update(p);
  }

  const alive = new Set<number>();
  for (const s of around) for (const t of s) alive.add(t);
  return Uint16Array.from([...alive].sort((a, b) => a - b).flatMap(t => triangles[t]));
}
