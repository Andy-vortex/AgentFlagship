// Block U12c: every member's own chair, screens and desk: drawn for that member only, in place of the usual ones, with
// the usual desk's measures, and all of them in one draw call.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import * as THREE from 'three';
import type { WorldCatalog } from '@agent-office/shared';
import { GEAR_REGISTRY, deskGearOf, gearOverride, lookupGear, type DeskGear, type GearShape } from '../../src/office3d/logic/gear.ts';
import { FURNITURE_MODELS } from '../../src/office3d/logic/furniture.ts';
import { dressRoom, withoutExecDesks } from '../../src/office3d/logic/roomDressing.ts';
import { planOffice } from '../../src/office3d/logic/officePlan.ts';
import { drawnLook } from '../../src/office3d/logic/wardrobe.ts';
import { gearGeometry } from '../../src/office3d/scene/gearShapes.ts';
import { gearInOffices } from '../../src/office3d/scene/officeGear.ts';
import { TOP, screenFaces } from '../../src/office3d/scene/gearScreens.ts';
import { DESK_TOP, gearRoomGeometry, placeMatrix, roomInstances, type RoomInstances } from '../../src/office3d/scene/instancing.ts';

const CATALOG = JSON.parse(readFileSync(new URL('../../../../crates/kernel/assets/world-catalog.json', import.meta.url), 'utf8')) as WorldCatalog;
const ENTRIES = Object.values(GEAR_REGISTRY);
const box = (shape: GearShape) => { const g = gearGeometry(shape); g.computeBoundingBox(); return g.boundingBox!; };
const count = (r: RoomInstances, model: string) => r.models.filter(m => m.model === model).reduce((n, m) => n + m.matrices.length, 0);

test('the catalog and the registry know the same twelve, four for each place', () => {
  const sold = CATALOG.items.filter(i => i.category === 'gear');
  assert.deepEqual(sold.map(i => i.assetKey).sort(), Object.keys(GEAR_REGISTRY).sort());
  for (const place of ['chair', 'monitor', 'deskset']) assert.equal(sold.filter(i => i.slot === place).length, 4);
  for (const i of sold) {
    assert.equal(lookupGear(i.assetKey, i.slot)?.label, i.name);
    assert.ok(drawnLook(i.assetKey, i.slot!), i.id);
  }
  assert.equal(lookupGear('chair.modern.blue', 'monitor'), null);
  assert.equal(lookupGear('toString', 'chair'), null);
});

test('at most 500 triangles each (design 9.1); a desk is as high as the usual one and stays within its own 0.8', () => {
  assert.equal(TOP, DESK_TOP);
  for (const e of ENTRIES) {
    const n = gearGeometry(e.shape).getAttribute('position').count / 3;
    assert.ok(n <= 500, `${e.shape}: ${n}`);
    const b = box(e.shape);
    assert.ok(b.min.x >= -0.4 && b.max.x <= 0.4, `${e.shape}: ${b.min.x.toFixed(3)} .. ${b.max.x.toFixed(3)}`);
    if (e.place !== 'monitor') assert.ok(b.min.y > -0.02 && b.min.y < 0.02, `${e.shape} stands on the floor: ${b.min.y}`);
    if (e.place === 'monitor') assert.ok(b.min.y >= TOP - 1e-6 && b.max.y < TOP + 0.36, `${e.shape} stands on the desk`);
    // The desk's edge towards the row behind: the corner desk alone reaches back beside the seat, not into the next aisle.
    if (e.place === 'deskset') assert.ok(b.max.z < 0.23 && b.min.z > -0.56, e.shape);
  }
});

test('the screens are lit towards the person and lie just in front of the panels', () => {
  for (const e of ENTRIES.filter(x => x.place === 'monitor')) {
    const faces = screenFaces(e.shape);
    assert.equal(faces.length, e.shape.includes('dual') ? 2 : 3, e.shape);
    const g = gearGeometry(e.shape);
    const mesh = new THREE.Mesh(g, new THREE.MeshBasicMaterial({ side: THREE.DoubleSide }));
    for (const f of faces) {
      const m = placeMatrix(...f.at, f.yaw);
      const out = new THREE.Vector3(0, 0, 1).transformDirection(m);
      assert.ok(out.z < -0.8, `${e.shape}: looks at the person`);
      assert.ok(out.x * f.at[0] <= 1e-9, `${e.shape}: turned inwards`);
      for (const [x, y] of [[0, 0], [-0.4, 0.4], [0.4, -0.4]]) {
        const p = new THREE.Vector3(x * f.w, y * f.h, 0).applyMatrix4(m);
        const seen = new THREE.Raycaster(p.clone().addScaledVector(out, 0.3), out.clone().negate(), 0, 0.299).intersectObject(mesh);
        assert.equal(seen.length, 0, `${e.shape}: something stands before the lit face`);
      }
    }
  }
});

