// Block WU6b: polish of the hand-over and the door. Motion off draws no episode (nobody held where an episode had
// them); the door leaf swings open while somebody comes in or goes out; a member carrying a folder shows no
// lunch Zz and the tag says 送文件夹. Geometry and data only, no time measured.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import * as THREE from 'three';
import {
  DOOR_EARLY_MS, ENTER_DOOR_MS, HANDOFF_TAG_LABEL, LEAVE_MS, PICK_MS, doorOpenAt, doorOverride, doorSpot, doorWindow, handoffSpot, nextEpisodeChange,
  shownEpisodeViews, walkMs, type Episode,
} from '../../src/office3d/logic/handoff.ts';
import { LUNCH, persistentMoods } from '../../src/office3d/logic/bubbles.ts';
import type { OfficeMember } from '../../src/office3d/logic/members.ts';
import { planOffice } from '../../src/office3d/logic/officePlan.ts';
import type { Spot } from '../../src/office3d/logic/layout.ts';
import { C, DOOR_OPEN_ANGLE, DOOR_SPEED, WALL_T, doorLeafMatrix, doorLeafParts, mergeParts, shellParts, stepDoorAngle } from '../../src/office3d/scene/instancing.ts';

const read = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');
const spot = (x: number, z: number): Spot => ({ x, z, rotationY: 0, pose: 'sit', kind: 'desk', way: [{ x, z: z + 0.5 }, { x: 1.2, z: z + 0.5 }] });
const PLAN = { door: { x: 0.5, z: 0 }, waiting: [] };

