import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import * as THREE from 'three';
import { zoneView, zoomRange } from '../../src/office3d/logic/cameraControl.ts';
import { contrastRatio, hexToRgb, luminance, type Rgb } from '../../src/office3d/logic/contrast.ts';
import { FURNITURE_MODELS, MADE_MODELS } from '../../src/office3d/logic/furniture.ts';
import { blockedCells } from '../../src/office3d/logic/furnitureGrid.ts';
import { SEAT_Y, planRoom } from '../../src/office3d/logic/layout.ts';
import {
  ZONE_IDS, createOfficePlanner, planOffice, planOfficeRoom, zoneBounds,
  type Bounds, type OfficeLevel, type OfficePlan, type PlanMember, type SeatInfo,
} from '../../src/office3d/logic/officePlan.ts';
import {
  DESK_TOP, DRAWN_FIXTURES, DRAWN_OBSTACLES, WALL_FACE, bareCells, dressRoom, dressRoomShared, dressingAreas, fitNameplate,
  roomFootprint, type DressArea, type DressItem,
} from '../../src/office3d/logic/roomDressing.ts';
import {
  C, DESK_TOP as SCENE_DESK_TOP, WALL_T, chairParts, mergeParts, placeMatrix, roomInstances, shellParts,
  type Part,
} from '../../src/office3d/scene/instancing.ts';
import { madeGeometry } from '../../src/office3d/scene/madeFurniture.ts';
import { roomPalette, shellMeshTint } from '../../src/office3d/scene/palette.ts';
import {
  RUG_CORE_Y, RUG_EDGE, WING, WING_DARK_EXEMPT, WING_FLOORS, itemParts, rugCoreColor, rugEdgeColor,
  wingGlassParts, wingGlowParts, wingSolidParts,
} from '../../src/office3d/scene/wingParts.ts';

const LEVELS: readonly OfficeLevel[] = [1, 2, 3, 4, 5, 6];
const LEVEL_PLANS: readonly OfficePlan[] = [
  planOfficeRoom({ level: 0 }, 2),
  planOfficeRoom({ level: 0 }, 3),
  planOfficeRoom({ level: 0 }, 4),
  ...LEVELS.map(level => planOfficeRoom({ level }, 4)),
];

const r3 = (v: number) => Math.round(v * 1000) / 1000;
const close = (a: number, b: number, eps = 1e-6, msg?: string) =>
  assert.ok(Math.abs(a - b) <= eps, `${msg ? `${msg}: ` : ''}${a} ≉ ${b} (eps=${eps})`);

function localBounds(b: Bounds, plan: OfficePlan): Bounds {
  return {
    minX: r3(b.minX - plan.origin.x),
    maxX: r3(b.maxX - plan.origin.x),
    minZ: r3(b.minZ - plan.origin.z),
    maxZ: r3(b.maxZ - plan.origin.z),
  };
}

function cellsOf(plan: OfficePlan, b: Bounds): Array<[number, number]> {
  const c0 = Math.max(0, Math.floor((b.minX - plan.origin.x) / plan.cell + 1e-6));
  const c1 = Math.min(plan.gridCols - 1, Math.ceil((b.maxX - plan.origin.x) / plan.cell - 1e-6) - 1);
  const r0 = Math.max(0, Math.floor((b.minZ - plan.origin.z) / plan.cell + 1e-6));
  const r1 = Math.min(plan.gridRows - 1, Math.ceil((b.maxZ - plan.origin.z) / plan.cell - 1e-6) - 1);
  const out: Array<[number, number]> = [];
  for (let r = r0; r <= r1; r++) for (let c = c0; c <= c1; c++) out.push([c, r]);
  return out;
}

function distToBounds(x: number, z: number, b: Bounds): number {
  const dx = x < b.minX ? b.minX - x : x > b.maxX ? x - b.maxX : 0;
  const dz = z < b.minZ ? b.minZ - z : z > b.maxZ ? z - b.maxZ : 0;
  return Math.hypot(dx, dz);
}

function tris(parts: readonly Part[]): number {
  let n = 0;
  for (const p of parts) {
    const idx = p.geometry.getIndex();
    n += idx ? idx.count / 3 : p.geometry.getAttribute('position').count / 3;
  }
  return n;
}

function disposeParts(parts: readonly Part[]): void {
  for (const p of parts) p.geometry.dispose();
}

function multiplySrgb(aHex: string, bHex: string): Rgb {
  const toLin = (c: number) => {
    const s = c / 255;
    return s <= 0.04045 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
  };
  const toSrgb = (l: number) => {
    const s = l <= 0.0031308 ? l * 12.92 : 1.055 * Math.pow(l, 1 / 2.4) - 0.055;
    return Math.round(Math.min(1, Math.max(0, s)) * 255);
  };
  const a = hexToRgb(aHex);
  const b = hexToRgb(bHex);
  return [0, 1, 2].map(i => toSrgb(toLin(a[i]) * toLin(b[i]))) as Rgb;
}

function hsl([r, g, b]: Rgb): { h: number; s: number; l: number } {
  const rn = r / 255;
  const gn = g / 255;
  const bn = b / 255;
  const max = Math.max(rn, gn, bn);
  const min = Math.min(rn, gn, bn);
  const l = (max + min) / 2;
  const d = max - min;
  if (d === 0) return { h: 0, s: 0, l };
  const s = d / (1 - Math.abs(2 * l - 1));
  let h: number;
  if (max === rn) h = ((gn - bn) / d + (gn < bn ? 6 : 0)) * 60;
  else if (max === gn) h = ((bn - rn) / d + 2) * 60;
  else h = ((rn - gn) / d + 4) * 60;
  return { h, s, l };
}

function pointInTriXZ(px: number, pz: number, a: THREE.Vector3, b: THREE.Vector3, c: THREE.Vector3): { hit: boolean; y: number } {
  const v0x = c.x - a.x;
  const v0z = c.z - a.z;
  const v1x = b.x - a.x;
  const v1z = b.z - a.z;
  const v2x = px - a.x;
  const v2z = pz - a.z;
  const dot00 = v0x * v0x + v0z * v0z;
  const dot01 = v0x * v1x + v0z * v1z;
  const dot02 = v0x * v2x + v0z * v2z;
  const dot11 = v1x * v1x + v1z * v1z;
  const dot12 = v1x * v2x + v1z * v2z;
  const denom = dot00 * dot11 - dot01 * dot01;
  if (Math.abs(denom) < 1e-12) return { hit: false, y: -Infinity };
  const inv = 1 / denom;
  const u = (dot11 * dot02 - dot01 * dot12) * inv;
  const v = (dot00 * dot12 - dot01 * dot02) * inv;
  const eps = 1e-4;
  if (u >= -eps && v >= -eps && u + v <= 1 + eps) {
    const y = a.y + u * (c.y - a.y) + v * (b.y - a.y);
    return { hit: true, y };
  }
  return { hit: false, y: -Infinity };
}

