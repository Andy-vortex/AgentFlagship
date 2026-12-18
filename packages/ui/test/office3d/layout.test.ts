import assert from 'node:assert/strict';
import test from 'node:test';
import {
  MAX_ON_SCREEN, deskProps, deskSeat, deskShape, layoutOffice, pathLength, planRoom, pointAlong, walkPath,
  type LayoutMember, type RoomPlan, type Vec2,
} from '../../src/office3d/logic/layout.ts';
import { angleDelta, approach, easeInOutCubic, easeInOutSine, walkDuration } from '../../src/office3d/logic/motion.ts';

const people = (n: number, activity: LayoutMember['activity'] = 'working'): LayoutMember[] =>
  Array.from({ length: n }, (_, i) => ({ id: 'm' + String(i).padStart(2, '0'), activity }));

/** Half footprint of a desk (with its monitor) on the floor. */
const DESK_HALF = { x: 0.37, z: 0.28 };
const inside = (p: Vec2, plan: RoomPlan, margin = 0.1) =>
  Math.abs(p.x) <= plan.halfW - margin && Math.abs(p.z) <= plan.halfD - margin;
const onDesk = (p: Vec2, plan: RoomPlan) =>
  plan.desks.some(d => Math.abs(p.x - d.x) < DESK_HALF.x && Math.abs(p.z - d.z) < DESK_HALF.z);

test('desk arrangement: a short row for two, two rows up to eight, three rows of four, then four rows of five', () => {
  assert.deepEqual(deskShape(1), { cols: 2, rows: 1 }, 'one person gets the room of a pair');
  assert.deepEqual(deskShape(2), { cols: 2, rows: 1 });
  assert.deepEqual(deskShape(4), { cols: 2, rows: 2 });
  assert.deepEqual(deskShape(8), { cols: 4, rows: 2 });
  assert.deepEqual(deskShape(12), { cols: 4, rows: 3 });
  assert.deepEqual(deskShape(13), { cols: 5, rows: 4 });
  assert.deepEqual(deskShape(20), { cols: 5, rows: 4 });
  assert.deepEqual(deskShape(25), { cols: 5, rows: 4 }, 'never more desks than people drawn');
  assert.equal(MAX_ON_SCREEN, 20);
});

test('the room is sized from the desks: small for a pair, larger for twelve, never shrinking as people come', () => {
  let prev = planRoom(0);
  for (let n = 1; n <= MAX_ON_SCREEN; n++) {
    const plan = planRoom(n);
    assert.equal(plan.desks.length, n);
    assert.ok(plan.halfW >= prev.halfW - 1e-9 && plan.halfD >= prev.halfD - 1e-9, `room for ${n} is not smaller than for ${n - 1}`);
    for (const d of plan.desks) {
      assert.ok(Math.abs(d.x) + DESK_HALF.x <= plan.halfW && Math.abs(d.z) + DESK_HALF.z <= plan.halfD, `desk ${n}: ${JSON.stringify(d)} inside`);
    }
    assert.equal(new Set(plan.desks.map(d => `${d.x},${d.z}`)).size, n, 'no two desks on the same place');
    prev = plan;
  }
  const area = (n: number) => planRoom(n).halfW * planRoom(n).halfD * 4;
  assert.ok(area(2) < 0.6 * area(12), 'a pair gets a clearly smaller room than twelve');
});

test('furniture, resting places and the spots of optional pieces are inside the room and off the desks', () => {
  for (const n of [0, 1, 2, 4, 8, 12, 16, 20]) {
    const plan = planRoom(n);
    // The board hangs on the back wall; everything else stands on the floor.
    assert.ok(Math.abs(plan.board.x) + plan.board.width / 2 <= plan.halfW, `${n}: board within the back wall`);
    for (const p of [plan.bar, plan.sofa, plan.table, plan.rug, plan.floorLamp, ...plan.stools, ...plan.plants]) {
      assert.ok(inside(p, plan, 0.05), `${n}: ${JSON.stringify(p)} inside`);
      assert.ok(!onDesk(p, plan), `${n}: ${JSON.stringify(p)} off the desks`);
    }
    for (const s of [...plan.waiting, ...plan.lounge]) {
      assert.ok(inside(s, plan), `${n}: spot inside`);
      assert.ok(!onDesk(s, plan), `${n}: spot off the desks`);
    }
    for (const [name, a] of Object.entries(plan.anchors)) {
      assert.ok(inside(a, plan, 0.05), `${n}: anchor ${name} inside`);
      assert.ok(!onDesk(a, plan), `${n}: anchor ${name} off the desks`);
    }
    const places = Object.values(plan.anchors).map(a => `${a.x.toFixed(2)},${a.z.toFixed(2)}`);
    assert.equal(new Set(places).size, places.length, 'anchors are distinct');
  }
});

test('resting places are separate and there are enough for the team', () => {
  for (const n of [2, 4, 8, 12]) {
    const plan = planRoom(n);
    const spots = [...plan.lounge, ...plan.waiting];
    for (let i = 0; i < spots.length; i++) {
      for (let j = i + 1; j < spots.length; j++) {
        assert.ok(Math.hypot(spots[i].x - spots[j].x, spots[i].z - spots[j].z) >= 0.4, `${n}: spots ${i} and ${j} are apart`);
      }
    }
    assert.ok(plan.lounge.length >= Math.min(n, 5), `${n}: lounge holds at least ${Math.min(n, 5)}`);
  }
});

