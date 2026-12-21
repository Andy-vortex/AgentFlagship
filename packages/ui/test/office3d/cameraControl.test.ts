import assert from 'node:assert/strict';
import test from 'node:test';
import {
  DEFAULT_AZIMUTH, DEFAULT_POLAR, DEFAULT_TARGET, ORBIT_LIMITS, PAN_MARGIN,
  anglesOf, clampDistance, isNewCommand, clampTarget, orbitStep, panBounds, panStep, zoneView, zoomRange, zoomStep,
  type CameraCommand, type Vec3,
} from '../../src/office3d/logic/cameraControl.ts';
import { ZONE_IDS, planOfficeRoom, zoneBounds, type ZoneId } from '../../src/office3d/logic/officePlan.ts';

const T0 = planOfficeRoom({ level: 0 }, 2);
const HALL = planOfficeRoom({ level: 1 }, 4);
const TOP = planOfficeRoom({ level: 6 }, 4);
const DEG = Math.PI / 180;
const allFinite = (v: Vec3) => [v.x, v.y, v.z].every(Number.isFinite);
const close = (a: number, b: number, eps = 1e-9) => assert.ok(Math.abs(a - b) <= eps, `${a} ≉ ${b}`);

test('camera: the default view lies inside the turning limits of the design (25°–70° down, ±50°)', () => {
  assert.ok(DEFAULT_POLAR > ORBIT_LIMITS.minPolar && DEFAULT_POLAR < ORBIT_LIMITS.maxPolar);
  close(ORBIT_LIMITS.minPolar, 20 * DEG);
  close(ORBIT_LIMITS.maxPolar, 65 * DEG);
  close(ORBIT_LIMITS.maxAzimuth - DEFAULT_AZIMUTH, 50 * DEG);
  close(DEFAULT_AZIMUTH - ORBIT_LIMITS.minAzimuth, 50 * DEG);
});

test('camera: zone keys aim at the middle of each zone, closer than the whole-room view', () => {
  // The whole room framed the same way.
  const full = zoneView(
    { minX: -TOP.halfW, maxX: TOP.halfW, minZ: -TOP.halfD, maxZ: TOP.halfD },
    { aspect: 1.6, fovDeg: 30, range: zoomRange(1000) },
  )!.distance;
  const range = zoomRange(full);
  const targets = new Map<ZoneId, Vec3>();
  for (const zone of ZONE_IDS) {
    const b = zoneBounds(TOP, zone);
    assert.ok(b, zone);
    const view = zoneView(b, { aspect: 1.6, fovDeg: 30, range });
    assert.ok(view, zone);
    close(view.target.x, (b.minX + b.maxX) / 2);
    close(view.target.z, (b.minZ + b.maxZ) / 2);
    assert.ok(view.distance >= range.min && view.distance <= range.max, `${zone}: ${view.distance}`);
    assert.ok(view.distance < full, `${zone} is closer than the full view`);
    targets.set(zone, view.target);
  }
  // A different place for each zone.
  assert.equal(new Set([...targets.values()].map(t => `${t.x},${t.z}`)).size, ZONE_IDS.length);
  // The big desk area needs more distance than the small shop corner.
  const desks = zoneView(zoneBounds(TOP, 'desks')!, { aspect: 1.6, fovDeg: 30, range })!;
  const shop = zoneView(zoneBounds(TOP, 'shop')!, { aspect: 1.6, fovDeg: 30, range })!;
  assert.ok(desks.distance > shop.distance);
  // A narrow view (card open) backs off to keep the zone in the picture.
  const narrow = zoneView(zoneBounds(TOP, 'desks')!, { aspect: 0.8, fovDeg: 30, range })!;
  assert.ok(narrow.distance >= desks.distance);
});

test('camera: a locked zone has no bounds, and unusable input gives no view instead of NaN', () => {
  assert.equal(zoneBounds(T0, 'meeting'), null);
  const range = zoomRange(12);
  assert.equal(zoneView({ minX: NaN, maxX: 1, minZ: 0, maxZ: 1 }, { aspect: 1.5, fovDeg: 30, range }), null);
  assert.equal(zoneView({ minX: 0, maxX: Infinity, minZ: 0, maxZ: 1 }, { aspect: 1.5, fovDeg: 30, range }), null);
  const odd = zoneView(zoneBounds(T0, 'desks')!, { aspect: NaN, fovDeg: NaN, range, azimuth: NaN, polar: NaN });
  assert.ok(odd && allFinite(odd.target) && Number.isFinite(odd.distance));
  const zero = zoneView({ minX: 1, maxX: 1, minZ: 2, maxZ: 2 }, { aspect: 0, fovDeg: 0, range });
  assert.ok(zero && zero.distance === range.min);
});

test('camera: zoom has limits and steps stay inside them', () => {
  const range = zoomRange(12);
  assert.equal(range.min, 3.5);
  close(range.max, 16.2);
  assert.deepEqual(zoomRange(NaN), zoomRange(10));
  assert.deepEqual(zoomRange(-4), zoomRange(10));
  assert.equal(zoomRange(4).min, 4 * 0.45);
  assert.equal(clampDistance(1, range), range.min);
  assert.equal(clampDistance(1000, range), range.max);
  assert.equal(clampDistance(NaN, range), (range.min + range.max) / 2);
  assert.equal(clampDistance(NaN, range, 8), 8);
  assert.equal(clampDistance(Infinity, range), (range.min + range.max) / 2);
  assert.ok(zoomStep(10, 1, range) < 10);
  assert.ok(zoomStep(10, -1, range) > 10);
  let d = 10;
  for (let i = 0; i < 50; i++) d = zoomStep(d, 1, range);
  assert.equal(d, range.min);
  for (let i = 0; i < 50; i++) d = zoomStep(d, -1, range);
  assert.equal(d, range.max);
  assert.ok(Number.isFinite(zoomStep(NaN, 1, range)));
});

