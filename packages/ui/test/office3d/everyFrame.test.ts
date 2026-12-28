// Who and what is drawn in full fits the camera of the very same frame (scene/frameOrder.ts): on the way from a close view
// to the whole room no picture shows the full versions of the one and all of the other. Told by drawing every frame of the
// way a second time without letting the clock go on: had anything been decided a frame late, the second one would differ.
import assert from 'node:assert/strict';
import { after, test } from 'node:test';
import { createElement } from 'react';
import * as THREE from 'three';
import { officeProps } from '../fixtures/wholeOffice.ts';
import { mountScene } from '../fixtures/mountScene.ts';
import { notingContext } from './notingContext.ts';
import { APPEARANCE_REGISTRY } from '../../src/office3d/logic/appearance.ts';
import { demoTeam } from '../../src/office3d/logic/demoTeam.ts';
import { zoneBounds } from '../../src/office3d/logic/officePlan.ts';
import { FRAME_ORDER } from '../../src/office3d/scene/frameOrder.ts';

const { SceneRoot } = await import('../../src/office3d/scene/OfficeCanvas.tsx');
const { rereadDemoLooks } = await import('../../src/office3d/hooks/useMemberProfile.ts');
// Everybody has something on the head and on the desk: those have a simple version too.
const keyOf = (place: string) => Object.values(APPEARANCE_REGISTRY).find(e => e.place === place && e.kind === 'procedural')!.key;
(globalThis.window as unknown as Record<string, unknown>).__AO_OFFICE3D_LOOKS__ = demoTeam(20).map(m => ({ agentId: m.id, equipment: { head: keyOf('head'), desk: keyOf('desk') } }));
rereadDemoLooks();
const VIEW = { width: 780, height: 800 };
const camera = new THREE.PerspectiveCamera(30, VIEW.width / VIEW.height, 0.1, 80);
camera.position.set(6, 7, 8);
let gl!: THREE.WebGLRenderer;
const office = await mountScene(null, { ...VIEW, camera, gl: canvas => (gl = new THREE.WebGLRenderer({ canvas, context: notingContext().context })) });
after(office.unmount);

const base = { ...officeProps({ level: 6, full: false }), reducedMotion: false };
let props = base;
const show = (more: Partial<typeof base>) => office.render(createElement(SceneRoot, props = { ...props, ...more }));
/** The page's clock is the test's: breathing and everything else that goes by it stands still between two frames. */
let now = 1000;
performance.now = () => now;
const frame = async (ms: number) => {
  now += ms;
  await office.play(ms / 1000, ms / 1000);
  return gl.info.render.triangles;
};
/** The same moment once more: two billionths of a second, in which nothing gets anywhere. */
const again = async () => {
  const { frame: number } = gl.info.render;
  const drawn = await frame(2e-6);
  assert.equal(gl.info.render.frame, number + 1, 'one more was drawn');
  return drawn;
};
const settle = async () => { for (let i = 0; i < 12; i++) await frame(200); };
const wheel = async (deltaY: number) => office.send('wheel', { deltaY, clientX: VIEW.width / 2, clientY: VIEW.height / 2 });
await show({});
for (let quiet = 0, last = 0; quiet < 25;) {
  await frame(50);
  await new Promise(done => setImmediate(done));
  const { geometries } = gl.info.memory;
  quiet = geometries === last ? quiet + 1 : 0;
  last = geometries;
}

test('the camera moves first, then who is somewhere else at once, then it is decided what is drawn in full, then the rest', () => {
  assert.ok(FRAME_ORDER.camera < FRAME_ORDER.placed && FRAME_ORDER.placed < FRAME_ORDER.detail && FRAME_ORDER.detail < 0);
});

test('who is near is worked out while the camera moves, and not once more when it has come to rest', async () => {
  // The driver looks at everybody as at a ball of this size; nothing else in the room is one.
  const { intersectsSphere } = THREE.Frustum.prototype;
  let looks = 0;
  THREE.Frustum.prototype.intersectsSphere = function (ball) {
    if (ball.radius === 0.3) looks += 1;
    return intersectsSphere.call(this, ball);
  };
  try {
    await show({ cameraCommand: { seq: (props.cameraCommand?.seq ?? 0) + 1, move: { kind: 'zone', zone: 'desks', bounds: zoneBounds(base.plan, 'desks')! } } });
    await frame(100);
    await frame(100);
    assert.ok(looks >= 20, `${looks} looks on the way`);
    await settle();
    looks = 0;
    const { frame: number } = gl.info.render;
    for (let i = 0; i < 5; i++) await frame(33);
    assert.equal(gl.info.render.frame, number + 5, 'drawn all the same');
    assert.equal(looks, 0);
  } finally {
    THREE.Frustum.prototype.intersectsSphere = intersectsSphere;
  }
});

for (const ms of [16, 33, 66, 100, 250]) test(`no frame of ${ms} ms is drawn with what was decided for the one before`, async () => {
  let token = props.resetToken;
  let turns = 0;
  for (const zone of ['desks', 'meeting', 'lounge'] as const) {
    await show({ cameraCommand: { seq: (props.cameraCommand?.seq ?? 0) + 1, move: { kind: 'zone', zone, bounds: zoneBounds(base.plan, zone)! } } });
    await settle();
    for (let i = 0; i < 30; i++) await wheel(-120);
    await settle();
    const close = camera.position.clone();
    await show({ resetToken: ++token });
    let far = 0;
    let before = await again();
    for (let t = 0; t < 1200; t += ms) {
      const first = await frame(ms);
      const second = await again();
      assert.equal(second, first, `home from ${zone}, ${t + ms} ms on the way: ${first} triangles, and ${second} in the same moment`);
      if (first !== before) turns += 1;
      before = first;
      far = Math.max(far, camera.position.distanceTo(close));
    }
    assert.ok(far > 5, `the camera went ${far} m`);
  }
  assert.ok(turns > 3, 'what is drawn changes on the way');
});