// 1
test('dressing: every new obstacle and fixture is drawn once, from its own bounds', () => {
  for (const plan of LEVEL_PLANS) {
    const dressing = dressRoom(plan);
    const expected: Array<{ kind: string; bounds: Bounds }> = [];
    for (const o of plan.obstacles) {
      for (const kind of DRAWN_OBSTACLES[o.what]) {
        expected.push({ kind, bounds: { minX: o.minX, maxX: o.maxX, minZ: o.minZ, maxZ: o.maxZ } });
      }
    }
    for (const f of plan.fixtures) {
      expected.push({ kind: DRAWN_FIXTURES[f.what], bounds: { minX: f.minX, maxX: f.maxX, minZ: f.minZ, maxZ: f.maxZ } });
    }
    const derivedKinds = new Set(['floor', 'doormat', 'notchWall', 'wallArt', 'doorPlate']);
    const actual = dressing.items.filter(it => !derivedKinds.has(it.kind));
    assert.equal(actual.length, expected.length, `L${plan.level} (${plan.rows} rows) item count`);
    for (let i = 0; i < expected.length; i++) {
      assert.equal(actual[i].kind, expected[i].kind, `L${plan.level} item ${i} kind`);
      assert.deepEqual(actual[i].source, expected[i].bounds, `L${plan.level} item ${i} source`);
      assert.deepEqual(actual[i].footprint, expected[i].bounds, `L${plan.level} item ${i} footprint`);
    }
  }
});

// 2
test('dressing: what stands on the floor stays inside its plan bounds, on cells no furniture may take', () => {
  assert.equal(WALL_FACE, WALL_T / 2 + 0.006);
  assert.equal(DESK_TOP, SCENE_DESK_TOP);
  for (const plan of LEVEL_PLANS) {
    const dressing = dressRoom(plan);
    const blocked = blockedCells(plan);
    const standing = dressing.items.filter(it => it.mount === 'solid' || it.mount === 'seat');
    for (const it of standing) {
      if (it.source) {
        assert.ok(it.footprint.minX >= it.source.minX - 1e-6, `${it.kind} minX`);
        assert.ok(it.footprint.maxX <= it.source.maxX + 1e-6, `${it.kind} maxX`);
        assert.ok(it.footprint.minZ >= it.source.minZ - 1e-6, `${it.kind} minZ`);
        assert.ok(it.footprint.maxZ <= it.source.maxZ + 1e-6, `${it.kind} maxZ`);
      }
      const cells = cellsOf(plan, it.footprint);
      assert.ok(cells.length > 0, `L${plan.level} ${it.kind} has cells`);
      for (const [c, r] of cells) {
        assert.equal(blocked[r * plan.gridCols + c], 1, `L${plan.level} ${it.kind} cell (${c},${r}) must be blocked`);
      }
    }
    for (const it of dressing.items.filter(i => i.mount === 'wall')) {
      assert.ok(it.depth <= 0.06 + 1e-9, `L${plan.level} ${it.kind} depth ${it.depth}`);
      assert.ok(it.y >= 0.45 - 1e-9, `L${plan.level} ${it.kind} y ${it.y}`);
    }
    for (const [name, anchor] of Object.entries(plan.anchors)) {
      for (const it of standing) {
        const d = distToBounds(anchor.x, anchor.z, it.footprint);
        assert.ok(d >= 0.15 - 1e-6, `L${plan.level} anchor ${name} too close to ${it.kind}: ${d}`);
      }
    }
  }
});

// 3
test('parts: every part stays inside its item, floors stay flat, only the umbrella reaches out overhead', () => {
  const checked = [
    planOfficeRoom({ level: 0 }, 2),
    planOfficeRoom({ level: 0 }, 3),
    planOfficeRoom({ level: 0 }, 4),
    planOfficeRoom({ level: 6 }, 4),
  ];
  const tol = 0.005;
  for (const plan of checked) {
    const dressing = dressRoom(plan);
    for (const it of dressing.items) {
      const { solid, glass } = itemParts(it);
      const all = [...solid, ...glass];
      for (const p of all) {
        const pos = p.geometry.getAttribute('position');
        for (let i = 0; i < pos.count; i++) {
          const vx = pos.getX(i);
          const vy = pos.getY(i);
          const vz = pos.getZ(i);
          const inXZ = vx >= it.footprint.minX - tol && vx <= it.footprint.maxX + tol
            && vz >= it.footprint.minZ - tol && vz <= it.footprint.maxZ + tol;
          if (it.mount === 'flat') {
            assert.ok(vy <= 0.012 + 1e-6, `L${plan.level} ${it.kind} flat y=${vy}`);
            assert.ok(inXZ, `L${plan.level} ${it.kind} flat vertex (${vx},${vz}) outside footprint`);
          } else if (it.mount === 'wall') {
            assert.ok(inXZ, `L${plan.level} ${it.kind} wall vertex (${vx},${vz}) outside footprint`);
          } else {
            assert.ok(inXZ || vy >= 0.95 - 1e-6, `L${plan.level} ${it.kind} vertex (${vx},${vy},${vz}) outside footprint`);
          }
        }
      }
      disposeParts(all);
    }
  }
});

// 4
test('seats: nobody sits on air — a seat top under every seat this block draws, at seat height', () => {
  const a = new THREE.Vector3();
  const b = new THREE.Vector3();
  const c = new THREE.Vector3();
  const e1 = new THREE.Vector3();
  const e2 = new THREE.Vector3();
  const n = new THREE.Vector3();
  for (const plan of LEVEL_PLANS) {
    const dressing = dressRoom(plan);
    const seatItems = dressing.items.filter(it => it.mount === 'seat');
    const seats = [
      ...(plan.meeting?.seats ?? []),
      ...(plan.meetingRoom?.seats ?? []),
      ...(plan.executive?.offices.map(o => o.seat) ?? []),
      ...(plan.terrace?.seats ?? []),
      ...(plan.lobby?.seats ?? []),
      ...plan.lounge.filter(s => s.z - plan.origin.z >= 7.2 - 1e-6),
    ];
    for (const s of seats) {
      const hits = seatItems.filter(
        it => s.x >= it.footprint.minX - 0.02 && s.x <= it.footprint.maxX + 0.02
          && s.z >= it.footprint.minZ - 0.02 && s.z <= it.footprint.maxZ + 0.02,
      );
      assert.equal(hits.length, 1, `L${plan.level} seat (${s.x},${s.z}) matched ${hits.length} seat items`);
      const it = hits[0];
      assert.ok(it.seatTop !== null);
      assert.ok(it.seatTop >= SEAT_Y + 0.05 - 1e-9 && it.seatTop <= SEAT_Y + 0.12 + 1e-9, `${it.kind} seatTop=${it.seatTop}`);

      let parts: Part[];
      if (it.kind === 'chair') {
        const mat = placeMatrix(it.x, 0, it.z, it.rotationY);
        parts = chairParts();
        for (const p of parts) p.geometry.applyMatrix4(mat);
      } else {
        const res = itemParts(it);
        disposeParts(res.glass);
        parts = res.solid;
      }

      let bestY = -Infinity;
      for (const p of parts) {
        const pos = p.geometry.getAttribute('position');
        const idx = p.geometry.getIndex();
        const triCount = idx ? idx.count / 3 : pos.count / 3;
        for (let t = 0; t < triCount; t++) {
          const i0 = idx ? idx.getX(t * 3) : t * 3;
          const i1 = idx ? idx.getX(t * 3 + 1) : t * 3 + 1;
          const i2 = idx ? idx.getX(t * 3 + 2) : t * 3 + 2;
          a.fromBufferAttribute(pos, i0);
          b.fromBufferAttribute(pos, i1);
          c.fromBufferAttribute(pos, i2);
          e1.subVectors(b, a);
          e2.subVectors(c, a);
          n.crossVectors(e1, e2);
          const len = n.length();
          if (len < 1e-12) continue;
          if (n.y / len < 0.9) continue;
          const res = pointInTriXZ(s.x, s.z, a, b, c);
          if (res.hit && res.y <= 0.5 && res.y > bestY) bestY = res.y;
        }
      }
      disposeParts(parts);
      assert.ok(Number.isFinite(bestY), `L${plan.level} ${it.kind} no seat top under (${s.x},${s.z})`);
      close(bestY, it.seatTop, 0.012, `L${plan.level} ${it.kind} seat top height`);
    }
  }
});

