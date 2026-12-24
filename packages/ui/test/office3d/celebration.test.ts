// Block U17, the 3D office at a milestone: who jumps, what the camera visits, and the confetti's two seconds.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import type { WorldMilestone } from '@agent-office/shared';
import {
  CONFETTI_COUNT, CONFETTI_SECONDS, CROWD_SIDE, LEVEL_ZONE, celebrationOf, confettiPieces, confettiPose, crowdArea, showOf, tourStart, type ConfettiPose,
} from '../../src/office3d/logic/celebration.ts';
import { ZONE_IDS, planOfficeRoom, type OfficeLevel } from '../../src/office3d/logic/officePlan.ts';
import * as THREE from 'three';
import { CHEER_RAISE, CHEER_SECONDS, CLIPS, EMOTE_REPEATS, HOP_HEIGHT, HOP_SECONDS, GRIP_SECONDS, HOLD_TURN, HoldingArm, cheerSwing, emoteClip, emoteRepeats, hopHeight, nextGrip } from '../../src/office3d/scene/personMotion.ts';

const reached = (id: string, agentId: string | null = null, backfilled = false): WorldMilestone => ({ id, agentId, achievedAt: 1, backfilled, bonus: 0 });
const LEVELS = [1, 2, 3, 4, 5, 6] as const;

test('celebration: the company\'s milestone is everybody\'s, a badge its member\'s; backfilled and unknown ones are nothing', () => {
  assert.deepEqual(celebrationOf([reached('delivery-10')]), { party: true, members: [], level: null });
  assert.deepEqual(celebrationOf([reached('member-delivery-1', 'a'), reached('member-clean-1', 'a')]), { party: false, members: ['a'], level: null });
  assert.deepEqual(celebrationOf([reached('first-purchase'), reached('level-1'), reached('level-2')]), { party: true, members: [], level: 2 });
  assert.equal(celebrationOf([reached('level-3', null, true), reached('member-days-30', 'a', true), reached('from-the-future')]), null);
});

test('what is shown: a jump and confetti for the company, a nod for a badge; nothing moves with reduced motion', () => {
  const stage = { live: true, reducedMotion: false, confetti: true, peopleIds: ['a', 'b'] };
  const company = celebrationOf([reached('level-4'), reached('member-delivery-1', 'a')])!;
  const badge = celebrationOf([reached('member-delivery-1', 'a')])!;
  assert.deepEqual(showOf(company, stage), { jump: ['a', 'b'], nod: [], confetti: 'terrace', level: 4 });
  assert.deepEqual(showOf(celebrationOf([reached('delivery-10')])!, stage), { jump: ['a', 'b'], nod: [], confetti: 'desks', level: null });
  assert.deepEqual(showOf(badge, stage), { jump: [], nod: ['a'], confetti: null, level: null });
  assert.deepEqual(showOf(company, { ...stage, reducedMotion: true }), { jump: [], nod: [], confetti: null, level: 4 });
  assert.deepEqual(showOf(badge, { ...stage, reducedMotion: true }), { jump: [], nod: [], confetti: null, level: null });
  assert.equal(showOf(company, { ...stage, confetti: false })!.confetti, null, 'lowest quality step');
  assert.equal(showOf(company, { ...stage, live: false }), null, 'office not on screen');
});

test('camera visit: to the part the expansion brought, once the room has it, and back to where it was', () => {
  for (const level of LEVELS) {
    const plan = planOfficeRoom({ level }, 3);
    const before = planOfficeRoom({ level: (level - 1) as OfficeLevel }, 3);
    const zone = LEVEL_ZONE[level]!;
    assert.ok(plan.zones[zone], 'level ' + level);
    const added = ZONE_IDS.filter(z => plan.zones[z] && !before.zones[z]);
    if (added.length) assert.deepEqual(added, [zone], 'level ' + level);
    assert.deepEqual(tourStart(level, plan, 'home'), { zone, back: 'home' });
    assert.equal(tourStart(level, before, 'home'), null, 'the room is not drawn grown yet');
  }
  const plan = planOfficeRoom({ level: 1 }, 3);
  assert.deepEqual(tourStart(1, plan, 'desks'), { zone: 'meeting', back: 'desks' });
  for (const focus of ['person', 'free', 'meeting', undefined]) assert.equal(tourStart(1, plan, focus), null, 'left alone: ' + focus);
});

test('confetti: over its area, falling, above the floor, gone after two seconds; the same seed is the same shower', () => {
  const area = { minX: -2, maxX: 1, minZ: 0, maxZ: 3 };
  const pieces = confettiPieces(area, 1);
  assert.equal(pieces.length, CONFETTI_COUNT);
  assert.deepEqual(confettiPieces(area, 1), pieces);
  assert.notDeepEqual(confettiPieces(area, 2), pieces);
  const pose: ConfettiPose = { x: 0, y: 0, z: 0, turn: 0, tilt: 0, scale: 0 };
  for (const p of pieces) {
    assert.ok(p.x >= area.minX && p.x <= area.maxX && p.z >= area.minZ && p.z <= area.maxZ);
    let last = Infinity;
    for (let t = 0; t <= CONFETTI_SECONDS; t += 0.1) {
      const { y, scale } = confettiPose(p, t, pose);
      assert.ok(y > 0 && y <= last && scale >= 0 && scale <= 1);
      last = y;
    }
    assert.equal(confettiPose(p, 0, pose).scale, 1);
    assert.equal(confettiPose(p, CONFETTI_SECONDS, pose).scale, 0);
  }
});

