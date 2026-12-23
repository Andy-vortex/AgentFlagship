// The last step of the gestures (block SW-F-R2): what the scene is told really shows on the people and the chairs. The
// real Person and InstancedFurniture are mounted by React Three Fiber on a renderer that draws nothing, with the real
// character models; the frames are the test's own. The office view itself is rendered by React with a scene in its place
// that only writes down what it is given. The sources are compiled by Vite in this process.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, afterEach, test } from 'node:test';
import { PassThrough } from 'node:stream';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { join } from 'node:path';
import React from 'react';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import type { OfficeCanvasProps, ScenePerson } from '../../src/office3d/scene/OfficeCanvas.tsx';
import type { DeskPlace, Spot } from '../../src/office3d/logic/layout.ts';
import type { ModelCache } from '../../src/office3d/scene/modelCache.ts';

const root = fileURLToPath(new URL('../../', import.meta.url));
interface TestPage { __AO_CANVAS_PROPS__?: OfficeCanvasProps; __AO_CHAIRS_BACK__?: readonly string[]; __AO_ALL_REST__?: boolean; __AO_OFFICE3D_GESTURE_LOG__?: Array<{ id: string; what: string }> }
const page = globalThis as unknown as TestPage;
const events = new EventTarget();
Object.assign(globalThis, {
  window: globalThis, IS_REACT_ACT_ENVIRONMENT: true, location: new URL('http://127.0.0.1/'), devicePixelRatio: 1,
  addEventListener: events.addEventListener.bind(events), removeEventListener: events.removeEventListener.bind(events),
  // Only asked whether the page can draw in 3D.
  document: { createElement: () => ({ getContext: () => ({}) }), documentElement: { dataset: {}, style: {}, classList: { add: () => {}, remove: () => {}, toggle: () => {} } }, visibilityState: 'visible', addEventListener: () => {}, removeEventListener: () => {} },
});
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const STUBS: Record<string, string> = {
  // The view's own scene, for the last part of this file.
  '/src/office3d/scene/OfficeCanvas.tsx': 'export default props => { globalThis.__AO_CANVAS_PROPS__ = props; return null; };',
};
const SAID_HERE: ReadonlyArray<[string, string, string]> = [
  // Whose chair is rolled back is the hook's to say (useGestures.test.ts); here the test says it.
  ['/hooks/useIdleMotion.ts', 'return { ...gesturing, doorOpen };', 'return { ...gesturing, chairsBack: globalThis.__AO_CHAIRS_BACK__ ?? gesturing.chairsBack, doorOpen };'],
  // Room for a chip on everybody, so the cap (bubbles.test.ts) hides no wrong one.
  ['/logic/bubbles.ts', 'export const MAX_CHIPS = 6;', 'export const MAX_CHIPS = 20;'],
  // The stand-in people, all at rest at once: more than there are seats in the lounge.
  ['/logic/demoTeam.ts', 'const activity = PATTERN[i];', "const activity = globalThis.__AO_ALL_REST__ ? 'resting' : PATTERN[i];"],
];
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null, ws: false }, optimizeDeps: { noDiscovery: true, include: [] },
  plugins: [{
    name: 'stand-ins', enforce: 'pre',
    load: (id: string) => Object.entries(STUBS).find(([path]) => id.replaceAll('\\', '/').endsWith(path))?.[1],
    transform: (code: string, id: string) => {
      const own = SAID_HERE.find(([path]) => id.replaceAll('\\', '/').endsWith(path));
      if (!own) return undefined;
      assert.ok(code.includes(own[1]), own[0]);
      return code.replace(own[1], own[2]);
    },
  }],
});
after(() => vite.close());
const load = <T>(path: string) => vite.ssrLoadModule(path) as Promise<T>;
const { createRoot, act, extend } = await import('@react-three/fiber');
extend(THREE as unknown as Parameters<typeof extend>[0]);
const { Person } = await load<typeof import('../../src/office3d/scene/Person.tsx')>('/src/office3d/scene/Person.tsx');
const { InstancedFurniture } = await load<typeof import('../../src/office3d/scene/InstancedFurniture.tsx')>('/src/office3d/scene/InstancedFurniture.tsx');
const { SceneContext, SceneRuntime } = await load<typeof import('../../src/office3d/scene/sceneContext.ts')>('/src/office3d/scene/sceneContext.ts');
const { playGesture } = await load<typeof import('../../src/office3d/scene/gestures.ts')>('/src/office3d/scene/gestures.ts');
const { playEmote } = await load<typeof import('../../src/office3d/scene/personMotion.ts')>('/src/office3d/scene/personMotion.ts');
const { CHAIR_AT, chairPlace } = await load<typeof import('../../src/office3d/scene/instancing.ts')>('/src/office3d/scene/instancing.ts');
const { mouthCorners } = await load<typeof import('../../src/office3d/scene/worriedFace.ts')>('/src/office3d/scene/worriedFace.ts');
const { eyeCorners } = await load<typeof import('../../src/office3d/scene/closedEyes.ts')>('/src/office3d/scene/closedEyes.ts');
const { CHARACTER_MODELS } = await load<typeof import('../../src/office3d/logic/profile.ts')>('/src/office3d/logic/profile.ts');
const { PLAN } = await load<typeof import('../../src/office3d/logic/layout.ts')>('/src/office3d/logic/layout.ts');
const { planOfficeRoom } = await load<typeof import('../../src/office3d/logic/officePlan.ts')>('/src/office3d/logic/officePlan.ts');
const { renderToPipeableStream } = await import('react-dom/server');
const { Office3DView } = await load<typeof import('../../src/office3d/Office3DView.tsx')>('/src/office3d/Office3DView.tsx');

