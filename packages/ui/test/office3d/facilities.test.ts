// The ten facilities (block U10): logic/facilities.ts in the plan of logic/officePlan.ts, and scene/facilityParts.ts.
import assert from 'node:assert/strict';
import test from 'node:test';
import * as THREE from 'three';
import {
  FACILITY_IDS, facilitiesOverride, facilityLevel, facilitySpots, isFacilityId, type FacilityId,
} from '../../src/office3d/logic/facilities.ts';
import { blockedCells } from '../../src/office3d/logic/furnitureGrid.ts';
import { deskSeat, walkPath, type Spot, type Vec2 } from '../../src/office3d/logic/layout.ts';
import { OCCUPANCY, occupancy, planOfficeRoom, type Bounds, type OfficeLevel, type OfficePlan } from '../../src/office3d/logic/officePlan.ts';
import { drawnThings, facilityParts } from '../../src/office3d/scene/facilityParts.ts';

const ALL = new Set<string>(FACILITY_IDS);
const LEVELS: readonly OfficeLevel[] = [1, 2, 3, 4, 5, 6];
const room = (level: OfficeLevel, facilities?: ReadonlySet<string>) => planOfficeRoom({ level, facilities }, 4);
const spotsOf = (plan: OfficePlan) => plan.facilities.flatMap(f => f.spots.map(s => s.spot));
const builtIn = (plan: OfficePlan): Spot[] => [
  ...plan.desks.map(d => deskSeat(d, plan)), ...plan.waiting, ...plan.lounge, ...(plan.meeting?.seats ?? []), ...(plan.meetingRoom?.seats ?? []),
  ...(plan.terrace?.seats ?? []), ...(plan.lobby ? [...plan.lobby.seats, plan.lobby.entrance] : []), ...(plan.executive?.offices.map(o => o.seat) ?? []),
];
const inside = (p: Vec2, b: Bounds, grow = 0) => p.x > b.minX - grow && p.x < b.maxX + grow && p.z > b.minZ - grow && p.z < b.maxZ + grow;
function* along(path: readonly Vec2[], step = 0.03): Generator<Vec2> {
  for (let i = 1; i < path.length; i++) {
    const [a, b] = [path[i - 1], path[i]];
    const n = Math.max(1, Math.ceil(Math.hypot(b.x - a.x, b.z - a.z) / step));
    for (let k = 0; k <= n; k++) yield { x: a.x + ((b.x - a.x) * k) / n, z: a.z + ((b.z - a.z) * k) / n };
  }
}

test('nothing bought: the room is exactly the room without facilities, and nothing hints at them', () => {
  for (const level of LEVELS) {
    const plain = room(level);
    assert.deepEqual(plain.facilities, []);
    assert.deepEqual(room(level, new Set()), { ...plain, world: { level, facilities: new Set() } });
    assert.deepEqual(room(level, new Set(['facility.unknown', 'furniture.sofa'])).facilities, [], 'an id this build does not know is not drawn');
  }
});

test('a facility stands in the room from its level on, always at the same place, and only when it is owned', () => {
  const want: Record<FacilityId, number> = {
    'facility.print-corner': 1, 'facility.pet-corner': 2, 'facility.reading-corner': 2, 'facility.tea-room': 2, 'facility.nap-pods': 2,
    'facility.music-corner': 3, 'facility.game-corner': 3, 'facility.gym-corner': 3, 'facility.rooftop-garden': 4, 'facility.front-desk': 5,
  };
  for (const id of FACILITY_IDS) {
    assert.equal(facilityLevel(id), want[id], id);
    const places = LEVELS.map(level => {
      const plan = room(level, new Set([id]));
      assert.deepEqual(plan.facilities.map(f => f.id), level >= want[id] ? [id] : [], `${id} at L${level}`);
      const o = plan.origin;
      return plan.facilities.flatMap(f => f.things.map(t => [t.name, ...[t.minX - o.x, t.maxX - o.x, t.minZ - o.z, t.maxZ - o.z].map(v => Math.round(v * 100))].join()));
    }).filter(p => p.length > 0);
    for (const p of places) assert.deepEqual(p, places[0], `${id} never moves`);
  }
});

test('a facility takes only open floor: off every desk, seat, lane and other facility', () => {
  for (const level of LEVELS) {
    const plain = room(level);
    const before = occupancy(plain, 0.05);
    const plan = room(level, ALL);
    const things = plan.facilities.flatMap(f => f.things.map(t => ({ ...t, id: f.id })));
    for (const t of things) {
      if (t.id === 'facility.front-desk' && t.name === 'top') continue; // on the reception desk on purpose
      for (let x = t.minX + 0.025; x < t.maxX; x += 0.05) {
        for (let z = t.minZ + 0.025; z < t.maxZ; z += 0.05) {
          assert.equal(before.at(x, z), OCCUPANCY.free, `L${level} ${t.id} ${t.name} at ${x - plan.origin.x},${z - plan.origin.z}`);
        }
      }
      for (const other of things) {
        if (other === t) continue;
        assert.ok(t.maxX <= other.minX || other.maxX <= t.minX || t.maxZ <= other.minZ || other.maxZ <= t.minZ, `L${level} ${t.name} and ${other.name} overlap`);
      }
    }
  }
});

