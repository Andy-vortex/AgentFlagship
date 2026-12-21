import test from 'node:test';
import assert from 'node:assert/strict';
import { ZONE_IDS, planOfficeRoom, zoneBounds, type OfficeLevel } from '../../src/office3d/logic/officePlan.ts';
import { ZONE_LABEL, shortcutFor, zoneAreaLabel, zoneLockedNote } from '../../src/office3d/logic/shortcuts.ts';
import { zoneView, zoomRange } from '../../src/office3d/logic/cameraControl.ts';
import {
  TOOLBAR_DEFAULT_METRICS,
  shownZoneLabels,
  toolbarLayout,
  zoneButtonAriaLabel,
  zoneButtonLabel,
  zoneButtonShown,
  zoneGroupWidth,
} from '../../src/office3d/scene/sceneContext.ts';

const LEVELS = ([0, 1, 2, 3, 4, 5, 6] as const satisfies readonly OfficeLevel[]).map(level => planOfficeRoom({ level }, 4));

test('toolbar: the actions shorten before the toolbar wraps, and only as much as needed', () => {
  const expectedCounts = [5, 5, 5, 5, 6, 7, 8];
  const metricsByLevel = LEVELS.map((plan, level) => {
    const locked = new Set(ZONE_IDS.filter(z => !plan.zones[z]));
    const labels = shownZoneLabels(locked);
    assert.equal(labels.length, expectedCounts[level], `L${level} shown zone button count`);
    return { ...TOOLBAR_DEFAULT_METRICS, zonesWidth: zoneGroupWidth(labels) };
  });

  for (let level = 0; level < LEVELS.length; level++) {
    const m = metricsByLevel[level];

    const at780 = toolbarLayout(780, m);
    assert.equal(at780.rows, 1, `L${level} at 780px stays on 1 row`);
    assert.equal(at780.actionLabels, level <= 3 ? 'full' : 'short', `L${level} at 780px actionLabels`);

    const at1080 = toolbarLayout(1080, m);
    assert.equal(at1080.rows, 1, `L${level} at 1080px stays on 1 row`);
    assert.equal(at1080.actionLabels, 'full', `L${level} at 1080px actionLabels`);

    const at650 = toolbarLayout(650, m);
    if (level <= 4) {
      assert.equal(at650.actionLabels, 'short', `L${level} at 650px actionLabels`);
      assert.equal(at650.rows, 1, `L${level} at 650px rows`);
    } else if (level === 5) {
      assert.equal(at650.actionLabels, 'icons', `L${level} at 650px actionLabels`);
      assert.equal(at650.rows, 1, `L${level} at 650px rows`);
    } else {
      assert.equal(at650.actionLabels, 'full', `L${level} at 650px actionLabels`);
      assert.equal(at650.rows, 2, `L${level} at 650px rows`);
    }

    const at500 = toolbarLayout(500, m);
    assert.equal(at500.actionLabels, 'full', `L${level} at 500px actionLabels`);
    assert.equal(at500.rows, 2, `L${level} at 500px rows`);
  }

  assert.ok(
    zoneGroupWidth(['工位', '白板', '会议', '休息', '商店区']) <= TOOLBAR_DEFAULT_METRICS.zonesWidth,
    'default 5-button zone width fits within TOOLBAR_DEFAULT_METRICS.zonesWidth',
  );

  for (let w = 360; w <= 1920; w += 20) {
    for (let level = 0; level < LEVELS.length; level++) {
      const m = metricsByLevel[level];
      const layout = toolbarLayout(w, m);
      if (layout.actionLabels !== 'full') {
        assert.ok(
          layout.rows === 1 || m.actionsWidth > w - 36,
          `L${level} at ${w}px shortened without keeping 1 row (rows=${layout.rows}, actionLabels=${layout.actionLabels})`,
        );
      }
    }
  }
});

test('zones: L6 adds the executive offices as camera zone 8, hidden until then', () => {
  assert.equal(ZONE_IDS[7], 'executive');

  const L6 = LEVELS[6];
  const execZone = L6.zones.executive;
  assert.ok(execZone, 'L6 has executive zone');
  const zb = execZone.bounds;
  assert.ok(
    zb.minX >= -L6.halfW - 1e-9 && zb.maxX <= L6.halfW + 1e-9 && zb.minZ >= -L6.halfD - 1e-9 && zb.maxZ <= L6.halfD + 1e-9,
    'executive zone lies inside the L6 room',
  );
  assert.ok(L6.executive && L6.executive.offices.length === 2, 'L6 has two executive offices');
  for (const office of L6.executive.offices) {
    const ob = office.bounds;
    assert.ok(
      ob.minX >= zb.minX - 1e-9 && ob.maxX <= zb.maxX + 1e-9 && ob.minZ >= zb.minZ - 1e-9 && ob.maxZ <= zb.maxZ + 1e-9,
      'executive zone bounds contain each executive office',
    );
  }

  for (let level = 0; level <= 5; level++) {
    assert.equal(LEVELS[level].zones.executive, undefined, `L${level} has no executive zone`);
    assert.equal(zoneBounds(LEVELS[level], 'executive'), null, `L${level} zoneBounds(executive) is null`);
  }

  const execBounds = zoneBounds(L6, 'executive');
  assert.deepEqual(execBounds, zb);
  assert.equal(zoneButtonShown('executive', true), false);
  assert.equal(zoneButtonShown('executive', false), true);
  assert.deepEqual(shortcutFor({ key: '8' })?.action, { kind: 'zone', zone: 'executive' });
  assert.equal(ZONE_LABEL.executive, '高管室');
  assert.equal(zoneAreaLabel('executive'), '高管室');
  assert.equal(zoneButtonLabel('executive'), '高管');
  assert.equal(zoneButtonAriaLabel('executive'), '把镜头转到高管室');
  assert.ok(zoneLockedNote('executive').includes('高管室'));

  const view = zoneView(execBounds!, { aspect: 1.6, fovDeg: 30, range: zoomRange(36) });
  assert.ok(view && view.distance < 36, 'zoneView zooms into the executive offices');
});
