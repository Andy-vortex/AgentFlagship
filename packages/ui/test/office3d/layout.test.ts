import assert from 'node:assert/strict';
import test from 'node:test';
import {
  CORRIDOR_X, LOUNGE_SPOTS, MAX_ON_SCREEN, ROOM, WAITING_SPOTS, deskGrid, deskSeat, layoutOffice, pathLength, pointAlong, walkPath,
  type LayoutMember,
} from '../../src/office3d/logic/layout.ts';
import { angleDelta, approach, easeInOutCubic, easeInOutSine, walkDuration } from '../../src/office3d/logic/motion.ts';

const people = (n: number, activity: LayoutMember['activity'] = 'working'): LayoutMember[] =>
  Array.from({ length: n }, (_, i) => ({ id: 'm' + String(i).padStart(2, '0'), activity }));

test('desks come in centred rows of four, up to three rows, all inside the room', () => {
  for (let n = 1; n <= MAX_ON_SCREEN; n++) {
    const grid = deskGrid(n);
    assert.equal(grid.length, n);
    assert.equal(new Set(grid.map(d => d.row)).size, Math.ceil(n / 4));
    for (const d of grid) {
      assert.ok(Math.abs(d.x) < ROOM.halfW - 0.4 && Math.abs(d.z) < ROOM.halfD - 0.4, `desk inside the room: ${JSON.stringify(d)}`);
      assert.ok(d.x - 0.4 > CORRIDOR_X, 'desks stay right of the corridor');
      const seat = deskSeat(d);
      assert.ok(seat.access.z > -ROOM.halfD, 'the lane behind a seat is inside the back wall');
    }
    const xs = new Set(grid.map(d => `${d.x},${d.z}`));
    assert.equal(xs.size, n, 'no two desks on the same place');
  }
  assert.equal(deskGrid(40).length, MAX_ON_SCREEN);
  assert.deepEqual(deskGrid(0), []);
});

test('one desk sits in the middle of the desk area', () => {
  assert.deepEqual(deskGrid(1), [{ x: 0.9, z: -0.1, row: 0, col: 0 }]);
});

test('working people sit at their desks; resting people go to the lounge; people waiting for the user stand by the board', () => {
  const layout = layoutOffice([
    { id: 'a', activity: 'working' }, { id: 'b', activity: 'resting' }, { id: 'c', activity: 'waitingUser' },
    { id: 'd', activity: 'waitingColleague' }, { id: 'e', activity: 'absent' },
  ]);
  assert.equal(layout.desks.length, 4, 'absent members get no desk');
  assert.equal(layout.spots.get('a')?.kind, 'desk');
  assert.equal(layout.spots.get('a')?.pose, 'sit');
  assert.equal(layout.spots.get('b')?.kind, 'lounge');
  assert.equal(layout.spots.get('c')?.kind, 'waiting');
  assert.equal(layout.spots.get('c')?.pose, 'stand');
  assert.equal(layout.spots.get('d')?.kind, 'desk');
  assert.equal(layout.spots.has('e'), false);
});

test('when the lounge or the board is full, the rest stay at their own desks', () => {
  const resting = layoutOffice(people(LOUNGE_SPOTS.length + 2, 'resting'));
  const kinds = [...resting.spots.values()].map(s => s.kind);
  assert.equal(kinds.filter(k => k === 'lounge' || k === 'coffee').length, LOUNGE_SPOTS.length);
  assert.equal(kinds.filter(k => k === 'desk').length, 2);
  const waiting = layoutOffice(people(WAITING_SPOTS.length + 1, 'waitingUser'));
  assert.equal([...waiting.spots.values()].filter(s => s.kind === 'waiting').length, WAITING_SPOTS.length);
});

test('no two people are given the same spot', () => {
  const mixed: LayoutMember[] = people(12).map((m, i) => ({ ...m, activity: (['working', 'resting', 'waitingUser'] as const)[i % 3] }));
  const spots = [...layoutOffice(mixed).spots.values()].map(s => `${s.x},${s.z}`);
  assert.equal(new Set(spots).size, spots.length);
});

test('beyond twelve people the room shows the most urgent ones and lists the rest', () => {
  const many: LayoutMember[] = [...people(13, 'resting'), { id: 'z-needs-you', activity: 'waitingUser' }];
  const layout = layoutOffice(many);
  assert.equal(layout.spots.size, MAX_ON_SCREEN);
  assert.ok(layout.spots.has('z-needs-you'), 'someone waiting for the user is always drawn');
  assert.deepEqual(layout.offscreen, ['m11', 'm12']);
});

test('layout is deterministic', () => {
  const a = layoutOffice(people(7));
  const b = layoutOffice(people(7));
  assert.deepEqual([...a.spots.entries()], [...b.spots.entries()]);
});

test('a walk from a desk to the lounge leaves through the lane and the corridor, never through a desk', () => {
  const seat = deskSeat(deskGrid(8)[5]);
  const path = walkPath(seat, LOUNGE_SPOTS[0]);
  assert.deepEqual(path[0], { x: seat.x, z: seat.z });
  assert.deepEqual(path[1], seat.access);
  assert.ok(path.some(p => p.x === CORRIDOR_X), 'uses the corridor');
  assert.deepEqual(path.at(-1), { x: LOUNGE_SPOTS[0].x, z: LOUNGE_SPOTS[0].z });
  for (let i = 1; i < path.length; i++) {
    const a = path[i - 1];
    const b = path[i];
    assert.ok(a.x === b.x || a.z === b.z || (a.x < CORRIDOR_X && b.x < CORRIDOR_X), 'segments on the desk side run along lanes');
  }
});

test('points along a path move continuously from start to end (no teleporting)', () => {
  const path = walkPath(deskSeat(deskGrid(4)[3]), WAITING_SPOTS[0]);
  const len = pathLength(path);
  let prev = pointAlong(path, 0);
  for (let i = 1; i <= 200; i++) {
    const p = pointAlong(path, (len * i) / 200);
    assert.ok(Math.hypot(p.x - prev.x, p.z - prev.z) <= len / 200 + 1e-6);
    prev = p;
  }
  assert.ok(Math.hypot(prev.x - WAITING_SPOTS[0].x, prev.z - WAITING_SPOTS[0].z) < 1e-6);
});

test('easing starts and stops softly, never overshoots, and approach never passes its target', () => {
  for (const ease of [easeInOutSine, easeInOutCubic]) {
    assert.equal(ease(0), 0);
    assert.equal(ease(1), 1);
    let prev = 0;
    for (let i = 1; i <= 100; i++) {
      const v = ease(i / 100);
      assert.ok(v >= prev && v <= 1, 'monotonic, within [0, 1]');
      prev = v;
    }
    assert.ok(ease(0.02) < 0.01 && ease(0.98) > 0.99, 'slow at both ends');
  }
  let x = 0;
  for (let i = 0; i < 100; i++) x = approach(x, 1, 0.99, 1 / 30);
  assert.ok(x <= 1 && x > 0.99);
  assert.ok(walkDuration(0) > 0);
  assert.ok(Math.abs(angleDelta(Math.PI - 0.1, -Math.PI + 0.1) - 0.2) < 1e-9, 'turns the short way round');
});