// 5
test('chairs: one per table seat, facing the table, back away from it, full size', () => {
  for (const plan of LEVEL_PLANS) {
    const dressing = dressRoom(plan);
    const chairs = dressing.items.filter(it => it.kind === 'chair');
    const expectedSeats = [
      ...(plan.meeting?.seats ?? []),
      ...(plan.meetingRoom?.seats ?? []),
      ...(plan.executive?.offices.map(o => o.seat) ?? []),
    ];
    assert.equal(chairs.length, expectedSeats.length, `L${plan.level} chair count`);
    for (let i = 0; i < expectedSeats.length; i++) {
      const ch = chairs[i];
      const s = expectedSeats[i];
      close(ch.x, s.x, 1e-6, `L${plan.level} chair ${i} x`);
      close(ch.z, s.z, 1e-6, `L${plan.level} chair ${i} z`);
      close(ch.rotationY, s.rotationY, 1e-9, `L${plan.level} chair ${i} rot`);
      assert.ok(ch.width >= 0.32 - 1e-6, `L${plan.level} chair ${i} width ${ch.width}`);
      assert.ok(ch.depth >= 0.30 - 1e-6, `L${plan.level} chair ${i} depth ${ch.depth}`);

      const parts = chairParts();
      let topPart = parts[0];
      let topY = -Infinity;
      for (const p of parts) {
        p.geometry.computeBoundingBox();
        const maxY = p.geometry.boundingBox!.max.y;
        if (maxY > topY) {
          topY = maxY;
          topPart = p;
        }
      }
      const center = new THREE.Vector3();
      topPart.geometry.boundingBox!.getCenter(center);
      center.applyMatrix4(placeMatrix(ch.x, 0, ch.z, ch.rotationY));
      disposeParts(parts);
      const dot = (center.x - s.x) * Math.sin(s.rotationY) + (center.z - s.z) * Math.cos(s.rotationY);
      assert.ok(dot < 0, `L${plan.level} chair ${i} back must be behind seat, dot=${dot}`);
    }
  }
});

// 6
test('building: L5 is an L — no floor, slab or back wall over the missing corner; one rectangle elsewhere, unchanged', () => {
  for (const plan of LEVEL_PLANS) {
    const fp = roomFootprint(plan);
    if (plan.level === 5) {
      assert.equal(fp.length, 2);
      const area = fp.reduce((sum, b) => sum + (b.maxX - b.minX) * (b.maxZ - b.minZ), 0);
      close(area, 12 * 11.2 - 2.4 * 4.8, 1e-6, 'L5 area');
      const outsideBounds = plan.outside.map(o => ({
        minX: plan.origin.x + o.col * plan.cell,
        maxX: plan.origin.x + (o.col + o.cols) * plan.cell,
        minZ: plan.origin.z + o.row * plan.cell,
        maxZ: plan.origin.z + (o.row + o.rows) * plan.cell,
      }));
      for (const ob of outsideBounds) {
        for (const r of fp) {
          const ox = Math.min(r.maxX, ob.maxX) - Math.max(r.minX, ob.minX);
          const oz = Math.min(r.maxZ, ob.maxZ) - Math.max(r.minZ, ob.minZ);
          assert.ok(ox <= 1e-6 || oz <= 1e-6, 'L5 footprint overlaps outside');
        }
      }
      const parts = shellParts(plan, fp);
      for (const p of parts) {
        const pos = p.geometry.getAttribute('position');
        for (let i = 0; i < pos.count; i++) {
          const vx = pos.getX(i);
          const vz = pos.getZ(i);
          for (const ob of outsideBounds) {
            const insideNotch = vx > ob.minX + 0.1 && vx < ob.maxX - 0.1 && vz > ob.minZ + 0.1 && vz < ob.maxZ - 0.1;
            assert.ok(!insideNotch, `L5 shell vertex (${vx},${vz}) inside missing corner`);
          }
        }
      }
      disposeParts(parts);
    } else {
      assert.equal(fp.length, 1, `L${plan.level} single rect`);
      close(fp[0].minX, -plan.halfW, 1e-9);
      close(fp[0].maxX, plan.halfW, 1e-9);
      close(fp[0].minZ, -plan.halfD, 1e-9);
      close(fp[0].maxZ, plan.halfD, 1e-9);

      const a = shellParts(plan);
      const b = shellParts(plan, fp);
      assert.equal(b.length, a.length, `L${plan.level} shell part count`);
      for (let i = 0; i < a.length; i++) {
        const pa = a[i].geometry.getAttribute('position');
        const pb = b[i].geometry.getAttribute('position');
        assert.equal(pb.count, pa.count);
        for (let k = 0; k < pa.array.length; k++) {
          close(pb.array[k], pa.array[k], 1e-9, `L${plan.level} shell part ${i} attr ${k}`);
        }
      }
      disposeParts(a);
      disposeParts(b);
    }
  }
  for (const n of [1, 4, 12]) {
    const plan = planRoom(n);
    const rect: Bounds = { minX: -plan.halfW, maxX: plan.halfW, minZ: -plan.halfD, maxZ: plan.halfD };
    const a = shellParts(plan);
    const b = shellParts(plan, [rect]);
    assert.equal(b.length, a.length);
    for (let i = 0; i < a.length; i++) {
      const pa = a[i].geometry.getAttribute('position');
      const pb = b[i].geometry.getAttribute('position');
      assert.equal(pb.count, pa.count);
      for (let k = 0; k < pa.array.length; k++) {
        close(pb.array[k], pa.array[k], 1e-9, `planRoom(${n}) part ${i} attr ${k}`);
      }
    }
    disposeParts(a);
    disposeParts(b);
  }
});