const layout = planOffice({ level: 1 }, Array.from({ length: 6 }, (_, i) => ({ id: 'm' + i, activity: 'working' as const, isSupervisor: i === 0 })), { zoneOf: () => 'desks' });

test('only the member who has it gets it, in place of the usual chair, screen and desk; everything else stays', () => {
  const usual = roomInstances(layout.plan, layout.desks, [], {});
  const gear = new Map<string, DeskGear>([['m2', { chair: 'chair-gaming', monitor: 'monitor-triple' }], ['m4', { deskset: 'desk-standing' }], ['gone', { chair: 'chair-modern' }]]);
  const own = roomInstances(layout.plan, layout.desks, [], { gear });
  assert.deepEqual(usual.gear, []);
  assert.deepEqual(usual.screenOf, layout.desks.map((_, i) => i));
  assert.deepEqual(own.gear.map(g => g.shape).sort(), ['chair-gaming', 'desk-standing', 'monitor-triple']);
  assert.equal(count(own, FURNITURE_MODELS.desk), count(usual, FURNITURE_MODELS.desk) - 1);
  assert.equal(count(own, FURNITURE_MODELS.computerScreen), count(usual, FURNITURE_MODELS.computerScreen) - 1);
  assert.equal(own.chairs.length, usual.chairs.length - 1);
  assert.equal(count(own, FURNITURE_MODELS.computerKeyboard), count(usual, FURNITURE_MODELS.computerKeyboard));
  // Where the usual chair and desk were.
  const i = layout.desks.findIndex(d => d.memberId === 'm2');
  assert.deepEqual(own.gear.find(g => g.shape === 'chair-gaming')!.matrix.elements, usual.chairs[i].elements);
  // Three faces for that desk, each taking that desk's colour.
  assert.equal(own.screens.length, usual.screens.length + 2);
  assert.equal(own.screenOf.filter(k => k === i).length, 3);
  assert.equal(own.screenOf.length, own.screens.length);
});

test('who sits in a wheelchair has no chair of their own drawn in it, at a desk or in an office; the screens and the desk stay', () => {
  const all: DeskGear = { chair: 'chair-gaming', monitor: 'monitor-triple', deskset: 'desk-standing' };
  const desks = layout.desks.map(d => ({ ...d, ownSeat: d.memberId === 'm2' }));
  assert.deepEqual(roomInstances(layout.plan, desks, [], { gear: new Map([['m2', all]]) }).gear.map(g => g.shape).sort(), ['desk-standing', 'monitor-triple']);
  const l6 = planOffice({ level: 6 }, [{ id: 'boss', activity: 'working' as const, isSupervisor: true }], { zoneOf: () => 'desks' });
  const dressing = dressRoom(l6.plan);
  const seat = dressing.items.find(i => i.kind === 'chair' && i.office === 0)!;
  const shapes = (taken: Array<{ x: number; z: number }>) =>
    roomInstances(l6.plan, [], [], { offices: gearInOffices(l6.plan, dressing, new Map([['boss', 0]]), new Map([['boss', all]]), taken) }).gear.map(g => g.shape).sort();
  assert.deepEqual(shapes([]), ['chair-gaming', 'desk-standing', 'monitor-triple']);
  assert.deepEqual(shapes([{ x: seat.x, z: seat.z }]), ['desk-standing', 'monitor-triple']);
});

test('all of it is one geometry, whoever has what; nobody has any: nothing is drawn', () => {
  const shapes = new Map(ENTRIES.map(e => [e.shape, gearGeometry(e.shape)]));
  const places = ENTRIES.map((e, i) => ({ shape: e.shape, matrix: placeMatrix(i, 0, 0, Math.PI) }));
  const g = gearRoomGeometry(places, s => shapes.get(s)!)!;
  assert.equal(g.getAttribute('position').count, [...shapes.values()].reduce((n, s) => n + s.getAttribute('position').count, 0));
  assert.equal(gearRoomGeometry([], s => shapes.get(s)!), null);
  // The kept shapes are only copied.
  g.computeBoundingBox();
  assert.ok(g.boundingBox!.max.x > 10);
  for (const [shape, kept] of shapes) {
    kept.computeBoundingBox();
    assert.ok(Math.abs(kept.boundingBox!.max.x) < 0.5, shape);
  }
});

