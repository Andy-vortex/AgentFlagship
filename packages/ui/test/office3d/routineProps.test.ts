// What resting people hold and the small thing a habit puts on a desk (block U8): scene/routineShapes.ts, routineHand.ts.
import assert from 'node:assert/strict';
import test from 'node:test';
import * as THREE from 'three';
import { HABITS } from '../../src/office3d/logic/habits.ts';
import type { RoutineProp } from '../../src/office3d/logic/routine.ts';
import { mergeParts } from '../../src/office3d/scene/accessoryShapes.ts';
import { HOLD_TURN } from '../../src/office3d/scene/personMotion.ts';
import { HAND_USE, HandProp, inBothHands } from '../../src/office3d/scene/routineHand.ts';
import { propParts, tokenParts } from '../../src/office3d/scene/routineShapes.ts';

const PROPS: readonly RoutineProp[] = ['cup', 'book', 'can', 'pour', 'dumbbell', 'pad', 'tongs'];

function person() {
  const [right, left] = ['arm-right', 'arm-left'].map(name => Object.assign(new THREE.Bone(), { name }));
  const body = new THREE.SkinnedMesh(new THREE.BufferGeometry(), new THREE.MeshBasicMaterial());
  body.name = 'body-mesh';
  const group = new THREE.Group();
  group.add(right, left, body);
  body.bind(new THREE.Skeleton([right, left]));
  return { group, right, left };
}
const prop = (pair = false) => new HandProp(new THREE.BufferGeometry(), new THREE.MeshBasicMaterial(), pair);
const near = (a: THREE.Quaternion, b: THREE.Quaternion) => a.angleTo(b) < 1e-3;

test('every thing in the hand is drawn, the size of a hand, with few triangles', () => {
  for (const p of PROPS) {
    const g = mergeParts(propParts(p));
    g.computeBoundingBox();
    const size = g.boundingBox!.getSize(new THREE.Vector3());
    assert.ok(Math.max(size.x, size.y, size.z) < 0.26 && Math.max(size.x, size.y, size.z) > 0.08, `${p} ${size.toArray()}`);
    assert.ok(g.getAttribute('position').count / 3 <= 420, `${p}: ${g.getAttribute('position').count / 3} triangles`);
    g.dispose();
  }
});

test('three habits show on the desk, tiny and standing on it; twenty of them are fewer than 1000 triangles', () => {
  const shown = HABITS.filter(h => tokenParts(h.id));
  assert.deepEqual(shown.map(h => h.id), ['coffee', 'plants', 'owl']);
  for (const h of shown) {
    const { body, glow } = tokenParts(h.id)!;
    assert.equal(glow.length > 0, h.id === 'owl', 'only the lamp shines');
    const g = mergeParts([...body, ...glow]);
    g.computeBoundingBox();
    const { min, max } = g.boundingBox!;
    assert.ok(min.y >= -1e-3 && max.y < 0.2 && max.x - min.x < 0.11 && max.z - min.z < 0.11, h.label);
    assert.ok(g.getAttribute('position').count / 3 <= 50, `${h.label}: ${g.getAttribute('position').count / 3}`);
    g.dispose();
  }
});

test('the thing sits on the right arm (dumbbells on both) and leaves nothing behind', () => {
  const { group, right, left } = person();
  const one = prop();
  assert.equal(one.attach(group), true);
  assert.deepEqual([right.children.length, left.children.length], [1, 0]);
  assert.equal(one.attach(group), true, 'again: nothing new');
  assert.equal(right.children.length, 1);
  one.dispose();
  const two = prop(true);
  two.attach(group);
  assert.deepEqual([right.children.length, left.children.length], [1, 1]);
  two.dispose();
  assert.deepEqual([right.children.length, left.children.length], [0, 0]);
});

test('dumbbells come in pairs, but none goes into the hand that is on a cane', () => {
  for (const p of PROPS) assert.deepEqual([inBothHands(p, false), inBothHands(p, true)], [p === 'dumbbell', false], p);
});

test('no body yet, or something of their own in the hand: nothing is put there', () => {
  assert.equal(prop().attach(new THREE.Group()), false);
  const { group, right } = person();
  const p = prop();
  p.attach(group);
  p.hold(1);
  right.add(Object.assign(new THREE.Mesh(), { name: 'ao-held' }));
  assert.equal(p.attach(group), false);
  assert.equal(right.children.filter(c => c.name === 'ao-routine-prop').length, 0);
  assert.ok(near(right.quaternion, new THREE.Quaternion()), 'and the arm is given back');
});

test('holding never piles up, whether the clip writes the arm each frame or stands still', () => {
  const { group, right } = person();
  const clip = new THREE.Quaternion().setFromEuler(new THREE.Euler(0.4, 0.2, 0));
  const p = prop();
  p.attach(group);
  right.quaternion.copy(clip);
  for (let i = 0; i < 5; i++) p.hold(0.5); // the clip stands still
  const half = right.quaternion.clone();
  right.quaternion.copy(clip); // the clip writes again
  p.hold(0.5);
  assert.ok(near(right.quaternion, half));
  assert.ok(near(half, clip.clone().slerp(HOLD_TURN, 0.5)));
  p.hold(1);
  assert.ok(near(right.quaternion, HOLD_TURN));
  p.hold(0);
  assert.ok(near(right.quaternion, clip), 'let go: where the clip had it');
  p.hold(1);
  p.dispose();
  assert.ok(near(right.quaternion, clip));
});

test('in use: the can pours and the tongs are over the fire, each with an arm of its own that moves; taken up and put down without a jump', () => {
  assert.deepEqual(Object.keys(HAND_USE).sort(), ['pour', 'tongs']);
  for (const [name, use] of Object.entries(HAND_USE)) {
    const { group, right } = person();
    const p = new HandProp(new THREE.BufferGeometry(), new THREE.MeshBasicMaterial(), false, use);
    p.attach(group);
    p.hold(1, { use, lift: 0, seconds: 0 });
    assert.ok(near(right.quaternion, HOLD_TURN), 'begins where the arm held it');
    p.hold(1, { use, lift: 1, seconds: 0 });
    // The hand hangs along -x at bind pose: in use it is in front, not beside the hip.
    const hand = new THREE.Vector3(-1, 0, 0).applyQuaternion(right.quaternion);
    assert.ok(hand.z > 0.85 && hand.y > -0.1, `${name}: ${hand.toArray()}`);
    const start = right.quaternion.clone();
    let most = 0;
    for (let t = 0; t < 4; t += 0.05) {
      const before = right.quaternion.clone();
      p.hold(1, { use, lift: 1, seconds: t });
      assert.ok(t === 0 || before.angleTo(right.quaternion) < 0.05, 'smooth');
      most = Math.max(most, start.angleTo(right.quaternion));
    }
    assert.ok(most > 0.08, `${name} moves`);
    p.dispose();
    assert.ok(near(right.quaternion, new THREE.Quaternion()), 'and the arm is given back');
  }
});

test('the water falls in front of the hand and below the can, and only when it pours', () => {
  const lowest = (p: RoutineProp) => {
    const g = mergeParts(propParts(p));
    g.computeBoundingBox();
    const { min, max } = g.boundingBox!;
    g.dispose();
    return { y: min.y, z: max.z };
  };
  assert.ok(lowest('pour').y < lowest('can').y - 0.05);
  assert.ok(lowest('pour').z > 0.15);
});