// 7
test('areas: every new area is furnished — kinds and floor cover', () => {
  const MIN_KINDS: Partial<Record<DressArea, number>> = {
    collab: 4,
    loungeWing: 4,
    meetingRoom: 7,
    terrace: 6,
    lobby: 6,
    executive: 6,
  };
  for (const plan of LEVEL_PLANS) {
    const dressing = dressRoom(plan);
    const areas = dressingAreas(plan);
    const outsideBounds = plan.outside.map(o => ({
      minX: plan.origin.x + o.col * plan.cell,
      maxX: plan.origin.x + (o.col + o.cols) * plan.cell,
      minZ: plan.origin.z + o.row * plan.cell,
      maxZ: plan.origin.z + (o.row + o.rows) * plan.cell,
    }));
    for (const a of areas) {
      const minK = MIN_KINDS[a.area];
      if (minK === undefined) continue;
      const inArea = dressing.items.filter(it => it.area === a.area && it.office === a.office);
      const kinds = new Set(inArea.map(it => it.kind));
      assert.ok(kinds.size >= minK, `L${plan.level} ${a.area}[${a.office}] kinds ${kinds.size} < ${minK} (${[...kinds].join(',')})`);

      const coverItems = dressing.items.filter(it => it.mount === 'flat' || it.mount === 'solid' || it.mount === 'seat');
      let total = 0;
      let covered = 0;
      for (let x = a.bounds.minX + 0.05; x < a.bounds.maxX - 1e-6; x += 0.1) {
        for (let z = a.bounds.minZ + 0.05; z < a.bounds.maxZ - 1e-6; z += 0.1) {
          if (outsideBounds.some(o => x >= o.minX && x <= o.maxX && z >= o.minZ && z <= o.maxZ)) continue;
          total++;
          if (coverItems.some(it => x >= it.footprint.minX && x <= it.footprint.maxX && z >= it.footprint.minZ && z <= it.footprint.maxZ)) {
            covered++;
          }
        }
      }
      assert.ok(total > 0 && covered / total >= 0.7, `L${plan.level} ${a.area}[${a.office}] cover ${(covered / total).toFixed(3)} < 0.7`);
    }
  }
});

// 8
test('levels only add: what is drawn at a level is drawn at the same place one level up', () => {
  const chain: OfficePlan[] = [
    planOfficeRoom({ level: 0 }, 4),
    ...LEVELS.map(level => planOfficeRoom({ level }, 4)),
  ];
  const keyOf = (it: DressItem, plan: OfficePlan) => {
    const lb = localBounds(it.footprint, plan);
    return `${it.kind}|${lb.minX},${lb.maxX},${lb.minZ},${lb.maxZ}`;
  };
  for (let i = 0; i + 1 < chain.length; i++) {
    const prev = chain[i];
    const next = chain[i + 1];
    const prevD = dressRoom(prev);
    const nextD = dressRoom(next);
    const nextKeys = new Set(nextD.items.map(it => keyOf(it, next)));
    for (const it of prevD.items) {
      const k = keyOf(it, prev);
      if (nextKeys.has(k)) continue;
      const allowed =
        (prev.level === 1 && next.level === 2 && it.kind === 'floor' && (it.area === 'collab' || (it.area === 'hall' && (it.variant === 1 || it.variant === 3))))
        || (prev.level === 4 && next.level === 5 && it.kind === 'shopCounter')
        || (prev.level === 5 && next.level === 6 && it.kind === 'notchWall');
      assert.ok(allowed, `L${prev.level} -> L${next.level} lost ${k} (area=${it.area}, variant=${it.variant})`);
    }
  }
});

// 9
test('budgets: geometry at L6 and at L0', () => {
  const manifestPath = path.resolve(import.meta.dirname, '../../public/models/ASSETS.json');
  const manifest = JSON.parse(fs.readFileSync(manifestPath, 'utf8')) as { files: Array<{ file: string; triangles: number | null }> };
  const modelTris = new Map<string, number>();
  for (const f of manifest.files) {
    if (typeof f.triangles === 'number') modelTris.set(f.file, f.triangles);
  }
  const chParts = chairParts();
  const chairTris = tris(chParts);
  disposeParts(chParts);

  const l6 = dressRoom(planOfficeRoom({ level: 6 }, 4));
  const solid6 = wingSolidParts(l6);
  const glass6 = wingGlassParts(l6);
  const glow6 = wingGlowParts(l6);
  const allowedBuckets = new Set(['0.9|c|r', '0.9|-|r', '0.9|-|-']);
  for (const p of solid6) {
    const key = `${p.roughness}|${p.cast ? 'c' : '-'}|${p.receive ? 'r' : '-'}`;
    assert.ok(allowedBuckets.has(key), `unexpected solid part material bucket ${key}`);
  }
  const allowedModels = new Set(['plantSmall2', 'computerScreen', 'bear']);
  const teddyGeo = madeGeometry(MADE_MODELS.teddy);
  const teddyTris = teddyGeo.index ? teddyGeo.index.count / 3 : teddyGeo.getAttribute('position').count / 3;
  teddyGeo.dispose();
  let pieceTris6 = 0;
  for (const piece of l6.pieces) {
    assert.ok(allowedModels.has(piece.model), `unexpected piece model ${piece.model}`);
    const t = piece.model === 'bear' ? teddyTris : modelTris.get(`furniture/${piece.model}.glb`);
    assert.ok(typeof t === 'number', `missing triangles for ${piece.model}`);
    pieceTris6 += t;
  }
  const chairs6 = l6.items.filter(it => it.kind === 'chair').length;
  const total6 = tris(solid6) + tris(glass6) + tris(glow6) + chairs6 * chairTris + pieceTris6;
  assert.ok(total6 <= 12000, `L6 total triangles ${total6} > 12000`);

  const solidGroups = mergeParts(solid6);
  const glassGroups = mergeParts(glass6);
  const glowGroups = mergeParts(glow6);
  assert.ok(solidGroups.length <= 3, `L6 solid merged groups ${solidGroups.length} > 3`);
  assert.equal(glassGroups.length, 1, 'L6 glass merged groups');
  assert.equal(glowGroups.length, 1, 'L6 glow merged groups');
  for (const g of [...solidGroups, ...glassGroups, ...glowGroups]) g.geometry.dispose();

  for (const rows of [2, 3, 4]) {
    const l0 = dressRoom(planOfficeRoom({ level: 0 }, rows));
    const s0 = wingSolidParts(l0);
    const g0 = wingGlassParts(l0);
    const l0Glow = wingGlowParts(l0);
    assert.equal(g0.length, 0, `L0 ${rows} rows glass empty`);
    assert.equal(l0Glow.length, 0, `L0 ${rows} rows glow empty`);
    assert.equal(l0.pieces.length, 0, `L0 ${rows} rows pieces empty`);
    const t0 = tris(s0);
    assert.ok(t0 <= 1000, `L0 ${rows} rows triangles ${t0} > 1000`);
    disposeParts(s0);
  }

  for (const file of ['wingParts.ts', 'RoomWings.tsx']) {
    const src = fs.readFileSync(path.resolve(import.meta.dirname, `../../src/office3d/scene/${file}`), 'utf8');
    for (const forbidden of ['pointLight', 'PointLight', 'SpotLight']) {
      assert.ok(!src.includes(forbidden), `${file} must not contain ${forbidden}`);
    }
  }
});