test('working people sit at their desks; resting people go to the lounge; people waiting for the user stand by the board', () => {
  const layout = layoutOffice([
    { id: 'a', activity: 'working' }, { id: 'b', activity: 'resting' }, { id: 'c', activity: 'waitingUser' },
    { id: 'd', activity: 'waitingColleague' }, { id: 'e', activity: 'absent' },
  ]);
  assert.equal(layout.desks.length, 4, 'absent members get no desk');
  assert.equal(layout.spots.get('a')?.kind, 'desk');
  assert.equal(layout.spots.get('a')?.pose, 'sit');
  assert.ok(['lounge', 'coffee'].includes(layout.spots.get('b')?.kind ?? ''));
  assert.equal(layout.spots.get('c')?.kind, 'waiting');
  assert.equal(layout.spots.get('c')?.pose, 'stand');
  assert.equal(layout.spots.get('d')?.kind, 'desk');
  assert.equal(layout.spots.has('e'), false);
  const occupied = new Map(layout.desks.map(d => [d.memberId, d.occupied]));
  assert.equal(occupied.get('a'), true);
  assert.equal(occupied.get('b'), false, 'a resting person\'s desk is empty, its chair pushed in');
});

test('when the lounge or the board is full, the rest stay at their own desks', () => {
  const n = 12;
  const resting = layoutOffice(people(n, 'resting'));
  const kinds = [...resting.spots.values()].map(s => s.kind);
  const lounge = resting.plan.lounge.length;
  assert.equal(kinds.filter(k => k === 'lounge' || k === 'coffee').length, Math.min(n, lounge));
  assert.equal(kinds.filter(k => k === 'desk').length, Math.max(0, n - lounge));
  const waiting = layoutOffice(people(n, 'waitingUser'));
  assert.equal([...waiting.spots.values()].filter(s => s.kind === 'waiting').length, waiting.plan.waiting.length);
});

test('no two people are given the same spot, at any team size', () => {
  for (const n of [2, 4, 8, 12, 20]) {
    const mixed: LayoutMember[] = people(n).map((m, i) => ({ ...m, activity: (['working', 'resting', 'waitingUser'] as const)[i % 3] }));
    const spots = [...layoutOffice(mixed).spots.values()].map(s => `${s.x},${s.z}`);
    assert.equal(new Set(spots).size, spots.length);
  }
});

test('beyond twenty people the room shows the most urgent ones and lists the rest', () => {
  const many: LayoutMember[] = [...people(MAX_ON_SCREEN + 1, 'resting'), { id: 'z-needs-you', activity: 'waitingUser' }];
  const layout = layoutOffice(many);
  assert.equal(layout.spots.size, MAX_ON_SCREEN);
  assert.ok(layout.spots.has('z-needs-you'), 'someone waiting for the user is always drawn');
  assert.deepEqual(layout.offscreen, ['m19', 'm20']);
});

test('layout is deterministic', () => {
  const a = layoutOffice(people(7));
  const b = layoutOffice(people(7));
  assert.deepEqual([...a.spots.entries()], [...b.spots.entries()]);
});

test('a walk from a desk to the lounge leaves through the lane and the corridor, never across a desk', () => {
  for (const n of [2, 8, 12, 20]) {
    const plan = planRoom(n);
    const seat = deskSeat(plan.desks[n - 1], plan);
    for (const target of [plan.lounge[0], plan.waiting[0]]) {
      const path = walkPath(seat, target);
      assert.deepEqual(path[0], { x: seat.x, z: seat.z });
      assert.ok(path.some(p => Math.abs(p.x - plan.corridorX) < 1e-6), 'uses the corridor');
      assert.deepEqual(path.at(-1), { x: target.x, z: target.z });
      for (let i = 1; i < path.length; i++) {
        const a = path[i - 1];
        const b = path[i];
        const deskSide = a.x > plan.corridorX + 1e-6 || b.x > plan.corridorX + 1e-6;
        if (deskSide) assert.ok(Math.abs(a.x - b.x) < 1e-6 || Math.abs(a.z - b.z) < 1e-6, 'segments on the desk side run along lanes');
        for (let k = 1; k < 10; k++) {
          const p = { x: a.x + ((b.x - a.x) * k) / 10, z: a.z + ((b.z - a.z) * k) / 10 };
          assert.ok(!onDesk(p, plan), `${n}: path point ${JSON.stringify(p)} is not on a desk`);
          assert.ok(inside(p, plan, 0.05), `${n}: path point inside`);
        }
      }
    }
  }
});

test('points along a path move continuously from start to end (no teleporting)', () => {
  const plan = planRoom(4);
  const target = plan.waiting[0];
  const path = walkPath(deskSeat(plan.desks[3], plan), target);
  const len = pathLength(path);
  let prev = pointAlong(path, 0);
  for (let i = 1; i <= 200; i++) {
    const p = pointAlong(path, (len * i) / 200);
    assert.ok(Math.hypot(p.x - prev.x, p.z - prev.z) <= len / 200 + 1e-6);
    prev = p;
  }
  assert.ok(Math.hypot(prev.x - target.x, prev.z - target.z) < 1e-6);
});

test('desk props are fixed per person and vary across a team', () => {
  assert.deepEqual(deskProps('claude'), deskProps('claude'));
  const sets = new Set(Array.from({ length: 12 }, (_, i) => deskProps('member-' + i).join('+')));
  assert.ok(sets.size >= 3, 'a team of twelve does not all have the same desk');
  for (let i = 0; i < 12; i++) assert.ok(deskProps('member-' + i).length >= 1);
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