const MODEL = CHARACTER_MODELS[1];
const gltf = await (async () => {
  const buf = readFileSync(new URL(`../../public${MODEL}`, import.meta.url));
  const loader = new GLTFLoader().register(() => ({ name: 'no-images', loadTexture: () => Promise.resolve(new THREE.Texture()) }));
  return loader.parseAsync(buf.buffer.slice(buf.byteOffset, buf.byteOffset + buf.byteLength), '');
})();
/** Only the characters come; the furniture made of models stays away. */
const models = {
  load: (path: string) => (path === MODEL ? Promise.resolve({ gltf, offset: new THREE.Vector3(), size: new THREE.Vector3(1, 1, 1) }) : new Promise(() => {})),
} as unknown as ModelCache;

const seat: Spot = { x: 0, z: PLAN.seat, kind: 'desk', rotationY: Math.PI, pose: 'sit', way: [{ x: 0, z: 1.4 }] };
const board: Spot = { x: 2, z: 0, kind: 'waiting', rotationY: 0, pose: 'stand', way: [] };
const person = (id: string, more: Partial<ScenePerson> = {}): ScenePerson => ({ id, model: MODEL, spot: seat, working: false, ...more });

let unmount: (() => Promise<unknown>) | null = null;
afterEach(async () => {
  await unmount?.();
  unmount = null;
  delete page.__AO_OFFICE3D_GESTURE_LOG__;
  delete page.__AO_CHAIRS_BACK__;
  delete page.__AO_ALL_REST__;
});

/** A scene of React Three Fiber that draws nothing. */
async function mountScene(reducedMotion = false) {
  const canvas = { width: 800, height: 600, style: {}, addEventListener: () => {}, removeEventListener: () => {} } as unknown as HTMLCanvasElement;
  const gl = { domElement: canvas, render: () => {}, setSize: () => {}, setPixelRatio: () => {}, shadowMap: {}, xr: { addEventListener: () => {}, removeEventListener: () => {} } } as unknown as THREE.WebGLRenderer;
  const runtime = new SceneRuntime(models, reducedMotion);
  const scene = createRoot(canvas);
  scene.configure({ gl, frameloop: 'never', size: { width: 800, height: 600, top: 0, left: 0 } });
  let store: ReturnType<typeof scene.render> | null = null;
  let clock = 0;
  unmount = () => act(async () => scene.unmount());
  const stage = {
    runtime,
    get scene() { return store!.getState().scene; },
    show: async (children: React.ReactNode, seconds = 0.05) => {
      await act(async () => { store = scene.render(React.createElement(SceneContext.Provider, { value: runtime }, children)); });
      await stage.run(seconds);
    },
    /** Frames of 1/60 s, and the matrices as the renderer has them when it draws. */
    run: async (seconds: number, each?: () => void) => {
      for (let t = 0; t < seconds; t += 1 / 60) {
        clock += 1 / 60;
        await act(async () => store!.getState().advance(clock));
        stage.scene.updateMatrixWorld();
        each?.();
      }
    },
  };
  return stage;
}
const people = (list: readonly ScenePerson[]) => list.map(p => React.createElement(Person, { key: p.id, ...p, selected: false, onPick: () => {} }));
const log = () => (page.__AO_OFFICE3D_GESTURE_LOG__ ??= []);

