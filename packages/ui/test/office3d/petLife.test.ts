// Block U9 as somebody who watches the office sees it: people live their day (test/fixtures/petLife.ts) and the pets
// keep up with them, more so with whoever is mad about pets, are stroked once a visit, and are not behind name tags.
import assert from 'node:assert/strict';
import test from 'node:test';
import * as THREE from 'three';
import { FOUR_PETS, officeLife } from '../fixtures/petLife.ts';
import { DEFAULT_DIR, zoneView } from '../../src/office3d/logic/cameraControl.ts';
import { demoTeam } from '../../src/office3d/logic/demoTeam.ts';
import { IDLE_SLOT_MS } from '../../src/office3d/logic/idle.ts';
import { memberZoneOf } from '../../src/office3d/logic/members.ts';
import { planOffice, type OfficeLevel } from '../../src/office3d/logic/officePlan.ts';
import { MAX_PETS_MOVING } from '../../src/office3d/logic/pets.ts';
import { layoutTags, type Rect, type TagLayoutOptions } from '../../src/office3d/logic/tags.ts';
import { homePose } from '../../src/office3d/scene/cameraFit.ts';
import { keepsClear, petBox } from '../../src/office3d/scene/petScreen.ts';

const T0 = 1_790_000_000_000 - (1_790_000_000_000 % IDLE_SLOT_MS);
const far = (a: { x: number; z: number }, b: { x: number; z: number }) => Math.hypot(a.x - b.x, a.z - b.z);
const share = (xs: readonly boolean[]) => xs.filter(Boolean).length / xs.length;

function team(level: OfficeLevel, n = 12) {
  const rows = Array.from({ length: n }, (_, i) => ({ id: 'm' + i, activity: (i % 3 ? 'resting' : 'working') as 'resting' | 'working', isSupervisor: i === 0 }));
  return { rows, layout: planOffice({ level }, rows, { zoneOf: m => (m.activity === 'resting' ? 'lounge' : 'desks') }) };
}

/** An hour: was each follower within 1.2 m of its person, at every moment that person walked? */
function following(level: OfficeLevel, lover: string | null, seed: number): boolean[] {
  const { rows, layout } = team(level);
  const near: boolean[] = [];
  officeLife(layout, rows, { start: T0 + seed * IDLE_SLOT_MS * 7919, seconds: 3600, lovers: new Set(lover ? [lover] : []) }, ({ goals, pets, bodies }) => {
    assert.ok([...pets.values()].filter(m => m.way).length <= MAX_PETS_MOVING, 'more on their feet than may be');
    for (const [id, g] of goals) {
      if (g.why !== 'follow' || (lover && g.person !== lover)) continue;
      const person = bodies.get(g.person!)!;
      if (person.walk) near.push(far(pets.get(id)!, person.at) <= 1.2);
    }
  });
  return near;
}

test('while a member who is mad about pets walks, a follower is within 1.2 m at least 70 % of the time', () => {
  for (const [level, seed] of [[2, 0], [2, 2], [6, 1]] as const) {
    const near = following(level, 'm1', seed);
    assert.ok(near.length > 1500, `L${level}: ${near.length} moments`);
    assert.ok(share(near) >= 0.7, `L${level}, ${seed}: ${share(near).toFixed(2)}`);
  }
});

test('without such a member the four pets keep up at least as well', () => {
  for (const [level, seed] of [[2, 0], [6, 1]] as const) {
    const near = following(level, null, seed);
    assert.ok(near.length > 800, `L${level}: ${near.length} moments`);
    assert.ok(share(near) >= 0.75, `L${level}, ${seed}: ${share(near).toFixed(2)}`);
  }
});

test('in an hour no pet is stroked again by the same member before it has been out of their reach', () => {
  const { rows, layout } = team(2);
  const left = new Map<string, boolean>();
  let strokes = 0;
  officeLife(layout, rows, { start: T0, seconds: 3600, lovers: new Set(['m1']) }, ({ at, pets, bodies, strokes: now }) => {
    for (const p of FOUR_PETS) if (far(pets.get(p.id)!, bodies.get('m1')!.at) > 0.9) left.set(p.id, true);
    for (const s of now) {
      strokes++;
      assert.notEqual(left.get(s.pet), false, `${s.pet} at ${at} s`);
      left.set(s.pet, false);
    }
  });
  assert.ok(strokes > 20, `${strokes}`);
});

const VIEW = { width: 780, height: 690 };
const TOOLBAR: Rect = { left: 0, top: 0, right: VIEW.width, bottom: 50 };
const COVER_TOP = 58;

