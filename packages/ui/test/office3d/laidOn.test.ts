// scene/laidOn.ts, and that nothing flat on a seasonal thing floats beside the round part it belongs to.
import assert from 'node:assert/strict';
import test from 'node:test';
import * as THREE from 'three';
import { SEASON_MODELS } from '../../src/office3d/logic/furniture.ts';
import { SEASON_FACEWEAR, SEASON_HANDHELD, SEASON_HEADWEAR, SEASON_ORNAMENTS } from '../../src/office3d/logic/seasonLooks.ts';
import { part, ridged, type Part } from '../../src/office3d/scene/accessoryShapes.ts';
import { LIFT, discDrawing, laidOn, shapeDrawing, tileDrawing, type Drawing } from '../../src/office3d/scene/laidOn.ts';
import { seasonFurnitureParts } from '../../src/office3d/scene/seasonFurniture.ts';
import { seasonHandParts, seasonOrnamentParts, seasonWearableParts } from '../../src/office3d/scene/seasonShapes.ts';

const INK = '#123456';
const triangles = (p: Part): THREE.Triangle[] => {
  const at = p.getAttribute('position');
  return Array.from({ length: at.count / 3 }, (_, i) =>
    new THREE.Triangle(...([0, 1, 2].map(k => new THREE.Vector3().fromBufferAttribute(at, i * 3 + k)) as [THREE.Vector3, THREE.Vector3, THREE.Vector3])))
    .filter(t => t.getArea() > 1e-10);
};
const isFlat = (ts: readonly THREE.Triangle[]) => {
  const n = ts[0].getNormal(new THREE.Vector3());
  return ts.every(t => [t.a, t.b, t.c].every(v => Math.abs(n.dot(v) - n.dot(ts[0].a)) < 1e-4));
};
/** How far the corners and middles of `on` are from the nearest of `from`: the nearest and the furthest of them. */
function gaps(on: readonly THREE.Triangle[], from: readonly THREE.Triangle[]): [number, number] {
  const near = new THREE.Vector3();
  const all = on.flatMap(t => [t.a, t.b, t.c, t.getMidpoint(new THREE.Vector3())]).map(v => Math.min(...from.map(f => f.closestPointToPoint(v, near).distanceTo(v))));
  return [Math.min(...all), Math.max(...all)];
}
const areaOf = (d: Drawing) => d.reduce((sum, p) => sum + Math.abs(THREE.ShapeUtils.area(p.map(([x, y]) => new THREE.Vector2(x, y)))), 0);
const hex = (p: Part) => '#' + new THREE.Color().fromBufferAttribute(p.getAttribute('color'), 0).getHexString();

test('an outline becomes few convex pieces of the same area', () => {
  const mouth = [[-0.62, 0.12], [-0.3, 0.24], [-0.06, 0.27], [0.32, 0.24], [0.62, 0.12], [0.36, 0.46], [0.06, 0.42], [-0.08, 0.42], [-0.36, 0.46]] as const;
  for (const outline of [mouth, [...mouth].reverse()]) {
    const pieces = shapeDrawing(outline);
    assert.ok(pieces.length < outline.length - 2, `${pieces.length} pieces`);
    assert.ok(Math.abs(areaOf(pieces) - Math.abs(THREE.ShapeUtils.area(outline.map(([x, y]) => new THREE.Vector2(x, y))))) < 1e-9);
  }
  assert.deepEqual([discDrawing(1, 7).length, tileDrawing(1, 2, 0.4).length], [1, 1]);
  assert.ok(Math.abs(areaOf(tileDrawing(1, 2, 0.4)) - 2) < 1e-9);
});

test('a drawing on a ball is all there, a hair in front of it everywhere, seen from outside, and cut off at its edge', () => {
  const ball = part(new THREE.SphereGeometry(0.2, 14, 7), '#ee8a30', [0.3, 0.2, -0.1]);
  const drawn = laidOn(ball, discDrawing(0.08, 9), INK, [0.3, 0.25, 0.4], [-0.3, 0, 0]);
  const ts = triangles(drawn);
  const [low, high] = gaps(ts, triangles(ball));
  assert.ok(low > LIFT * 0.3 && high <= LIFT + 1e-6, `${low} .. ${high}`);
  // Seen the way it was pushed it has the outline it was given.
  const way = new THREE.Vector3(0, 0, 1).applyEuler(new THREE.Euler(-0.3, 0, 0));
  const seen = ts.reduce((sum, t) => sum + t.getArea() * t.getNormal(new THREE.Vector3()).dot(way), 0);
  assert.ok(Math.abs(seen - areaOf(discDrawing(0.08, 9))) < 1e-5, `${seen}`);
  const second = laidOn(ball, discDrawing(0.04, 6), INK, [0.3, 0.25, 0.4], [-0.3, 0, 0], 2);
  assert.ok(gaps(triangles(second), triangles(drawn))[0] > LIFT * 0.3, 'the second layer lies on the first');
  const past = new THREE.Box3().setFromBufferAttribute(laidOn(ball, discDrawing(0.5, 12), INK, [0.3, 0.2, 0.4]).getAttribute('position') as THREE.BufferAttribute);
  assert.ok(past.max.x < 0.3 + 0.2 + 0.01 && past.max.y < 0.2 + 0.2 + 0.01);
});