test('camera: the target never leaves the room, and NaN never gets through', () => {
  const b = panBounds(T0);
  // The default target is inside even the smallest room, so the framed default view is never pushed.
  assert.deepEqual(clampTarget(DEFAULT_TARGET, planOfficeRoom({ level: 0 }, 1)), { ...DEFAULT_TARGET });
  assert.deepEqual(b, { minX: -T0.halfW - PAN_MARGIN, maxX: T0.halfW + PAN_MARGIN, minZ: -T0.halfD - PAN_MARGIN, maxZ: T0.halfD + PAN_MARGIN });
  assert.deepEqual(clampTarget({ x: 100, y: 50, z: -100 }, T0), { x: b.maxX, y: 1.2, z: b.minZ });
  assert.deepEqual(clampTarget({ x: -1e9, y: -3, z: 1e9 }, T0), { x: b.minX, y: 0, z: b.maxZ });
  const inside = { x: 0.3, y: 0.4, z: -0.2 };
  assert.deepEqual(clampTarget(inside, T0), inside);
  assert.deepEqual(clampTarget({ x: NaN, y: NaN, z: NaN }, T0), { ...DEFAULT_TARGET });
  assert.deepEqual(clampTarget({ x: NaN, y: 0.5, z: Infinity }, T0, { x: 1, y: 0, z: 2 }), { x: 1, y: 0.5, z: 2 });
  // A broken room shrinks to the margin around the middle instead of producing NaN.
  const broken = clampTarget({ x: 9, y: 0.2, z: -9 }, { halfW: NaN, halfD: Infinity });
  assert.deepEqual(broken, { x: PAN_MARGIN, y: 0.2, z: -PAN_MARGIN });
});

test('camera: pan moves along the floor relative to the view and stops at the walls', () => {
  // Looking from +z (azimuth 0): right is +x, into the picture is -z.
  const t0 = { x: 0, y: 0.2, z: 0 };
  const right = panStep(t0, 0, 1, 0, HALL);
  close(right.x, 1); close(right.z, 0); close(right.y, 0.2);
  const ahead = panStep(t0, 0, 0, 1, HALL);
  close(ahead.x, 0); close(ahead.z, -1);
  // From +x (azimuth 90°): right is -z.
  const side = panStep(t0, Math.PI / 2, 1, 0, HALL);
  close(side.x, 0); close(side.z, -1);
  // Holding the key does not push the target out of the room.
  let t = t0;
  for (let i = 0; i < 100; i++) t = panStep(t, DEFAULT_AZIMUTH, 1, 1, HALL);
  const b = panBounds(HALL);
  assert.ok(t.x <= b.maxX && t.x >= b.minX && t.z <= b.maxZ && t.z >= b.minZ);
  assert.ok(allFinite(panStep(t0, NaN, NaN, 1, HALL)));
  assert.deepEqual(panStep(t0, NaN, NaN, NaN, HALL), t0);
});

test('camera: turning keeps the distance and stays inside the limits', () => {
  const start = { x: 5, y: 5.6, z: 6.6 };
  const r = Math.hypot(start.x, start.y, start.z);
  const turned = orbitStep(start, 10 * DEG, 0);
  close(Math.hypot(turned.x, turned.y, turned.z), r, 1e-9);
  close(anglesOf(turned).azimuth, anglesOf(start).azimuth + 10 * DEG, 1e-9);
  let o: Vec3 = start;
  for (let i = 0; i < 40; i++) o = orbitStep(o, 10 * DEG, 10 * DEG);
  const a = anglesOf(o);
  close(a.azimuth, ORBIT_LIMITS.maxAzimuth, 1e-9);
  close(a.polar, ORBIT_LIMITS.maxPolar, 1e-9);
  for (let i = 0; i < 40; i++) o = orbitStep(o, -10 * DEG, -10 * DEG);
  close(anglesOf(o).azimuth, ORBIT_LIMITS.minAzimuth, 1e-9);
  close(anglesOf(o).polar, ORBIT_LIMITS.minPolar, 1e-9);
  // Unusable offsets fall back to the default direction at the fallback distance.
  for (const bad of [{ x: NaN, y: 1, z: 1 }, { x: 0, y: 0, z: 0 }, { x: Infinity, y: 0, z: 0 }]) {
    const fixed = orbitStep(bad, NaN, NaN, ORBIT_LIMITS, 9);
    assert.ok(allFinite(fixed));
    close(Math.hypot(fixed.x, fixed.y, fixed.z), 9, 1e-9);
    close(anglesOf(fixed).azimuth, DEFAULT_AZIMUTH, 1e-9);
  }
});

test('camera: a command runs once; a rig mounted again does not replay the last one', () => {
  const cmd = (seq: number): CameraCommand => ({ seq, move: { kind: 'zoom', dir: 1 } });
  assert.equal(isNewCommand(null, 0), false);
  assert.equal(isNewCommand(undefined, 0), false);
  assert.equal(isNewCommand(cmd(1), 0), true, 'first command');
  assert.equal(isNewCommand(cmd(1), 1), false, 'already run');
  assert.equal(isNewCommand(cmd(2), 1), true, 'next command');
  // A rebuilt scene starts with lastSeq = the seq it found when mounted.
  const atMount = cmd(7);
  assert.equal(isNewCommand(atMount, atMount.seq), false, 'the old command is not replayed');
  assert.equal(isNewCommand(cmd(8), atMount.seq), true, 'the next press works');
  assert.equal(isNewCommand(cmd(NaN), 0), false);
  assert.equal(isNewCommand(cmd(3), NaN), true);
});