/** How much of `box` is behind these tags, looked at in a hundred points. */
function hidden(box: Rect, tags: ReadonlyArray<{ left: number; top: number; width: number; height: number; visible: boolean }>): number {
  let n = 0;
  for (let i = 0; i < 100; i++) {
    const x = box.left + (((i % 10) + 0.5) * (box.right - box.left)) / 10;
    const y = box.top + ((Math.floor(i / 10) + 0.5) * (box.bottom - box.top)) / 10;
    if (tags.some(t => t.visible && x >= t.left && x <= t.left + t.width && y >= t.top && y <= t.top + t.height)) n++;
  }
  return n / 100;
}

test('a pet that keeps somebody company or follows them is not behind a name tag, from any of the usual views', () => {
  const seen = { company: [] as boolean[], follow: [] as boolean[] };
  let [tags, shown] = [0, 0];
  for (const [n, start] of [[20, 1_800_030_240_000], [20, 1_800_031_500_000], [8, 1_800_030_240_000]]) {
    const members = demoTeam(n);
    const layout = planOffice({ level: 2 }, members, { zoneOf: memberZoneOf });
    const { plan } = layout;
    const home = homePose(plan, VIEW.width, VIEW.height, 30, COVER_TOP);
    const views = [null, 'desks', 'board', 'meeting', 'lounge'].map(zone => {
      const pose = zone ? zoneView(plan.zones[zone as 'desks']!.bounds, { aspect: VIEW.width / VIEW.height, fovDeg: 30, range: home.range, coverTop: COVER_TOP / VIEW.height })! : home;
      const camera = new THREE.PerspectiveCamera(30, VIEW.width / VIEW.height, 0.1, 80);
      const target = new THREE.Vector3(pose.target.x, pose.target.y, pose.target.z);
      camera.position.copy(target).addScaledVector(new THREE.Vector3(DEFAULT_DIR.x, DEFAULT_DIR.y, DEFAULT_DIR.z), pose.distance);
      camera.lookAt(target);
      camera.updateMatrixWorld();
      return { name: zone ?? 'home', camera, previous: new Map() as NonNullable<TagLayoutOptions['previous']> & Map<string, unknown> };
    });
    let tick = 0;
    officeLife(layout, members, { start, seconds: 60 }, ({ goals, pets, bodies }) => {
      if (tick++ % 5) return;
      for (const v of views) {
        const at = (x: number, y: number, z: number) => {
          const p = new THREE.Vector3(x, y, z).project(v.camera);
          return { x: ((p.x + 1) / 2) * VIEW.width, y: ((1 - p.y) / 2) * VIEW.height };
        };
        const boxes = FOUR_PETS.map(p => ({ pet: p, goal: goals.get(p.id)!, box: petBox(p.kind, pets.get(p.id)!, v.camera, VIEW) }));
        const clear = boxes.filter(({ pet, goal }) => keepsClear(pet.kind, goal, pets.get(pet.id)!, goal.person ? bodies.get(goal.person)!.at : undefined)).map(b => b.box);
        const out = layoutTags(members.filter(m => bodies.has(m.id)).map(m => {
          const b = bodies.get(m.id)!;
          const head = at(b.at.x, b.spot.pose === 'sit' && !b.walk ? 0.74 : 0.86, b.at.z);
          return {
            id: m.id, x: head.x, y: head.y - 14, width: m.activity === 'resting' ? 92 : 140, height: 36, compactWidth: 100, compactHeight: 24, minimalWidth: 30, minimalHeight: 30, nameHeight: 20,
            visible: head.x > 0 && head.x < VIEW.width && head.y > 0 && head.y < VIEW.height, priority: m.activity === 'waitingUser' ? 1 : 0,
          };
        }), { viewWidth: VIEW.width, viewHeight: VIEW.height, previous: v.previous, obstacles: [TOOLBAR, ...clear] });
        for (const t of out) v.previous.set(t.id, { lift: t.lift, shift: t.shift, size: t.size, compact: t.compact });
        tags += out.length;
        shown += out.filter(t => t.visible).length;
        for (const { goal, box } of boxes) {
          if ((goal.why !== 'company' && goal.why !== 'follow') || box.left < 0 || box.right > VIEW.width || box.top < TOOLBAR.bottom || box.bottom > VIEW.height) continue;
          seen[goal.why].push(hidden(box, out) >= 0.5);
        }
      }
    });
  }
  assert.ok(seen.company.length > 1000 && seen.follow.length > 1000, `${seen.company.length} and ${seen.follow.length} looks`);
  assert.ok(share(seen.company) <= 0.1, `company: ${share(seen.company).toFixed(3)} half behind tags`);
  assert.ok(share(seen.follow) <= 0.1, `follow: ${share(seen.follow).toFixed(3)} half behind tags`);
  assert.ok(shown > tags * 0.6, `the tags are still there: ${shown} of ${tags}`);
});