// 10
test('colours: floors read apart from the wood in both themes, furniture readable in dark, nothing glaring', () => {
  const light = roomPalette('light');
  const dark = roomPalette('dark');
  const lightWood = hexToRgb(light.floor);
  const lightWoodHsl = hsl(lightWood);
  const darkFloor = hexToRgb(dark.floor);
  const darkWallLum = luminance(multiplySrgb(C.wall, dark.shellTint));

  for (const col of WING_FLOORS) {
    const rgb = hexToRgb(col);
    const crLight = contrastRatio(rgb, lightWood);
    const h = hsl(rgb);
    const hueDiff = Math.min(Math.abs(h.h - lightWoodHsl.h), 360 - Math.abs(h.h - lightWoodHsl.h));
    assert.ok(
      crLight >= 1.25 || (hueDiff >= 40 && h.s >= 0.15),
      `light floor ${col} too close to wood (cr=${crLight.toFixed(2)}, dHue=${hueDiff.toFixed(1)}, s=${h.s.toFixed(2)})`,
    );
    const tinted = multiplySrgb(col, dark.shellTint);
    const crDark = contrastRatio(tinted, darkFloor);
    assert.ok(crDark >= 1.5 && crDark <= 3.5, `dark floor ${col} contrast ${crDark.toFixed(2)} outside [1.5, 3.5]`);
    assert.ok(luminance(tinted) <= darkWallLum + 1e-6, `dark floor ${col} brighter than dark wall`);
  }

  const exempt = new Set<string>(WING_DARK_EXEMPT);
  const usedC = [C.wall, C.wallCap, C.skirting, C.frame, C.wood, C.fabric, C.fabricDark, C.board, C.boardEdge, C.boardWait, C.mug, ...C.note];
  const allColors = [...Object.values(WING), ...usedC];
  for (const col of allColors) {
    if (exempt.has(col)) continue;
    const tinted = multiplySrgb(col, dark.shellTint);
    const cr = contrastRatio(tinted, darkFloor);
    assert.ok(cr >= 1.6, `dark furniture colour ${col} contrast ${cr.toFixed(2)} < 1.6`);
  }

  const l6 = dressRoom(planOfficeRoom({ level: 6 }, 4));
  for (const it of l6.items.filter(i => i.kind === 'floor' || i.kind === 'doormat')) {
    const { solid, glass } = itemParts(it);
    for (const p of solid) {
      const tint = shellMeshTint(dark, { roughness: p.roughness, castShadow: p.cast, receiveShadow: p.receive });
      assert.equal(tint, dark.shellTint, `floor ${it.kind} must receive shellTint`);
    }
    disposeParts([...solid, ...glass]);
  }
});

// 11
test('positions come from the plan: a moved plan gives moved things', () => {
  const dx = 1.3;
  const dz = -0.7;
  const base = planOfficeRoom({ level: 6 }, 4);
  const shiftObj = (v: unknown): unknown => {
    if (Array.isArray(v)) return v.map(shiftObj);
    if (v && typeof v === 'object') {
      const rec = v as Record<string, unknown>;
      const out: Record<string, unknown> = {};
      for (const [k, val] of Object.entries(rec)) out[k] = shiftObj(val);
      if (typeof out.x === 'number' && typeof out.z === 'number') {
        out.x = out.x + dx;
        out.z = out.z + dz;
      }
      if (typeof out.minX === 'number' && typeof out.maxX === 'number' && typeof out.minZ === 'number' && typeof out.maxZ === 'number') {
        out.minX = out.minX + dx;
        out.maxX = out.maxX + dx;
        out.minZ = out.minZ + dz;
        out.maxZ = out.maxZ + dz;
      }
      return out;
    }
    return v;
  };
  const moved = shiftObj(base) as OfficePlan;
  const a = dressRoom(base);
  const b = dressRoom(moved);
  assert.equal(b.items.length, a.items.length);
  for (let i = 0; i < a.items.length; i++) {
    assert.equal(b.items[i].kind, a.items[i].kind);
    close(b.items[i].x, a.items[i].x + dx, 1e-6, `item ${i} x`);
    close(b.items[i].z, a.items[i].z + dz, 1e-6, `item ${i} z`);
    close(b.items[i].footprint.minX, a.items[i].footprint.minX + dx, 1e-6, `item ${i} minX`);
    close(b.items[i].footprint.maxX, a.items[i].footprint.maxX + dx, 1e-6, `item ${i} maxX`);
    close(b.items[i].footprint.minZ, a.items[i].footprint.minZ + dz, 1e-6, `item ${i} minZ`);
    close(b.items[i].footprint.maxZ, a.items[i].footprint.maxZ + dz, 1e-6, `item ${i} maxZ`);
  }
  assert.equal(b.glows.length, a.glows.length);
  for (let i = 0; i < a.glows.length; i++) {
    close(b.glows[i].x, a.glows[i].x + dx, 1e-6, `glow ${i} x`);
    close(b.glows[i].z, a.glows[i].z + dz, 1e-6, `glow ${i} z`);
  }
  assert.equal(b.pieces.length, a.pieces.length);
  for (let i = 0; i < a.pieces.length; i++) {
    close(b.pieces[i].at.x, a.pieces[i].at.x + dx, 1e-6, `piece ${i} x`);
    close(b.pieces[i].at.z, a.pieces[i].at.z + dz, 1e-6, `piece ${i} z`);
  }
  assert.ok(a.nameplate && b.nameplate);
  close(b.nameplate.x, a.nameplate.x + dx, 1e-6, 'nameplate x');
  close(b.nameplate.z, a.nameplate.z + dz, 1e-6, 'nameplate z');
});