test('H8: with motion off no episode is drawn: the giver is back at their place, a leaving member is gone', () => {
  const places = new Map([['a', spot(2, 1)], ['b', spot(4, 2)], ['c', spot(3, 3)]]);
  const give: Episode = { kind: 'handoff', id: 'a', to: 'b', start: 0 };
  const leave: Episode = { kind: 'leave', id: 'c', start: 0 };
  const mid = PICK_MS + 1;
  const on = shownEpisodeViews(true, [give, leave], mid, places, PLAN);
  assert.deepEqual([...on.keys()].sort(), ['a', 'c']);
  assert.deepEqual(on.get('a')!.spot, handoffSpot(places.get('b')!), 'on: walking over');
  assert.equal(shownEpisodeViews(false, [give, leave], mid, places, PLAN).size, 0, 'off: nobody held, nobody walking out');
  // The hook draws through it, and reads the clock again when motion comes back on.
  const hook = read('../../src/office3d/hooks/useIdleMotion.ts');
  assert.match(hook, /const views = shownEpisodeViews\(enabled, track\.episodes, now, track\.places, plan\);/);
  assert.doesNotMatch(hook, /[^n]episodeViews\(/, 'no direct episodeViews call left');
  assert.match(hook, /if \(motionOn !== enabled\) \{\s*setMotionOn\(enabled\);\s*if \(enabled\) setNow\(clock\.now\(\)\);/);
  assert.match(hook, /const doorOpen = enabled && doorOpenAt\(/);
});

test('H9: the door stands open while somebody comes in, and from just before a leaving member reaches it until they are gone', () => {
  const far = spot(3, 3);
  const places = new Map([['a', far], ['b', spot(4, 2)]]);
  const enter: Episode = { kind: 'enter', id: 'a', start: 0 };
  assert.equal(doorOpenAt([enter], 0, places, PLAN), true);
  assert.equal(doorOpenAt([enter], ENTER_DOOR_MS - 1, places, PLAN), true);
  assert.equal(doorOpenAt([enter], ENTER_DOOR_MS, places, PLAN), false, 'walked in: shut');
  const leave: Episode = { kind: 'leave', id: 'a', start: 0 };
  const arrive = walkMs(far, doorSpot(PLAN));
  assert.ok(arrive - DOOR_EARLY_MS > 0 && arrive < LEAVE_MS, 'the example walks for a while, and arrives before it is gone');
  assert.deepEqual(doorWindow(leave, places, PLAN), { from: arrive - DOOR_EARLY_MS, to: LEAVE_MS });
  assert.equal(doorOpenAt([leave], 0, places, PLAN), false, 'still at their place: shut');
  assert.equal(doorOpenAt([leave], arrive - DOOR_EARLY_MS, places, PLAN), true);
  assert.equal(doorOpenAt([leave], LEAVE_MS - 1, places, PLAN), true);
  assert.equal(doorOpenAt([leave], LEAVE_MS, places, PLAN), false, 'gone: shut');
  const give: Episode = { kind: 'handoff', id: 'a', to: 'b', start: 0 };
  assert.equal(doorWindow(give, places, PLAN), null, 'a hand-over stays inside');
  // The hook wakes up when the door is to open; without the plan the steps are those of WU6.
  assert.equal(nextEpisodeChange([leave], 0, places, PLAN), arrive - DOOR_EARLY_MS);
  assert.equal(nextEpisodeChange([leave], 0, places), LEAVE_MS);
  // A walk longer than the episode: the door still opens for its last moment.
  const farther = new Map([['a', spot(40, 40)]]);
  assert.deepEqual(doorWindow(leave, farther, PLAN), { from: LEAVE_MS - DOOR_EARLY_MS, to: LEAVE_MS });
});

test('H10: the door leaf hangs in the doorway, swings into the room along its left side, and never into the wall or the doorway', () => {
  const leaf = doorLeafParts();
  assert.equal(mergeParts(leaf).length, 1, 'leaf and knob: one draw call');
  for (const level of [0, 1, 2, 3, 4, 5, 6] as const) {
    const plan = planOffice({ level }, [], { zoneOf: () => 'desks' }).plan;
    const face = plan.door.z + WALL_T / 2;
    const door = doorSpot(plan);
    const corners = (angle: number) => {
      const out: THREE.Vector3[] = [];
      for (const p of doorLeafParts()) {
        const pos = p.geometry.getAttribute('position');
        const m = doorLeafMatrix(plan, angle);
        for (let i = 0; i < pos.count; i++) out.push(new THREE.Vector3(pos.getX(i), pos.getY(i), pos.getZ(i)).applyMatrix4(m));
        p.geometry.dispose();
      }
      return out;
    };
    for (const v of corners(0)) {
      assert.ok(v.z >= face && v.z <= face + 0.06, `L${level} shut: in the doorway, z ${v.z}`);
      assert.ok(Math.abs(v.x - plan.door.x) <= 0.24, `L${level} shut: within the frame, x ${v.x}`);
    }
    for (const v of corners(DOOR_OPEN_ANGLE)) {
      assert.ok(v.z >= face - 1e-9, `L${level} open: not into the wall, z ${v.z}`);
      assert.ok(v.x <= door.x - 0.2, `L${level} open: clear of somebody standing in the doorway, x ${v.x}`);
      assert.ok(v.x >= -plan.halfW + WALL_T / 2, `L${level} open: not into the left wall, x ${v.x}`);
    }
    // The shell keeps the frame and a dark opening behind the leaf; the leaf colour is not in it any more.
    const shell = shellParts(plan);
    const colours = new Set(shell.map(p => p.color));
    assert.ok(colours.has(C.doorway) && !colours.has(C.door) && !colours.has(C.doorKnob), `L${level} shell door parts`);
    for (const p of shell) p.geometry.dispose();
  }
  // The swing: towards the target, never past it, there in about half a second; a long frame is one short step.
  let a = 0;
  let frames = 0;
  while (a !== DOOR_OPEN_ANGLE && frames < 1000) {
    const next = stepDoorAngle(a, DOOR_OPEN_ANGLE, 1 / 60);
    assert.ok(next <= a && next >= DOOR_OPEN_ANGLE, 'monotone, no overshoot');
    a = next;
    frames++;
  }
  assert.equal(a, DOOR_OPEN_ANGLE);
  assert.ok(frames <= Math.ceil((Math.abs(DOOR_OPEN_ANGLE) / DOOR_SPEED) * 60) + 1, `${frames} frames`);
  assert.equal(stepDoorAngle(0, DOOR_OPEN_ANGLE, 5), -DOOR_SPEED * 0.1, 'a stalled frame moves it at most 0.1 s worth');
  assert.equal(stepDoorAngle(DOOR_OPEN_ANGLE, 0, 1 / 60) > DOOR_OPEN_ANGLE, true, 'and back');
});

test('H11: a member carrying a folder shows no lunch Zz chip, and the tag says 送文件夹', () => {
  const resting = (id: string) => ({ id, activity: 'resting', isSupervisor: false, mentionName: id, toolName: id, line: null, doing: '', detail: null }) as unknown as OfficeMember;
  const team = [resting('a'), resting('b')];
  assert.deepEqual(persistentMoods(team, LUNCH.from, [], new Set(), new Set(['a', 'b'])), [{ memberId: 'a', mood: 'lunch' }, { memberId: 'b', mood: 'lunch' }]);
  assert.deepEqual(persistentMoods(team, LUNCH.from, [], new Set(['a']), new Set(['a', 'b'])), [{ memberId: 'b', mood: 'lunch' }], 'a is on its way, not resting');
  assert.equal(HANDOFF_TAG_LABEL, '送文件夹');
  const tags = read('../../src/office3d/ui/TagLayer.tsx');
  assert.match(tags, /const bubbles = useBubbles\(members, carrying, asleep\);/);
  assert.match(tags, /\{errand \? \(/);
  assert.match(read('../../src/office3d/hooks/useBubbles.ts'), /persistentMoods\(members, minutes, state\.active, carrying, asleep\)/);
  const view = read('../../src/office3d/Office3DView.tsx');
  assert.match(view, /scenePeople\.filter\(p => p\.carrying\)/);
  assert.match(view, /carrying=\{carrying\}/);
  assert.match(view, /asleep=\{asleep\}/);
  assert.match(view, /scenePeople\.filter\(p => p\.id !== mirrorId && asleepInPicture\(p, /);
  assert.match(view, /doorOpen=\{doorOpen\}/);
});

test('H12: the door test switch only takes well-formed entries, at most two', () => {
  assert.deepEqual(doorOverride(undefined), []);
  assert.deepEqual(doorOverride({ __AO_OFFICE3D_DOOR__: 'x' }), []);
  const ok = { id: 'qwen', afterMs: 4000 };
  assert.deepEqual(doorOverride({ __AO_OFFICE3D_DOOR__: [ok] }), [ok]);
  for (const bad of [{ ...ok, id: '' }, { ...ok, id: 7 }, { ...ok, afterMs: 1.5 }, { ...ok, afterMs: -1 }, { ...ok, afterMs: 60_001 }, null]) {
    assert.deepEqual(doorOverride({ __AO_OFFICE3D_DOOR__: [bad] }), [], JSON.stringify(bad));
  }
  assert.equal(doorOverride({ __AO_OFFICE3D_DOOR__: [ok, ok, ok] }).length, 2);
});