test('every way in the room stays clear with all facilities: nobody walks through one, nor through the seats and beds of one', () => {
  for (const level of LEVELS) {
    const plan = room(level, ALL);
    const own = spotsOf(plan);
    const solid = plan.obstacles;
    const soft = plan.facilities.flatMap(f => f.things.filter(t => !t.solid && t.name !== 'top'));
    const k = plan.corridor;
    for (const s of [...builtIn(plan), ...own]) {
      const last = s.way[s.way.length - 1];
      if (own.includes(s)) {
        assert.ok(Math.abs(last.x - k.x) < 1e-6 && last.z >= k.fromZ - 1e-6 && last.z <= k.toZ + 1e-6, `L${level}: a way ends on the corridor`);
        assert.ok(!solid.some(o => inside(s, o, 0.08)), `L${level}: room to stand at ${s.x - plan.origin.x},${s.z - plan.origin.z}`);
      }
      const mine = soft.find(t => inside(s, t));
      // From the place to the corridor's far end and back: the whole way out and the corridor.
      const path = walkPath({ x: s.x, z: s.z, way: s.way }, plan.waiting[0]);
      for (const p of along(path)) {
        assert.ok(!solid.some(o => o.what === 'facility' && inside(p, o, 0.06)), `L${level}: ${p.x - plan.origin.x},${p.z - plan.origin.z} is not through a facility`);
        if (own.includes(s)) assert.ok(!solid.some(o => inside(p, o)), `L${level}: ${p.x - plan.origin.x},${p.z - plan.origin.z} is not through furniture`);
        assert.ok(!soft.some(t => t !== mine && inside(p, t)), `L${level}: ${p.x - plan.origin.x},${p.z - plan.origin.z} is not over ${soft.find(t => inside(p, t))?.name}`);
      }
    }
    for (const [i, a] of own.entries()) for (const b of [...own.slice(i + 1), ...builtIn(plan)]) {
      assert.ok(Math.hypot(a.x - b.x, a.z - b.z) >= 0.3, `L${level}: two people never stand in each other`);
    }
  }
});

test('furniture cannot be put on a facility, and the rest of the floor stays as it was', () => {
  for (const level of LEVELS) {
    const plain = blockedCells(room(level));
    const plan = room(level, ALL);
    const blocked = blockedCells(plan);
    plain.forEach((v, i) => { if (v) assert.equal(blocked[i], 1); });
    for (const f of plan.facilities) for (const t of f.things) {
      const col = Math.floor(((t.minX + t.maxX) / 2 - plan.origin.x) / plan.cell);
      const row = Math.floor(((t.minZ + t.maxZ) / 2 - plan.origin.z) / plan.cell);
      assert.equal(blocked[row * plan.gridCols + col], 1, `L${level} ${f.id} ${t.name}`);
    }
  }
});

test('every piece of every facility is drawn, on its own floor, below the walls, of one material and few triangles', () => {
  const plan = room(6, ALL);
  let triangles = 0;
  let shadow = 0;
  for (const f of plan.facilities) {
    assert.deepEqual(drawnThings(f.id).sort(), f.things.map(t => t.name).sort(), f.id);
    for (const t of f.things) {
      const parts = facilityParts([{ ...f, things: [t] }]);
      assert.ok(parts.length > 0, `${f.id} ${t.name} is drawn`);
      const box = new THREE.Box3();
      for (const p of parts) {
        p.geometry.computeBoundingBox();
        box.union(p.geometry.boundingBox!);
        triangles += (p.geometry.index?.count ?? p.geometry.getAttribute('position').count) / 3;
        assert.deepEqual([p.roughness, p.receive, p.emissive], [0.9, true, undefined], 'one material, no new shader');
        if (p.cast) shadow += (p.geometry.index?.count ?? 0) / 3;
        p.geometry.dispose();
      }
      const at = `${f.id} ${t.name} ${JSON.stringify([t.minX - box.min.x, box.max.x - t.maxX, t.minZ - box.min.z, box.max.z - t.maxZ].map(v => +v.toFixed(3)))}`;
      assert.ok(box.min.x >= t.minX - 0.09 && box.max.x <= t.maxX + 0.09 && box.min.z >= t.minZ - 0.09 && box.max.z <= t.maxZ + 0.09, at);
      assert.ok(box.min.y >= -0.1 && box.max.y <= 1.1, `${f.id} ${t.name}: ${box.min.y}..${box.max.y}`);
    }
  }
  // The crowded scene of scripts/verify-office3d-perf.mjs has 90,000 for everything.
  assert.ok(triangles + shadow <= 21_000, `${triangles} + ${shadow} triangles for all ten`);
});

test('places by use, and the page switch takes only known ids', () => {
  const plan = room(6, ALL);
  assert.equal(facilitySpots(plan.facilities, 'nap').length, 2);
  assert.equal(facilitySpots(plan.facilities, 'tea').length, 2);
  assert.equal(facilitySpots(room(6).facilities, 'nap').length, 0);
  assert.ok(isFacilityId('facility.tea-room') && !isFacilityId('facility.tea'));
  assert.deepEqual([...facilitiesOverride({ __AO_OFFICE3D_FACILITIES__: true })], [...FACILITY_IDS]);
  assert.deepEqual([...facilitiesOverride({ __AO_OFFICE3D_FACILITIES__: ['facility.tea-room', 'x', 3] })], ['facility.tea-room']);
  assert.equal(facilitiesOverride({}).size, 0);
  assert.equal(facilitiesOverride(undefined).size, 0);
});