// 12
test('instances: empty desks get a desk, a dark screen and a pushed-in chair, nothing else', () => {
  const members: PlanMember[] = Array.from({ length: 8 }, (_, i) => ({ id: `m${i}`, activity: 'working' }));
  const layout = planOffice({ level: 1 }, members);
  const { plan, desks } = layout;
  assert.equal(plan.emptyDesks.length, 12);

  const base = roomInstances(plan, desks, []);
  const same = roomInstances(plan, desks, [], {});
  assert.equal(same.models.length, base.models.length);
  for (let i = 0; i < base.models.length; i++) {
    assert.equal(same.models[i].key, base.models[i].key);
    assert.equal(same.models[i].matrices.length, base.models[i].matrices.length);
    for (let j = 0; j < base.models[i].matrices.length; j++) {
      assert.deepEqual([...same.models[i].matrices[j].elements], [...base.models[i].matrices[j].elements]);
    }
  }
  assert.equal(same.chairs.length, base.chairs.length);
  assert.equal(same.screens.length, base.screens.length);

  const extraChair = placeMatrix(1.25, 0, 2.5, Math.PI / 2);
  const withEmpty = roomInstances(plan, desks, [], { emptyDesks: plan.emptyDesks, chairs: [extraChair] });
  const countModel = (inst: ReturnType<typeof roomInstances>, model: string) =>
    inst.models.filter(m => m.model === model).reduce((s, m) => s + m.matrices.length, 0);

  assert.equal(countModel(withEmpty, FURNITURE_MODELS.desk), countModel(base, FURNITURE_MODELS.desk) + 12);
  assert.equal(countModel(withEmpty, FURNITURE_MODELS.computerScreen), countModel(base, FURNITURE_MODELS.computerScreen) + 12);
  assert.equal(withEmpty.screens.length, base.screens.length + 12);
  for (let i = 0; i < base.screens.length; i++) {
    assert.deepEqual([...withEmpty.screens[i].elements], [...base.screens[i].elements]);
  }
  assert.equal(withEmpty.chairs.length, base.chairs.length + 13);
  const pos = new THREE.Vector3();
  for (let i = 0; i < plan.emptyDesks.length; i++) {
    pos.setFromMatrixPosition(withEmpty.chairs[base.chairs.length + i]);
    close(pos.x, plan.emptyDesks[i].x, 1e-6, `empty desk chair ${i} x`);
    close(pos.z, plan.emptyDesks[i].z + 0.34, 1e-6, `empty desk chair ${i} z`);
  }
  assert.deepEqual([...withEmpty.chairs[withEmpty.chairs.length - 1].elements], [...extraChair.elements]);

  for (const unchanged of [
    FURNITURE_MODELS.computerKeyboard,
    FURNITURE_MODELS.computerMouse,
    FURNITURE_MODELS.laptop,
    FURNITURE_MODELS.books,
    FURNITURE_MODELS.lampRoundTable,
  ]) {
    assert.equal(countModel(withEmpty, unchanged), countModel(base, unchanged), unchanged);
  }
  assert.equal(withEmpty.deskMugs.length, base.deskMugs.length);
  assert.equal(withEmpty.roomMugs.length, base.roomMugs.length);
  assert.equal(withEmpty.bulbs.length, base.bulbs.length);
});

// 13
test("nameplate: the world's name, shortened to fit", () => {
  assert.deepEqual(fitNameplate(''), { text: 'AgentFlagship', px: 32 });
  assert.deepEqual(fitNameplate('   '), { text: 'AgentFlagship', px: 32 });
  assert.deepEqual(fitNameplate('三楼小组'), { text: '三楼小组', px: 56 });
  assert.deepEqual(fitNameplate('12345678'), { text: '12345678', px: 44 });
  assert.deepEqual(fitNameplate('123456789012'), { text: '123456789012', px: 32 });
  assert.deepEqual(fitNameplate('12345678901234567890'), { text: '123456789012…', px: 32 });
  assert.deepEqual(fitNameplate('🐱🐱🐱🐱🐱'), { text: '🐱🐱🐱🐱🐱', px: 44 });
});

// 14
test('door plates: one per executive office, on its corridor wall beside the door', () => {
  for (const plan of LEVEL_PLANS) {
    const plates = dressRoom(plan).items.filter(it => it.kind === 'doorPlate');
    if (plan.level < 6) {
      assert.equal(plates.length, 0, `L${plan.level} should have no door plates`);
      continue;
    }
    assert.equal(plates.length, 2);
    for (const p of plates) {
      assert.ok(p.source, 'door plate has wall source');
      assert.ok(p.z >= p.source.minZ + 0.1 - 1e-6 && p.z <= p.source.maxZ - 0.1 + 1e-6, `plate z ${p.z} in [${p.source.minZ}, ${p.source.maxZ}]`);
      close(p.x, p.source.minX - 0.015, 1e-6, 'plate x');
      assert.ok(p.y >= 0.6 && p.y <= 0.85, `plate y ${p.y}`);
    }
  }
});

// 15
test('executive offices: the office number and the seat drawn are the same room', () => {
  const members: PlanMember[] = Array.from({ length: 8 }, (_, i) => ({
    id: `m0${i}`,
    activity: 'working',
  }));
  const seats = new Map<string, SeatInfo>([
    ['m00', { hint: 'exec', rank: 1 }],
    ['m01', { hint: 'exec', rank: 2 }],
  ]);
  const res = planOffice({ level: 6 }, members, { seats });
  assert.equal(res.offices.get('m00'), 0);
  assert.equal(res.offices.get('m01'), 1);
  for (const id of ['m00', 'm01']) {
    const idx = res.offices.get(id)!;
    assert.deepEqual(res.spots.get(id), res.plan.executive!.offices[idx].seat);
  }
  const planner = createOfficePlanner();
  const a = planner({ level: 6 }, members, seats);
  const b = planner({ level: 6 }, members, seats);
  assert.deepEqual([...a.offices.entries()], [...b.offices.entries()]);
  for (const id of ['m00', 'm01']) {
    assert.deepEqual(b.spots.get(id), a.spots.get(id));
  }
});

// 16
test('seats: every new seat faces the way the plan says', () => {
  const H = Math.PI / 2;
  const PI = Math.PI;
  for (const lv of [2, 3, 4, 5, 6] as const) {
    const p = planOfficeRoom({ level: lv }, 4);
    const wingLounge = p.lounge.slice(3, 8);
    assert.equal(wingLounge.length, 5);
    for (let i = 0; i < 4; i++) close(wingLounge[i].rotationY, 0, 1e-9, `L${lv} longSofa ${i}`);
    close(wingLounge[4].rotationY, H, 1e-9, `L${lv} armchair`);
    const collabExpected = [0, 0, H, -H, PI, PI];
    p.meeting!.seats.forEach((s, i) => close(s.rotationY, collabExpected[i], 1e-9, `L${lv} collab ${i}`));
    if (lv >= 3) {
      const mrExpected = [0, H, H, H, -H, -H, -H, PI];
      p.meetingRoom!.seats.forEach((s, i) => close(s.rotationY, mrExpected[i], 1e-9, `L${lv} meetingRoom ${i}`));
    }
    if (lv >= 4) {
      p.terrace!.seats.forEach((s, i) => close(s.rotationY, 0, 1e-9, `L${lv} terrace ${i}`));
    }
    if (lv >= 5) {
      p.lobby!.seats.forEach((s, i) => close(s.rotationY, -H, 1e-9, `L${lv} lobby ${i}`));
      close(p.lobby!.entrance.rotationY, PI, 1e-9, `L${lv} entrance`);
    }
    if (lv === 6) {
      p.executive!.offices.forEach((o, i) => close(o.seat.rotationY, 0, 1e-9, `L${lv} exec ${i}`));
    }
  }
});

