// Who is drawn in full and who in the simple version (logic/detail.ts).
import assert from 'node:assert/strict';
import test from 'node:test';
import { NEAR_PX, NEAR_SHARE, mostNear, nearIds as nearOf, type DetailPoint, type DetailView } from '../../src/office3d/logic/detail.ts';

const nearIds = (points: readonly DetailPoint[], v: DetailView, before: ReadonlySet<string>, most = 6) => nearOf(points, v, before, most);
const NONE: ReadonlySet<string> = new Set();
/** A room 10 away in which a person is 640 / distance pixels tall: 64 pixels at 10. */
const view = { home: 10, pxAtOne: 640 };
const row = (from: number, step: number, n: number) => Array.from({ length: n }, (_, i) => ({ id: `p${String(i).padStart(2, '0')}`, distance: from + i * step, seen: true }));

test('the usual view shows only simple versions, however tall the people are in it', () => {
  assert.equal(nearIds(row(NEAR_SHARE * view.home, 0.1, 20), view, NONE).size, 0);
  assert.equal(nearIds(row(NEAR_SHARE * view.home, 0.1, 20), { home: 10, pxAtOne: 5000 }, NONE).size, 0);
});

test('close by, only the nearest few are drawn in full, and only when they are tall enough to tell', () => {
  assert.deepEqual([...nearIds(row(2, 0.1, 20).reverse(), view, NONE)].sort(), ['p00', 'p01', 'p02', 'p03', 'p04', 'p05']);
  assert.equal(nearIds(row(2, 0, 20), { home: 10, pxAtOne: NEAR_PX * 2 - 1 }, NONE).size, 0, 'too small');
  assert.equal(nearIds([], view, NONE).size, 0);
  // The four nearest are behind the camera: the six are the next ones.
  assert.deepEqual([...nearIds(row(2, 0.1, 20).map((p, i) => ({ ...p, seen: i >= 4 })), view, NONE)].sort(), ['p04', 'p05', 'p06', 'p07', 'p08', 'p09']);
  assert.equal(nearIds(row(2, 0.1, 20), view, NONE, 12).size, 12);
  assert.deepEqual([0, 2, 3, 6].map(mostNear), [{ people: 6, ornaments: 12 }, { people: 6, ornaments: 12 }, { people: 4, ornaments: 6 }, { people: 4, ornaments: 6 }]);
  for (const unknown of [{ home: 0, pxAtOne: 640 }, { home: NaN, pxAtOne: 640 }, { home: 10, pxAtOne: 0 }]) assert.equal(nearIds(row(1, 0, 3), unknown, NONE).size, 0);
});

test('nobody flickers at the limit: who is drawn in full stays so a little further out', () => {
  const at = [{ id: 'a', distance: 7.6, seen: true }];
  assert.equal(nearIds(at, view, NONE).size, 0);
  assert.deepEqual([...nearIds(at, view, new Set(['a']))], ['a']);
  assert.equal(nearIds([{ id: 'a', distance: 8.2, seen: true }], view, new Set(['a'])).size, 0);
  // The seventh does not push the sixth out for a hair's breadth.
  const crowd = [...row(2, 0, 5), { id: 'x', distance: 3, seen: true }, { id: 'y', distance: 2.95, seen: true }];
  assert.ok(nearIds(crowd, view, new Set(['x'])).has('x'));
});