type Stage = Awaited<ReturnType<typeof mountScene>>;
const groupOf = (s: Stage, id: string) => s.scene.getObjectByName('person:' + id)!;
const headOf = (s: Stage, id: string) => groupOf(s, id).getObjectByName('head-mesh') as THREE.SkinnedMesh;

/** How high the left eye is where the skeleton puts its corners. */
function eyeHeight(s: Stage, id: string): number {
  const head = headOf(s, id);
  const { position, uv } = head.geometry.attributes;
  const toHead = groupOf(s, id).getObjectByName('head')!.matrixWorld.clone().invert();
  const y = eyeCorners(position, uv, 1).map(i => head.localToWorld(head.applyBoneTransform(i, new THREE.Vector3().fromBufferAttribute(position, i))).applyMatrix4(toHead).y);
  return Math.max(...y) - Math.min(...y);
}
/** Middle of the mouth against its corners: below zero is a smile. */
function mouthSag(s: Stage, id: string): number {
  const own = gltf.scene.getObjectByName('head-mesh') as THREE.SkinnedMesh;
  const p = headOf(s, id).geometry.getAttribute('position');
  const corners = mouthCorners(own.geometry.getAttribute('position'), own.geometry.getAttribute('uv'));
  const mean = (list: number[]) => list.reduce((sum, i) => sum + p.getY(i), 0) / list.length;
  return mean(corners.filter(i => Math.abs(p.getX(i)) < 0.02)) - mean(corners.filter(i => Math.abs(p.getX(i)) > 0.03));
}
const shut = (s: Stage, id: string) => eyeHeight(s, id) < 0.03;

test('somebody whose work went wrong has a worried face, and smiles again when it is put right', async () => {
  const s = await mountScene();
  log();
  await s.show(people([person('codex'), person('kimi', { spot: board })]));
  assert.ok(mouthSag(s, 'codex') < -0.004, 'born smiling');
  await s.show(people([person('codex', { worried: true }), person('kimi', { spot: board })]));
  assert.ok(mouthSag(s, 'codex') > 0.004, `the corners of the mouth are down: ${mouthSag(s, 'codex')}`);
  assert.ok(mouthSag(s, 'kimi') < -0.004, 'nobody else');
  assert.deepEqual(log(), [{ id: 'codex', what: 'worried' }]);
  await s.show(people([person('codex'), person('kimi', { spot: board })]));
  assert.ok(mouthSag(s, 'codex') < -0.004);
  assert.deepEqual(log().at(-1), { id: 'codex', what: 'smiling' });
});

test('the lunch break: whoever sits has the eyes shut, whoever stands has them open, with reduced motion too; and they open again', async () => {
  for (const reduced of [false, true]) {
    const s = await mountScene(reduced);
    page.__AO_OFFICE3D_GESTURE_LOG__ = [];
    await s.show(people([person('a', { napping: true }), person('b', { napping: true, spot: board }), person('c')]));
    assert.deepEqual(['a', 'b', 'c'].map(id => shut(s, id)), [true, false, false], `reduced motion ${reduced}`);
    assert.deepEqual(log(), [{ id: 'a', what: 'eyes-shut' }]);
    await s.show(people([person('a'), person('b'), person('c')]));
    assert.equal(shut(s, 'a'), false);
    assert.deepEqual(log().at(-1), { id: 'a', what: 'eyes-open' });
    await unmount!();
    unmount = null;
  }
});

