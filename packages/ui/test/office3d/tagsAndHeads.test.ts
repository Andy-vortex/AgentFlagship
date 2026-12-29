// Name tags against the heads of the people they belong to: the real office at the camera it opens with, real
// characters, and the layout the tags get there. No tag of any size covers a head (block SW-FC-R).
import assert from 'node:assert/strict';
import test from 'node:test';
import { createElement } from 'react';
import * as THREE from 'three';
import { mountScene } from '../fixtures/mountScene.ts';
import { officeProps } from '../fixtures/wholeOffice.ts';
import { notingContext } from './notingContext.ts';
import { demoTeam } from '../../src/office3d/logic/demoTeam.ts';
import { TAG_PRIORITY, layoutTags, type PreviousTag, type Rect, type TagInput, type TagPlacement } from '../../src/office3d/logic/tags.ts';

const { SceneRoot } = await import('../../src/office3d/scene/OfficeCanvas.tsx');

const TEAM = new Map(demoTeam(20).map(m => [m.id, m.activity]));
/** Width of a whole tag by what its second line says, measured in the browser. */
const WIDTH = { working: 192, resting: 100, waitingUser: 148, waitingColleague: 128 } as Record<string, number>;
const common = (a: Rect, b: Rect) => Math.max(0, Math.min(a.right, b.right) - Math.max(a.left, b.left)) * Math.max(0, Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top));
const boxOf = (p: TagPlacement): Rect => ({ left: p.left, top: p.top, right: p.left + p.width, bottom: p.top + p.height });

async function office(level: number, there: number, width: number, height: number) {
  let anchors: TagInput[] = [];
  const room: { current: (() => Rect | null) | null } = { current: null };
  const camera = new THREE.PerspectiveCamera(30, width / height, 0.1, 80);
  const props = { ...officeProps({ level: level as never, full: false, there }), insetTop: 58, onAnchors: (a: TagInput[]) => { anchors = a; }, roomBoundsReaderRef: room };
  const m = await mountScene(createElement(SceneRoot, props as never), { width, height, camera, gl: canvas => new THREE.WebGLRenderer({ canvas, context: notingContext().context }) });
  try {
    for (let turns = 0; props.people.some(p => !m.scene.getObjectByName('person:' + p.id)?.getObjectByName('head-mesh')); turns++) {
      assert.ok(turns < 5000, 'the characters never came');
      await m.play(0.05);
      await new Promise(done => setImmediate(done));
    }
    await m.play(3);
    camera.updateMatrixWorld();
    m.scene.updateMatrixWorld(true);
    const heads = new Map<string, Rect>();
    const v = new THREE.Vector3();
    for (const p of props.people) {
      const mesh = m.scene.getObjectByName('person:' + p.id)!.getObjectByName('head-mesh') as THREE.SkinnedMesh;
      const box = { left: Infinity, top: Infinity, right: -Infinity, bottom: -Infinity };
      for (let i = 0; i < mesh.geometry.attributes.position.count; i++) {
        mesh.getVertexPosition(i, v).applyMatrix4(mesh.matrixWorld).project(camera);
        const x = ((v.x + 1) / 2) * width, y = ((1 - v.y) / 2) * height;
        box.left = Math.min(box.left, x); box.right = Math.max(box.right, x); box.top = Math.min(box.top, y); box.bottom = Math.max(box.bottom, y);
      }
      heads.set(p.id, box);
    }
    return { anchors, heads, roomRect: room.current!()! };
  } finally {
    await m.unmount();
  }
}

/** As ui/TagLayer.tsx hands them on: 14 px above the head point, sizes as measured. */
const sized = (a: TagInput): TagInput => {
  const activity = TEAM.get(a.id)!;
  return { ...a, y: a.y - 14, width: WIDTH[activity], height: 36, compactWidth: 96, compactHeight: 28, minimalWidth: 30, minimalHeight: 30, nameHeight: 18, priority: activity === 'waitingUser' ? TAG_PRIORITY.waiting : TAG_PRIORITY.normal };
};
const controls = (w: number, h: number): Rect[] => [{ left: 0, top: 0, right: w, bottom: 58 }, { left: 12, top: h - 48, right: w - 12, bottom: h - 12 }];

for (const [level, there, width, height] of [[2, 20, 1020, 716], [4, 20, 1180, 816], [6, 20, 1020, 716], [6, 8, 1020, 716], [2, 20, 560, 600]] as const) {
  test(`${there} people in the office of level ${level} at ${width}x${height}: no name tag covers a head, and the place kept free is where the head is`, async () => {
    const { anchors, heads, roomRect } = await office(level, there, width, height);
    assert.equal(anchors.length, there);
    for (const a of anchors) {
      const head = heads.get(a.id)!;
      assert.ok(a.face, `nobody says where the head of ${a.id} is`);
      const share = common(a.face!, head) / ((head.right - head.left) * (head.bottom - head.top));
      assert.ok(share > 0.8, `${a.id}: only ${(share * 100).toFixed(0)}% of the head is in the place kept free`);
    }
    const tags = anchors.map(sized);
    const placed = layoutTags(tags, { viewWidth: width, viewHeight: height, obstacles: controls(width, height), roomRect });
    for (const p of placed) {
      assert.ok(p.visible, p.id);
      for (const a of anchors) assert.equal(common(boxOf(p), a.face!), 0, `the ${p.size} tag of ${p.id} covers the head of ${a.id}`);
      const tag = tags.find(t => t.id === p.id)!;
      if (tag.priority === TAG_PRIORITY.waiting) assert.notEqual(p.size, 'minimal', `${p.id} waits for the user without a name`);
    }
  });
}

test('while one person crosses the office no head is covered by more than a sliver, and the tags of the others seldom move', async () => {
  const [width, height] = [1020, 716];
  const { anchors, roomRect } = await office(2, 20, width, height);
  let previous = new Map<string, PreviousTag>();
  let last: TagPlacement[] | null = null;
  let moved = 0;
  const steps = 200;
  for (let s = 0; s < steps; s++) {
    const [dx, dy] = [s * 1.5, s * 0.6];
    const now = anchors.map((a, i) => i !== 2 ? a : { ...a, x: a.x + dx, y: a.y + dy, face: { left: a.face!.left + dx, right: a.face!.right + dx, top: a.face!.top + dy, bottom: a.face!.bottom + dy } });
    const placed = layoutTags(now.map(sized), { viewWidth: width, viewHeight: height, obstacles: controls(width, height), roomRect, previous });
    for (const p of placed) for (const a of now) assert.ok(common(boxOf(p), a.face!) <= 0.05 * common(a.face!, a.face!), `step ${s}: the tag of ${p.id} covers ${a.id}`);
    if (last) placed.forEach((p, i) => { if (i !== 2 && Math.hypot(p.left - last![i].left, p.top - last![i].top) > 6) moved++; });
    previous = new Map(placed.map(p => [p.id, { lift: p.lift, shift: p.shift, size: p.size }]));
    last = placed;
  }
  assert.ok(moved <= 0.25 * steps, `tags of people who sit still jumped ${moved} times in ${steps} steps`);
});