test('confetti: falls where most people are, in the middle of them; nobody there: over the desks', () => {
  assert.equal(crowdArea([]), null);
  const group = [{ x: 4, z: 3 }, { x: 5, z: 3 }, { x: 4.5, z: 4 }];
  const area = crowdArea([{ x: -4, z: -3 }, { x: -3.5, z: -3 }, ...group, { x: 0, z: 0 }])!;
  assert.ok(group.every(p => p.x > area.minX && p.x < area.maxX && p.z > area.minZ && p.z < area.maxZ), JSON.stringify(area));
  assert.ok(Math.abs((area.minX + area.maxX) / 2 - 4.5) < 1e-9 && Math.abs((area.minZ + area.maxZ) / 2 - 10 / 3) < 1e-9, 'their middle');
  assert.ok(Math.abs(area.maxX - area.minX - CROWD_SIDE) < 1e-9 && Math.abs(area.maxZ - area.minZ - CROWD_SIDE) < 1e-9);
  // Two groups of the same size: the one that stands closer together.
  const close = crowdArea([{ x: -4, z: 0 }, { x: -2.6, z: 0 }, { x: 4, z: 0 }, { x: 4.3, z: 0 }])!;
  assert.ok(close.minX > 0, JSON.stringify(close));
  // Where it falls is settled when it begins: people who walk on do not start it over.
  const hook = readFileSync(new URL('../../src/office3d/hooks/useCelebration.ts', import.meta.url), 'utf8');
  assert.match(hook, /setParty\(\{ seed: seq\.current, zone: show\.confetti, crowd: show\.level === null \? crowdArea\(now\.current\.places\) : null \}\)/);
});

test('confetti: goes on when the office is planned anew over the same area (every change of a member does that)', () => {
  const source = readFileSync(new URL('../../src/office3d/scene/Confetti.tsx', import.meta.url), 'utf8');
  assert.match(source, /useMemo\(\(\) => confettiPieces\([^\n]*\), \[minX, maxX, minZ, maxZ, seed\]\)/, 'by the numbers, not the object');
});

test('jump: once, up and down again; a seated person cheers with the arms and barely leaves the chair', () => {
  assert.equal(emoteClip(CLIPS.jump, 'stand'), CLIPS.jump);
  assert.equal(emoteClip(CLIPS.jump, 'sit'), CLIPS.yes);
  assert.equal(emoteClip(CLIPS.no, 'sit'), CLIPS.no);
  assert.deepEqual([emoteRepeats(CLIPS.jump), emoteRepeats(CLIPS.yes)], [1, EMOTE_REPEATS]);
  assert.deepEqual([hopHeight(0, 'stand'), hopHeight(HOP_SECONDS, 'stand'), hopHeight(5, 'stand')], [0, 0, 0]);
  assert.ok(Math.abs(hopHeight(HOP_SECONDS / 2, 'stand') - HOP_HEIGHT) < 1e-9);
  assert.ok(hopHeight(HOP_SECONDS / 2, 'sit') < HOP_HEIGHT / 2);
});

test('cheer: both arms go up and come down again; a person on the way cheers at once, not after the confetti', () => {
  for (const t of [0, CHEER_SECONDS, 9]) assert.deepEqual(cheerSwing(t), { left: 0, right: 0 });
  for (let t = 0.25; t < CHEER_SECONDS - 0.35; t += 0.05) {
    const { left, right } = cheerSwing(t);
    assert.ok(Math.min(left, right) > CHEER_RAISE * 0.8 && Math.max(left, right) < Math.PI / 2, 'up at ' + t);
  }
  const person = readFileSync(new URL('../../src/office3d/scene/Person.tsx', import.meta.url), 'utf8');
  assert.match(person, /e\.pending && \(!s\.walk \|\| e\.pending === CLIPS\.jump\)/);
});

test('something held: a gesture takes the arm over and gives it back in small steps, never at once', () => {
  const arm = new THREE.Object3D();
  const holding = new HoldingArm(arm);
  const rest = arm.quaternion.clone();
  const step = 1 / 60;
  let grip = 1;
  let last: THREE.Quaternion = HOLD_TURN;
  for (const gesturing of [true, false]) {
    for (let t = 0; t < GRIP_SECONDS + step; t += step) {
      grip = nextGrip(grip, gesturing, step);
      holding.reset();
      assert.ok(arm.quaternion.angleTo(rest) < 1e-6, 'undone');
      holding.apply(grip);
      assert.ok(arm.quaternion.angleTo(last) < 0.2, 'at most a small turn per frame');
      last = arm.quaternion.clone();
    }
    assert.ok(arm.quaternion.angleTo(gesturing ? rest : HOLD_TURN) < 1e-6);
  }
});

test('confetti: no shader program of its own (the worst dressed office uses all the budget allows)', () => {
  const source = readFileSync(new URL('../../src/office3d/scene/Confetti.tsx', import.meta.url), 'utf8');
  assert.match(source, /useMemo\(\(\) => screenMaterial\(\), \[\]\)/);
  assert.doesNotMatch(source, /<mesh\w*Material|DoubleSide/);
  assert.doesNotMatch(source, /attach=/, 'an attribute put on by JSX comes off as undefined and closes the view');
});