test('the scene says who of the sleepers is up: on the way and during a gesture, and nobody after that', async () => {
  const s = await mountScene();
  const heard: string[][] = [];
  const quit = s.runtime.listenStirring(ids => heard.push([...ids]));
  await s.show(people([person('a', { napping: true, spot: board }), person('b')]));
  assert.deepEqual(heard, [], 'whoever is awake anyway is no news');
  await s.show(people([person('a', { napping: true }), person('b')]));
  assert.deepEqual(heard, [['a']], 'walks to the seat');
  assert.equal(shut(s, 'a'), false);
  await s.run(8);
  assert.deepEqual(heard, [['a'], []]);
  assert.equal(shut(s, 'a'), true);
  playGesture('a', { gesture: 'glance', at: { x: 9, z: 1 } });
  playGesture('b', { gesture: 'glance', at: { x: 9, z: 1 } });
  await s.run(0.5);
  assert.deepEqual(heard.at(-1), ['a']);
  assert.equal(shut(s, 'a'), false);
  await s.run(4);
  assert.deepEqual(heard.at(-1), []);
  assert.equal(shut(s, 'a'), true);
  playGesture('a', { gesture: 'glance', at: { x: 9, z: 1 } });
  await s.run(0.5);
  quit();
  assert.deepEqual(heard.at(-1), [], 'no scene, nobody is up');
});

/** Meshes the renderer draws now: a draw call each. */
function drawn(s: Stage): THREE.Mesh[] {
  const out: THREE.Mesh[] = [];
  s.scene.traverseVisible(o => { if ((o as THREE.Mesh).isMesh) out.push(o as THREE.Mesh); });
  return out;
}

test('six people sweat: one more draw call for all of them, each drop at its own temple; two folders are one as well', async () => {
  const s = await mountScene(true);
  const ids = ['a', 'b', 'c', 'd', 'e', 'f'];
  const at = (i: number): Spot => ({ ...board, x: i });
  await s.show(people(ids.map((id, i) => person(id, { spot: at(i) }))));
  const before = drawn(s).length;
  await s.show(people(ids.map((id, i) => person(id, { spot: at(i), sweating: true }))));
  assert.equal(drawn(s).length, before + 1, 'one draw call for six drops');
  const drops = s.scene.getObjectByName('ao-sweat') as THREE.InstancedMesh;
  assert.equal(drops.count, 6);
  const m = new THREE.Matrix4();
  ids.forEach((id, i) => {
    drops.getMatrixAt(i, m);
    const drop = new THREE.Vector3().setFromMatrixPosition(m);
    const head = new THREE.Vector3().setFromMatrixPosition(groupOf(s, id).getObjectByName('head')!.matrixWorld);
    assert.ok(Math.abs(Math.abs(drop.x - head.x) - 0.25) < 0.03 && drop.y > head.y + 0.1, `${id}: ${drop.toArray()} beside ${head.toArray()}`);
  });
  await s.show(people(ids.map((id, i) => person(id, { spot: at(i), carrying: i < 2 }))));
  assert.equal(s.scene.getObjectByName('ao-sweat'), undefined);
  assert.equal(drawn(s).length, before + 1, 'one draw call for two folders');
  assert.equal((s.scene.getObjectByName('ao-folder') as THREE.InstancedMesh).count, 2);
  await s.show(people(ids.map((id, i) => person(id, { spot: at(i) }))));
  assert.equal(drawn(s).length, before);
});