// 17
test('no big bare floor: the largest stretch of empty boards stays small at every level', () => {
  for (const lv of LEVELS) {
    const plan = planOfficeRoom({ level: lv }, 4);
    const stats = bareCells(plan, dressRoom(plan));
    assert.ok(stats.largest <= 16, `L${lv} largest bare patch ${stats.largest} > 16`);
    assert.ok(stats.total <= 60, `L${lv} total bare cells ${stats.total} > 60`);
  }
});

// 18
test('camera: the terrace view frames its furnished middle, the lobby view reaches the front door', () => {
  for (const lv of [4, 5, 6] as const) {
    const plan = planOfficeRoom({ level: lv }, 4);
    const tb = zoneBounds(plan, 'terrace')!;
    const raw = plan.zones.terrace!.bounds;
    close(tb.minZ, raw.minZ, 1e-9);
    close(tb.maxZ, raw.maxZ, 1e-9);
    assert.ok(tb.minX >= raw.minX - 1e-9 && tb.maxX <= raw.maxX + 1e-9);
    assert.ok(tb.maxX - tb.minX <= 7.0 + 1e-9, `L${lv} terrace width ${tb.maxX - tb.minX}`);
    for (const t of [...plan.fixtures.filter(f => f.what === 'bench'), ...plan.obstacles.filter(o => o.what === 'terraceTable')]) {
      assert.ok(t.minX >= tb.minX - 1e-9 && t.maxX <= tb.maxX + 1e-9, `L${lv} terrace contains ${t.what}`);
    }
    const full = zoneView(
      { minX: -plan.halfW, maxX: plan.halfW, minZ: -plan.halfD, maxZ: plan.halfD },
      { aspect: 1.6, fovDeg: 30, range: zoomRange(1000) },
    )!.distance;
    const range = zoomRange(full);
    const dFramed = zoneView(tb, { aspect: 1.6, fovDeg: 30, range })!.distance;
    const dRaw = zoneView(raw, { aspect: 1.6, fovDeg: 30, range })!.distance;
    assert.ok(dFramed <= dRaw * 0.8, `L${lv} terrace framed ${dFramed} vs raw ${dRaw}`);
  }
  for (const lv of [5, 6] as const) {
    const plan = planOfficeRoom({ level: lv }, 4);
    const lb = zoneBounds(plan, 'lobby')!;
    close(lb.maxZ, plan.origin.z + plan.halfD * 2, 1e-9, `L${lv} lobby maxZ`);
    const ent = plan.lobby!.entrance;
    assert.ok(ent.x >= lb.minX && ent.x <= lb.maxX && ent.z >= lb.minZ && ent.z <= lb.maxZ);
    const sc = plan.obstacles.find(o => o.what === 'shopCounter')!;
    assert.ok(sc.minX >= lb.minX - 1e-9 && sc.maxX <= lb.maxX + 1e-9 && sc.minZ >= lb.minZ - 1e-9 && sc.maxZ <= lb.maxZ + 1e-9);
  }
  for (const plan of LEVEL_PLANS) {
    for (const id of ZONE_IDS) {
      if (id === 'terrace' && plan.level >= 4) continue;
      if (id === 'lobby' && plan.level >= 5) continue;
      assert.deepEqual(zoneBounds(plan, id), plan.zones[id]?.bounds ?? null, `L${plan.level} ${id}`);
    }
  }
});

// 19
test('dressing: the view keeps one dressing while only people change', () => {
  const planner = createOfficePlanner();
  const makeMembers = (count: number, resting: number): PlanMember[] =>
    Array.from({ length: count }, (_, i) => ({ id: `m${i}`, activity: i < resting ? 'resting' : 'working' }));
  const p1 = planner({ level: 6 }, makeMembers(8, 0)).plan;
  const p2 = planner({ level: 6 }, makeMembers(8, 3)).plan;
  const p3 = planner({ level: 6 }, makeMembers(10, 3)).plan;
  assert.notEqual(p1, p2);
  assert.notEqual(p2, p3);
  assert.notEqual(p1, p3);

  const d1 = dressRoomShared(p1);
  const d2 = dressRoomShared(p2);
  const d3 = dressRoomShared(p3);
  assert.equal(d2, d1);
  assert.equal(d3, d1);
  assert.deepEqual(d3, dressRoom(p3));

  const pL4 = planOfficeRoom({ level: 4 }, 4);
  const dL4 = dressRoomShared(pL4);
  assert.notEqual(dL4, d1);
  assert.deepEqual(dL4, dressRoom(pL4));

  const dBack = dressRoomShared(p3);
  assert.deepEqual(dBack, dressRoom(p3));
});

// 20
test('seats: sofas and benches have their back behind the sitter', () => {
  const kinds = new Set(['longSofa', 'armchair', 'waitingSofa', 'bench']);
  const center = new THREE.Vector3();
  for (const plan of LEVEL_PLANS) {
    if (plan.level < 2) continue;
    const dressing = dressRoom(plan);
    const allSeats = [
      ...plan.lounge,
      ...(plan.terrace?.seats ?? []),
      ...(plan.lobby?.seats ?? []),
    ];
    const items = dressing.items.filter(it => kinds.has(it.kind));
    for (const it of items) {
      const { solid, glass } = itemParts(it);
      disposeParts(glass);
      assert.ok(solid.length > 0, `L${plan.level} ${it.kind} has solid parts`);
      let backPart = solid[0];
      let maxY = -Infinity;
      for (const p of solid) {
        p.geometry.computeBoundingBox();
        const y = p.geometry.boundingBox!.max.y;
        if (y > maxY) {
          maxY = y;
          backPart = p;
        }
      }
      backPart.geometry.boundingBox!.getCenter(center);
      disposeParts(solid);

      const matched = allSeats.filter(
        s => s.x >= it.footprint.minX - 0.02 && s.x <= it.footprint.maxX + 0.02
          && s.z >= it.footprint.minZ - 0.02 && s.z <= it.footprint.maxZ + 0.02,
      );
      assert.ok(matched.length >= 1, `L${plan.level} ${it.kind} has at least one seat`);
      const sinR = Math.sin(it.rotationY);
      const cosR = Math.cos(it.rotationY);
      for (const s of matched) {
        const dot = (center.x - s.x) * sinR + (center.z - s.z) * cosR;
        assert.ok(dot < 0, `L${plan.level} ${it.kind} back (${center.x.toFixed(3)},${center.z.toFixed(3)}) must be behind seat (${s.x},${s.z}), dot=${dot}`);
      }
    }
  }
});

