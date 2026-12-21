import test from 'node:test';
import assert from 'node:assert/strict';
import * as THREE from 'three';
import { DEFAULT_DIR, zoneView, zoomRange } from '../../src/office3d/logic/cameraControl.ts';
import { ZONE_IDS, planOfficeRoom, zoneBounds, type OfficeLevel } from '../../src/office3d/logic/officePlan.ts';
import {
  MIN_PERSON_PX,
  frameCorners,
  frameView,
  homePose,
  personPx,
  wholeRoom,
} from '../../src/office3d/scene/cameraFit.ts';

const FOV = 30;
const DIR3 = new THREE.Vector3(DEFAULT_DIR.x, DEFAULT_DIR.y, DEFAULT_DIR.z);
const LEVELS = ([0, 1, 2, 3, 4, 5, 6] as const satisfies readonly OfficeLevel[]).map(level => planOfficeRoom({ level }, 4));
const VIEWPORTS: ReadonlyArray<readonly [number, number, number]> = [
  [805, 812, 58],
  [805, 812, 104],
  [1080, 812, 58],
  [1388, 600, 58],
];

function makeCamera(aspect: number, target: { x: number; y: number; z: number }, distance: number): THREE.PerspectiveCamera {
  const cam = new THREE.PerspectiveCamera(FOV, aspect, 0.1, 200);
  const t = new THREE.Vector3(target.x, target.y, target.z);
  cam.position.copy(t).addScaledVector(DIR3, distance);
  cam.lookAt(t);
  cam.updateMatrixWorld();
  return cam;
}

test('frame: the default view keeps the framed building below the toolbar, inside the view and centred in the free part', () => {
  for (const [W, H, top] of VIEWPORTS) {
    for (const plan of LEVELS) {
      const p = homePose(plan, W, H, FOV, top);
      const cam = makeCamera(W / H, p.target, p.distance);
      let minPy = Infinity;
      let maxPy = -Infinity;
      for (const c of frameCorners(p.frame)) {
        const ndc = c.clone().project(cam);
        const py = ((1 - ndc.y) / 2) * H;
        assert.ok(ndc.x >= -0.96 && ndc.x <= 0.96, `L${plan.level} ${W}x${H}/${top}: ndcX=${ndc.x} within [-0.96, 0.96]`);
        assert.ok(py >= top + 4, `L${plan.level} ${W}x${H}/${top}: py=${py} >= top+4 (${top + 4})`);
        assert.ok(py <= H - 4, `L${plan.level} ${W}x${H}/${top}: py=${py} <= H-4 (${H - 4})`);
        minPy = Math.min(minPy, py);
        maxPy = Math.max(maxPy, py);
      }
      const midPy = (minPy + maxPy) / 2;
      const expectedMid = top + (H - top) / 2;
      assert.ok(
        Math.abs(midPy - expectedMid) <= 3,
        `L${plan.level} ${W}x${H}/${top}: midPy=${midPy.toFixed(2)} vs expected=${expectedMid.toFixed(2)}`,
      );
    }
  }
});

test('frame: in a docked view L5–L6 frame the main building so a person is at least MIN_PERSON_PX tall; wide views and L0–L4 frame the whole building', () => {
  for (const plan of LEVELS) {
    const p = homePose(plan, 805, 812, FOV, 58);
    if (plan.level >= 5) {
      assert.deepEqual(p.frame, { ...wholeRoom(plan), maxX: plan.zones.lobby!.bounds.minX }, `L${plan.level} docked frames main building`);
      assert.ok(personPx(p.distance, FOV, 812) >= MIN_PERSON_PX, `L${plan.level} docked personPx >= ${MIN_PERSON_PX}`);
    } else {
      assert.deepEqual(p.frame, wholeRoom(plan), `L${plan.level} docked frames whole building`);
    }
  }

  const L6 = LEVELS[6];
  const wide = homePose(L6, 1388, 812, FOV, 58);
  assert.deepEqual(wide.frame, wholeRoom(L6), 'L6 wide view frames whole building');

  const docked = homePose(L6, 805, 812, FOV, 58);
  const oldDist = frameView(805 / 812, FOV, wholeRoom(L6), { coverTop: 58 / 812, fill: 0.88 }).distance;
  assert.ok(
    personPx(docked.distance, FOV, 812) >= 1.15 * personPx(oldDist, FOV, 812),
    'L6 docked personPx is at least 15% larger than old whole-building framing',
  );
});

test('frame: zooming out from the default view always reaches the whole building', () => {
  for (const [W, H, top] of VIEWPORTS) {
    for (const plan of LEVELS) {
      const p = homePose(plan, W, H, FOV, top);
      const wholeDist = frameView(W / H, FOV, wholeRoom(plan), { coverTop: top / H }).distance;
      const expected = zoomRange(Math.max(p.distance, wholeDist));
      assert.ok(Math.abs(p.range.min - expected.min) <= 1e-9, `L${plan.level} ${W}x${H}/${top}: range.min`);
      assert.ok(Math.abs(p.range.max - expected.max) <= 1e-9, `L${plan.level} ${W}x${H}/${top}: range.max`);
      assert.ok(p.range.max >= 1.3 * wholeDist, `L${plan.level} ${W}x${H}/${top}: range.max >= 1.3 * wholeDist`);
    }
  }
});

test('zone views: a zone key frames the zone below the toolbar', () => {
  const TOP = planOfficeRoom({ level: 6 }, 4);
  const range = zoomRange(36);
  const aspect = 805 / 812;

  for (const z of ZONE_IDS) {
    const b = zoneBounds(TOP, z);
    assert.ok(b, `L6 has bounds for ${z}`);
    assert.deepEqual(
      zoneView(b, { aspect, fovDeg: FOV, range }),
      zoneView(b, { aspect, fovDeg: FOV, range, coverTop: 0 }),
      `${z}: omitted coverTop matches coverTop=0`,
    );

    const cx = (b.minX + b.maxX) / 2;
    const cz = (b.minZ + b.maxZ) / 2;
    for (const coverTop of [0, 0.07, 0.13]) {
      const view = zoneView(b, { aspect, fovDeg: FOV, range, coverTop });
      assert.ok(view, `${z} coverTop=${coverTop}: zoneView returns pose`);
      const cam = makeCamera(aspect, view.target, view.distance);

      const centerNdc = new THREE.Vector3(cx, 0.3, cz).project(cam);
      assert.ok(
        Math.abs(centerNdc.y - (-coverTop)) <= 0.002,
        `${z} coverTop=${coverTop}: center ndcY=${centerNdc.y} vs ${-coverTop}`,
      );

      let maxNdcY = -Infinity;
      for (const x of [b.minX, b.maxX]) {
        for (const zc of [b.minZ, b.maxZ]) {
          for (const y of [0, 1.3]) {
            const ndc = new THREE.Vector3(x, y, zc).project(cam);
            maxNdcY = Math.max(maxNdcY, ndc.y);
          }
        }
      }
      assert.ok(
        maxNdcY <= 1 - 2 * coverTop,
        `${z} coverTop=${coverTop}: maxNdcY=${maxNdcY} <= ${1 - 2 * coverTop}`,
      );
    }
  }
});