test('a ribbed ball of any number of ribs is closed: every edge has a face on both sides', () => {
  for (const around of [12, 14]) {
    const edges = new Map<string, number>();
    const key = (v: THREE.Vector3) => v.toArray().map(x => Math.round(x * 1e4)).join();
    for (const t of triangles(part(ridged(new THREE.SphereGeometry(1, around, 7), around, 0.87), INK))) {
      for (const [a, b] of [[t.a, t.b], [t.b, t.c], [t.c, t.a]] as const) {
        const way = key(a) < key(b) ? 1 : -1;
        const edge = [key(a), key(b)].sort().join('|');
        edges.set(edge, (edges.get(edge) ?? 0) + way);
      }
    }
    assert.deepEqual([...edges.values()].filter(n => n !== 0), [], `${around} ribs`);
  }
});

test('the carved face lies on the big pumpkin and is in the picture both from the front and from the usual view', () => {
  const parts = seasonFurnitureParts(SEASON_MODELS.pumpkins);
  const face = parts.filter(p => hex(p) === '#ffd95e');
  assert.equal(face.length, 4, 'two eyes, a nose and a mouth');
  const big = triangles(parts[0]);
  for (const p of face) {
    const [low, high] = gaps(triangles(p), big);
    assert.ok(low > 0 && high <= LIFT + 1e-6, `${low} .. ${high}`);
  }
  // Looked at from the front, and from the front right and above (the usual view): nothing in the way, no part turned away.
  const solid = parts.filter(p => !face.includes(p)).flatMap(triangles);
  for (const way of [new THREE.Vector3(0, 0.1, 1), new THREE.Vector3(0.3, 0.75, 1)]) {
    way.normalize();
    for (const [i, p] of face.entries()) {
      const all = triangles(p);
      const total = all.reduce((sum, t) => sum + t.getArea(), 0);
      const seen = all.filter(t => {
        const from = t.getMidpoint(new THREE.Vector3());
        return t.getNormal(new THREE.Vector3()).dot(way) > 0.1 && !solid.some(s => new THREE.Ray(from, way).intersectTriangle(s.a, s.b, s.c, true, new THREE.Vector3()));
      }).reduce((sum, t) => sum + t.getArea(), 0);
      assert.ok(seen > total * 0.9, `part ${i} from ${way.toArray().map(v => v.toFixed(2))}: ${(seen / total).toFixed(2)} of it`);
    }
  }
});

/** Things with a flat part that is no drawing on something round, and what it is. */
const NOT_ON_A_ROUND_PART: Readonly<Record<string, string>> = {
  pool: 'the water and the rings on it',
  cherryTree: 'blossoms that stand out of the crown',
  'straw-hat': 'the plaited edge of the flat brim',
  'goldfish-bowl': 'the water in the bowl',
};

test('nothing flat floats beside a round part of any seasonal thing', () => {
  const things: Array<[string, Part[]]> = [
    ...Object.entries(SEASON_MODELS).map(([name, model]): [string, Part[]] => [name, seasonFurnitureParts(model)]),
    ...[...SEASON_HEADWEAR, ...SEASON_FACEWEAR].map(([, , shape, color, accent]): [string, Part[]] => [shape, seasonWearableParts(shape, color, accent)]),
    ...SEASON_HANDHELD.map(([, , shape, color, accent]): [string, Part[]] => [shape, seasonHandParts(shape, color, accent)]),
    ...SEASON_ORNAMENTS.map(([, , shape, color]): [string, Part[]] => [shape, seasonOrnamentParts(shape, color)]),
  ];
  const floating = new Set<string>();
  for (const [name, parts] of things) {
    const ts = parts.map(triangles);
    const round = ts.filter(t => !isFlat(t)).flat();
    for (const t of ts) {
      if (!isFlat(t) || round.length === 0) continue;
      // An edge may stand a little over a hollow, the whole may not.
      const [low, high] = gaps(t, round);
      if (low > 0.0055 || high > 0.0125) floating.add(name);
    }
  }
  assert.deepEqual([...floating].sort(), Object.keys(NOT_ON_A_ROUND_PART).sort());
});