test('the drop goes with the head and rests between two runs', async () => {
  const s = await mountScene();
  await s.show(people([person('a', { spot: board, sweating: true })]));
  let seen = 0;
  let gone = 0;
  const m = new THREE.Matrix4();
  playGesture('a', { gesture: 'nod' });
  await s.run(0.2);
  // performance.now() is the clock of the drop: look at a run of it by moving that clock.
  const real = performance.now.bind(performance);
  let t = real();
  performance.now = () => (t += 1000 / 60);
  try {
    await s.run(3, () => {
      const drops = s.scene.getObjectByName('ao-sweat') as THREE.InstancedMesh;
      if (!drops.visible) return void gone++;
      seen++;
      drops.getMatrixAt(0, m);
      const at = new THREE.Vector3().setFromMatrixPosition(m.premultiply(groupOf(s, 'a').getObjectByName('head')!.matrixWorld.clone().invert()));
      assert.ok(Math.abs(Math.abs(at.x) - 0.25) < 1e-4 && Math.abs(at.z - 0.1) < 1e-4 && at.y <= 0.2 + 1e-4 && at.y >= 0.07 - 1e-4, String(at.toArray()));
    });
  } finally {
    performance.now = real;
  }
  assert.ok(seen > 60 && gone > 20, `${seen} ${gone}`);
});

test('a seat that stays where it is: whoever cannot leave it is never lifted, neither by a gesture nor by a cheer', async () => {
  const s = await mountScene();
  await s.show(people([person('free'), person('fixed', { seatFixed: true })]));
  const rest = { free: groupOf(s, 'free').position.y, fixed: groupOf(s, 'fixed').position.y };
  for (const start of [(id: string) => playGesture(id, { gesture: 'cheer', at: 'user' }), (id: string) => playGesture(id, { gesture: 'hop' }), (id: string) => playEmote(id, 'jump')]) {
    const most = { free: 0, fixed: 0 };
    start('free');
    start('fixed');
    await s.run(2.5, () => {
      for (const id of ['free', 'fixed'] as const) most[id] = Math.max(most[id], Math.abs(groupOf(s, id).position.y - rest[id]));
    });
    assert.ok(most.free > 0.02, `everybody else jumps: ${most.free}`);
    assert.equal(most.fixed, 0);
  }
});

const plan = planOfficeRoom({ level: 0 }, 1);
const deskOf = (memberId: string, x: number, more: Partial<DeskPlace> = {}): DeskPlace => ({ memberId, x, z: 0, occupied: true, ...more }) as DeskPlace;
const furniture = (desks: readonly DeskPlace[]) => React.createElement(InstancedFurniture, { plan, desks, screens: desks.map(() => ({ color: '#ffffff', glow: 0 })) as never, pieces: [], lamps: 0 });

/** How far the chairs drawn now are from their desks. */
function chairsNow(s: Stage, desks: readonly DeskPlace[]): number[] {
  const batches = drawn(s).filter((o): o is THREE.InstancedMesh => (o as THREE.InstancedMesh).isInstancedMesh && (o as THREE.InstancedMesh).count === desks.length && o.castShadow);
  const m = new THREE.Matrix4();
  assert.ok(batches.length > 0, 'chairs are drawn');
  return desks.map((d, i) => {
    batches[0].getMatrixAt(i, m);
    return Math.hypot(m.elements[12] - d.x, m.elements[14] - d.z);
  });
}

test('getting up: the chair rolls away from the desk, step by step and all the way, and back in when its owner has gone', async () => {
  const s = await mountScene();
  log();
  const working = [deskOf('codex', 0), deskOf('kimi', 1.2)];
  await s.show(furniture(working));
  const near = (a: number, b: number) => Math.abs(a - b) < 1e-3;
  assert.ok(near(chairsNow(s, working)[0], CHAIR_AT.seat));
  const follow = async (desks: readonly DeskPlace[], direction: 1 | -1, end: number) => {
    let last = chairsNow(s, desks)[0];
    let steps = 0;
    await s.show(furniture(desks));
    await s.run(3, () => {
      const [mine, other] = chairsNow(s, desks);
      assert.ok((mine - last) * direction >= -1e-6, `the wrong way: ${last} -> ${mine}`);
      if (Math.abs(mine - last) > 1e-6) steps++;
      assert.ok(near(other, CHAIR_AT.seat), 'the neighbour sits still');
      last = mine;
    });
    assert.ok(near(last, end), `comes to rest at ${end}: ${last}`);
    assert.ok(steps > 5, `rolls, does not jump: ${steps}`);
    assert.equal(s.runtime.busy, false);
  };
  await follow([deskOf('codex', 0, { chairBack: true }), working[1]], 1, CHAIR_AT.back);
  await follow([deskOf('codex', 0, { occupied: false }), working[1]], -1, CHAIR_AT.in);
  assert.deepEqual(log().filter(l => l.id === 'chair:codex').map(l => l.what), ['seat', 'back', 'in']);
  assert.equal(chairPlace(new THREE.Matrix4().makeTranslation(0, 0, 0.6), { x: 0, z: 0 }), null, 'on the way it is nowhere');
});