// 21
test('whiteboard: the meeting room board is a whiteboard on its back too', () => {
  const a = new THREE.Vector3();
  const b = new THREE.Vector3();
  const c = new THREE.Vector3();
  const e1 = new THREE.Vector3();
  const e2 = new THREE.Vector3();
  const n = new THREE.Vector3();
  for (const plan of LEVEL_PLANS) {
    if (plan.level < 3) continue;
    const boards = dressRoom(plan).items.filter(it => it.kind === 'roomBoard');
    assert.ok(boards.length >= 1, `L${plan.level} has a roomBoard`);
    for (const it of boards) {
      const { solid, glass } = itemParts(it);
      disposeParts(glass);
      const fx = Math.sin(it.rotationY);
      const fz = Math.cos(it.rotationY);
      let whiteArea = 0;
      const backColors = new Set<string>();
      for (const p of solid) {
        const pos = p.geometry.getAttribute('position');
        const idx = p.geometry.getIndex();
        const triCount = idx ? idx.count / 3 : pos.count / 3;
        for (let t = 0; t < triCount; t++) {
          const i0 = idx ? idx.getX(t * 3) : t * 3;
          const i1 = idx ? idx.getX(t * 3 + 1) : t * 3 + 1;
          const i2 = idx ? idx.getX(t * 3 + 2) : t * 3 + 2;
          a.fromBufferAttribute(pos, i0);
          b.fromBufferAttribute(pos, i1);
          c.fromBufferAttribute(pos, i2);
          e1.subVectors(b, a);
          e2.subVectors(c, a);
          n.crossVectors(e1, e2);
          const len = n.length();
          if (len < 1e-12) continue;
          const ndot = (n.x * fx + n.z * fz) / len;
          if (ndot > -0.9) continue;
          const gx = (a.x + b.x + c.x) / 3;
          const gz = (a.z + b.z + c.z) / 3;
          const along = (gx - it.x) * fx + (gz - it.z) * fz;
          if (along > -0.02 + 1e-6) continue;
          backColors.add(p.color);
          if (p.color === C.board) whiteArea += len / 2;
        }
      }
      disposeParts(solid);
      assert.ok(whiteArea >= 1.2 * 0.6 - 1e-6, `L${plan.level} roomBoard back white area ${whiteArea} < ${1.2 * 0.6}`);
      assert.ok(backColors.size >= 3, `L${plan.level} roomBoard back colors ${backColors.size} < 3`);
    }
  }
});

// 22
test('rugs: every big rug has a darker edge and a lighter core inside it, still flat', () => {
  for (const col of [WING.collabRug, WING.loungeRug, WING.meetingCarpet, WING.execCarpet]) {
    const cr = contrastRatio(hexToRgb(rugEdgeColor(col)), hexToRgb(rugCoreColor(col)));
    assert.ok(cr >= 1.15, `rug palette ${col} edge/core contrast ${cr.toFixed(3)} < 1.15`);
  }
  for (const plan of LEVEL_PLANS) {
    if (plan.level < 1) continue;
    const rugs = dressRoom(plan).items.filter(
      it => it.kind === 'floor' && (it.surface === 'rug' || it.surface === 'carpet'),
    );
    assert.ok(rugs.length >= 3, `L${plan.level} rug/carpet count ${rugs.length} < 3`);
    for (const it of rugs) {
      const { solid, glass } = itemParts(it);
      disposeParts(glass);
      const colors = new Set(solid.map(p => p.color));
      assert.ok(colors.size >= 2, `L${plan.level} ${it.area}/${it.variant} rug colors ${colors.size} < 2`);
      for (const p of solid) {
        const pos = p.geometry.getAttribute('position');
        for (let i = 0; i < pos.count; i++) {
          assert.ok(pos.getY(i) <= 0.008 + 1e-6, `L${plan.level} rug vertex y=${pos.getY(i)} > 0.008`);
        }
      }
      assert.ok(solid.length >= 2, `L${plan.level} rug has edge and core parts`);
      solid[0].geometry.computeBoundingBox();
      solid[1].geometry.computeBoundingBox();
      const edgeBox = solid[0].geometry.boundingBox!;
      const coreBox = solid[1].geometry.boundingBox!;
      assert.ok(coreBox.min.x >= edgeBox.min.x + RUG_EDGE - 1e-6, `L${plan.level} core min.x`);
      assert.ok(coreBox.max.x <= edgeBox.max.x - RUG_EDGE + 1e-6, `L${plan.level} core max.x`);
      assert.ok(coreBox.min.z >= edgeBox.min.z + RUG_EDGE - 1e-6, `L${plan.level} core min.z`);
      assert.ok(coreBox.max.z <= edgeBox.max.z - RUG_EDGE + 1e-6, `L${plan.level} core max.z`);
      assert.ok(coreBox.min.y >= edgeBox.max.y + 0.0015 - 1e-6, `L${plan.level} core min.y ${coreBox.min.y} vs edge max.y ${edgeBox.max.y}`);
      close(coreBox.max.y, RUG_CORE_Y, 1e-6, `L${plan.level} core max.y`);
      const cr = contrastRatio(hexToRgb(solid[0].color), hexToRgb(solid[1].color));
      assert.ok(cr >= 1.15, `L${plan.level} rug edge/core contrast ${cr.toFixed(3)} < 1.15`);
      disposeParts(solid);
    }
  }
});

// 23
test('budgets: this round adds at most 200 triangles at L6', () => {
  const manifestPath = path.resolve(import.meta.dirname, '../../public/models/ASSETS.json');
  const manifest = JSON.parse(fs.readFileSync(manifestPath, 'utf8')) as { files: Array<{ file: string; triangles: number | null }> };
  const modelTris = new Map<string, number>();
  for (const f of manifest.files) {
    if (typeof f.triangles === 'number') modelTris.set(f.file, f.triangles);
  }
  const chParts = chairParts();
  const chairTris = tris(chParts);
  disposeParts(chParts);

  const l6 = dressRoom(planOfficeRoom({ level: 6 }, 4));
  const solid6 = wingSolidParts(l6);
  const glass6 = wingGlassParts(l6);
  const glow6 = wingGlowParts(l6);
  let pieceTris6 = 0;
  for (const piece of l6.pieces) {
    pieceTris6 += modelTris.get(`furniture/${piece.model}.glb`) ?? 0;
  }
  const chairs6 = l6.items.filter(it => it.kind === 'chair').length;
  const total6 = tris(solid6) + tris(glass6) + tris(glow6) + chairs6 * chairTris + pieceTris6 + 2;
  disposeParts([...solid6, ...glass6, ...glow6]);

  const delta = total6 - 11841;
  assert.ok(delta <= 200, `L6 triangle delta ${delta} (total ${total6} - 11841) > 200`);
});

// 24
test('PQ1: lobby Nameplate merges front and back faces into one OneThing draw call', () => {
  const src = fs.readFileSync(path.resolve(import.meta.dirname, '../../src/office3d/scene/RoomWings.tsx'), 'utf8');
  const fnMatch = /function Nameplate[\s\S]*?\n\}/.exec(src);
  assert.ok(fnMatch, 'Nameplate component present in RoomWings.tsx');
  const oneThingCount = (fnMatch[0].match(/<OneThing\b/g) ?? []).length;
  assert.equal(oneThingCount, 1, `Nameplate must draw both sides in 1 OneThing call (got ${oneThingCount})`);
});