test('a member in an executive office has their own chair and screens there', () => {
  const l6 = planOffice({ level: 6 }, [{ id: 'boss', activity: 'working' as const, isSupervisor: true, seatHint: 'exec' as const }], { zoneOf: () => 'desks', seats: new Map([['boss', { hint: 'exec' as const, rank: 1 }]]) as never });
  assert.equal(l6.plan.executive!.offices.length, 2);
  const own = roomInstances(l6.plan, [], [], { offices: [{ gear: { chair: 'chair-ergonomic', monitor: 'monitor-dual' }, chair: placeMatrix(1, 0, 2, 0), desk: placeMatrix(1, 0, 2.5, 0) }] });
  assert.deepEqual(own.gear.map(g => g.shape), ['chair-ergonomic', 'monitor-dual']);
  assert.deepEqual(own.screenOf, [0, 0]);
  assert.equal(dressRoom(l6.plan).items.filter(i => i.kind === 'chair' && i.area === 'executive').length, 2, 'the chairs that go away');
});

test('whatever a member in an executive office bought is drawn there: every chair, every screen and every desk, inside the room', () => {
  const l6 = planOffice({ level: 6 }, [{ id: 'boss', activity: 'working' as const, isSupervisor: true }], { zoneOf: () => 'desks' });
  const dressing = dressRoom(l6.plan);
  for (const office of [0, 1]) for (const e of ENTRIES) {
    const offices = new Map([['boss', office]]);
    const gear = new Map<string, DeskGear>([['boss', { [e.place]: e.shape }]]);
    const places = gearInOffices(l6.plan, dressing, offices, gear);
    assert.equal(places.length, 1, `${e.shape} in office ${office}`);
    const drawn = roomInstances(l6.plan, [], [], { offices: places }).gear;
    assert.deepEqual(drawn.map(g => g.shape), [e.shape]);
    // Inside the walls, and not into the bookcase behind the desk.
    const b = gearGeometry(e.shape).applyMatrix4(drawn[0].matrix);
    b.computeBoundingBox();
    const room = l6.plan.executive!.offices[office].bounds;
    const { min, max } = b.boundingBox!;
    assert.ok(min.x >= room.minX && max.x <= room.maxX && min.z >= room.minZ && max.z <= room.maxZ, `${e.shape}: ${min.x} ${max.x} ${min.z} ${max.z}`);
    const shelf = dressing.items.find(i => i.kind === 'bookcase' && i.office === office)!.footprint;
    assert.ok(max.x <= shelf.minX || max.z <= shelf.minZ, e.shape);
  }
});

test('the large desk and its lamp make room for the member\'s own; the other office, the screen and the shelf stay', () => {
  const l6 = planOffice({ level: 6 }, [{ id: 'boss', activity: 'working' as const, isSupervisor: true }], { zoneOf: () => 'desks' });
  const dressing = dressRoom(l6.plan);
  const desks = (d: typeof dressing) => d.items.filter(i => i.kind === 'execDesk').map(i => i.office);
  assert.deepEqual(desks(dressing), [0, 1]);
  const less = withoutExecDesks(dressing, new Set([1]));
  assert.deepEqual(desks(less), [0]);
  assert.equal(less.items.length, dressing.items.length - 1);
  assert.equal(less.glows.length, dressing.glows.length - 1);
  assert.equal(less.pieces, dressing.pieces);
  assert.equal(withoutExecDesks(dressing, new Set()), dressing, 'nothing made anew for nobody');
  const room = readFileSync(new URL('../../src/office3d/scene/Room.tsx', import.meta.url), 'utf8');
  assert.match(room, /withoutExecDesks\(dressing, new Set\(officeGear\.filter\(o => o\.gear\.deskset\)\.map\(o => o\.office\)\)\)/);
  assert.match(room, /<RoomShell [^>]*dressing=\{furnished\} \/>/);
  assert.match(room, /<RoomWingsShell dressing=\{furnished\} skipSolid \/>/);
});

test('what a profile holds is read key by key; anything unknown keeps the usual thing; the test switch likewise', () => {
  assert.equal(deskGearOf(null), null);
  assert.equal(deskGearOf({ top: { assetKey: 'top.shirt.red' }, chair: { assetKey: 'chair.throne.gold' } }), null);
  assert.deepEqual(deskGearOf({ chair: { assetKey: 'chair.modern.blue' }, monitor: { assetKey: 'chair.modern.blue' } }), { chair: 'chair-modern' });
  assert.equal(gearOverride({}), null);
  assert.deepEqual([...gearOverride({ __AO_OFFICE3D_LOOKS__: [{ agentId: 'a', equipment: { deskset: 'deskset.corner.oak', chair: 4 } }, { agentId: 'b' }, 7] })!], [['a', { deskset: 'desk-corner' }]]);
});