test('with reduced motion the chair is there at once', async () => {
  const s = await mountScene(true);
  await s.show(furniture([deskOf('codex', 0)]));
  // Not one frame later: nothing is set moving.
  await s.show(furniture([deskOf('codex', 0, { chairBack: true })]), 0);
  assert.ok(Math.abs(chairsNow(s, [deskOf('codex', 0)])[0] - CHAIR_AT.back) < 1e-3);
  assert.equal(s.runtime.busy, false);
});

// ---- The office view: what it gives the scene and the name tags ----

/** The view of the 20 stand-in people at `minutes` past midnight: what the scene is given, and the page. */
async function viewAt(minutes: number): Promise<{ scene: OfficeCanvasProps; html: string }> {
  Object.assign(globalThis, { __AO_OFFICE3D_TEAM__: 20, __AO_OFFICE3D_CLOCK__: minutes });
  delete page.__AO_CANVAS_PROPS__;
  let html = '';
  // React reminds of every layout effect that it does not run here, which is the point.
  const say = console.error;
  console.error = (...args: unknown[]) => { if (!String(args[0]).includes('useLayoutEffect does nothing on the server')) say(...args); };
  await new Promise<void>((resolve, reject) => {
    const out = new PassThrough();
    out.on('data', d => { html += d; });
    out.on('end', resolve);
    const stream = renderToPipeableStream(React.createElement(Office3DView), { onAllReady: () => stream.pipe(out), onError: reject });
  }).finally(() => { console.error = say; });
  return { scene: page.__AO_CANVAS_PROPS__!, html };
}
const zz = (html: string) => [...html.matchAll(/<div[^>]*data-testid="office3d-mood"[^>]*>/g)].map(([tag]) => tag).filter(tag => /data-mood="(lunch|asleep)"/.test(tag)).map(tag => /data-member="([^"]+)"/.exec(tag)![1]);

test('the view: the chair of whoever got up is rolled back, and nobody else\'s', async () => {
  const { scene: before } = await viewAt(600);
  assert.ok(before.desks.length > 3 && before.desks.every(d => !d.chairBack));
  const who = before.desks[2].memberId;
  page.__AO_CHAIRS_BACK__ = [who];
  const { scene } = await viewAt(600);
  assert.deepEqual(scene.desks.filter(d => d.chairBack).map(d => d.memberId), [who]);
});

test('the view: at noon those who rest are told to nap, at ten nobody; the Zz are over those who sit, never over somebody on their feet', async () => {
  const morning = await viewAt(600);
  assert.ok(morning.scene.people.length === 20 && morning.scene.people.every(p => !p.napping));
  assert.deepEqual(zz(morning.html), []);
  const lunch = await viewAt(750);
  assert.deepEqual(lunch.scene.people.filter(p => p.napping).map(p => p.id).sort(), ['codex', 'cursor', 'opencode', 'grok', 'droid', 'iflow'].sort());
  assert.deepEqual(zz(lunch.html).sort(), ['codex', 'cursor', 'opencode', 'grok', 'droid', 'iflow'].sort());
  // Everybody at rest: some find no seat and stand about.
  page.__AO_ALL_REST__ = true;
  const crowd = await viewAt(750);
  const byPose = (pose: Spot['pose']) => crowd.scene.people.filter(p => p.spot.pose === pose).map(p => p.id).sort();
  assert.ok(byPose('stand').length > 0 && byPose('sit').length > 6, 'some have a seat, some do not');
  assert.ok(crowd.scene.people.every(p => p.napping));
  assert.deepEqual(zz(crowd.html).sort(), byPose('sit'));
});
