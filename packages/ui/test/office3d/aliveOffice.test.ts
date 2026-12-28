// An office left open is alive: the whole scene (scene/OfficeCanvas.tsx SceneRoot) with twelve people, pets and rain, on
// a pretended screen of 60 frames a second and a pretended clock. Counted is what costs power, the pictures drawn, and
// looked at is what moves between them. No wall clock: every number here is the same on every machine.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { afterEach, test } from 'node:test';
import { createElement } from 'react';
import * as THREE from 'three';
import { officeProps } from '../fixtures/wholeOffice.ts';
import { mountScene, type MountedScene } from '../fixtures/mountScene.ts';
import { AWAKE_MS, QUIET_FPS } from '../../src/office3d/logic/framePace.ts';
import { cheaperQuality, dearerQuality, initialQuality, SLOW_FRAME_MS } from '../../src/office3d/logic/quality.ts';
import { LOOK_MS } from '../../src/office3d/scene/pictureCost.ts';
import type { OfficeCanvasProps } from '../../src/office3d/scene/OfficeCanvas.tsx';

const { SceneRoot } = await import('../../src/office3d/scene/OfficeCanvas.tsx');
const { act } = await import('@react-three/fiber');
const idle = JSON.parse(readFileSync(new URL('../../../../scripts/office3d-budget.json', import.meta.url), 'utf8')).idle as { picturesPerSecond: number; drawCallsPerSecond: number };
const HZ = 60;

// ---- The screen and its clock ---------------------------------------------------------------------

let now = 1000;
const waiting = new Map<number, (t: number) => void>();
let ticket = 0;
Object.assign(globalThis, {
  requestAnimationFrame: (f: (t: number) => void) => { waiting.set(++ticket, f); return ticket; },
  cancelAnimationFrame: (id: number) => { waiting.delete(id); },
});
performance.now = () => now;
/** The looks at whether a picture is done (scene/pictureCost.ts); every other timer is the real one. */
const looks: Array<{ at: number; f: () => void }> = [];
const later = globalThis.setTimeout;
globalThis.setTimeout = ((f: () => void, ms?: number, ...rest: unknown[]) => (ms === LOOK_MS ? looks.push({ at: now + ms, f }) : later(f, ms, ...rest))) as typeof setTimeout;
/** The graphics card: what it is called, how long it takes for a picture, how many draw calls one has, and until when it is at work. */
/** `late`: the browser is busy with the page until the picture is done, as without a graphics card; `mute`: no fence at all. */
const card = { name: 'a card', ms: 1, calls: 75, until: 0, late: false, mute: false };
/** A look by message comes at once, or as soon as the browser has time. */
class Channel {
  port1 = { onmessage: null as (() => void) | null, close: () => {} };
  port2 = { postMessage: () => { looks.push({ at: card.late ? Math.max(now, card.until) : now + 0.2, f: () => this.port1.onmessage?.() }); } };
}
Object.assign(globalThis, { MessageChannel: Channel });
/** One frame of the screen: whoever asked for it gets it. */
function tick(): void {
  const next = now + 1000 / HZ;
  for (let look = looks.shift(); look; look = looks.shift()) {
    if (look.at > next) { looks.unshift(look); break; }
    now = look.at;
    look.f();
  }
  now = next;
  const due = [...waiting.values()];
  waiting.clear();
  for (const f of due) f(now);
}

let mounted: MountedScene | null = null;
async function close(): Promise<void> {
  await mounted?.unmount();
  mounted = null;
  // React Three Fiber stops asking for frames by itself once nobody wants a picture.
  for (let i = 0; i < 100; i++) tick();
  assert.equal(waiting.size, 0, 'somebody still asks for frames after the view is closed');
  assert.equal(looks.length, 0, 'somebody still waits for a picture');
  Object.assign(card, { name: 'a card', ms: 1, calls: 75, until: 0, late: false, mute: false });
}
afterEach(close);

interface Office {
  scene: THREE.Scene;
  show: (more: Partial<OfficeCanvasProps>) => Promise<void>;
  /** Pictures drawn in each second; `look` sees every one, with the time since the one before. */
  run: (seconds: number, look?: (dt: number) => void) => Promise<number[]>;
  /** Averages the picture quality is lowered by. */
  times: number[];
  /** The quality the office is drawn in: it goes down when the scene asks for that, as in Office3DView. */
  level: () => number;
  pace: () => unknown;
}

/** A renderer that draws nothing and says when it was asked to. */
const counting = (drawn: () => void) => (canvas: HTMLCanvasElement) => {
  const nothing = () => {};
  const info = { memory: {}, render: { calls: 0, triangles: 0 } };
  const context = {
    SYNC_GPU_COMMANDS_COMPLETE: 1, SYNC_STATUS: 2, SIGNALED: 3, NAME: 4,
    fenceSync: () => { card.until = Math.max(card.until, now) + card.ms; return card.mute ? null : { at: card.until }; },
    getSyncParameter: (fence: { at: number }) => (now >= fence.at ? 3 : 0),
    getExtension: () => ({ UNMASKED_RENDERER_WEBGL: 4 }), getParameter: () => card.name,
    flush: nothing, deleteSync: nothing, isContextLost: () => false,
  };
  const shadowMap = { render: () => { info.render.calls += 25; } };
  // As three does it: the shadow pass is counted, then the counts begin again.
  const render = () => { shadowMap.render(); info.render.calls = card.calls - 25; drawn(); };
  return {
    domElement: canvas, render, getContext: () => context, compile: nothing, setSize: nothing, setPixelRatio: nothing, dispose: nothing, forceContextLoss: nothing,
    renderLists: { dispose: nothing }, shadowMap, xr: { addEventListener: nothing, removeEventListener: nothing }, info,
  } as unknown as THREE.WebGLRenderer;
};
const RAIN = { window: 'decor.window-view.rain' };
function team(): OfficeCanvasProps {
  const bare = officeProps({ level: 3, full: false, there: 12, decor: RAIN });
  return { ...bare, visible: true, reducedMotion: false, pets: { ...officeProps({ level: 3 }).pets!, still: false } };
}

async function open(more: Partial<OfficeCanvasProps> = {}): Promise<Office> {
  let pictures = 0;
  mounted = await mountScene(null, { width: 1440, height: 900, onDemand: true, gl: counting(() => { pictures++; }) });
  const { scene, render } = mounted;
  const times: number[] = [];
  let lower = 0;
  let higher = 0;
  let props: OfficeCanvasProps = { ...team(), onFrameTiming: ms => { times.push(ms); }, onTooDear: () => { lower++; }, onCheap: () => { higher++; }, ...more };
  const show = async (next: Partial<OfficeCanvasProps>) => {
    props = { ...props, ...next };
    await render(createElement(SceneRoot, props));
  };
  let last = now;
  const frame = (look?: (dt: number) => void) => {
    const before = pictures;
    tick();
    if (pictures === before) return;
    look?.((now - last) / 1000);
    last = now;
  };
  const run = async (seconds: number, look?: (dt: number) => void) => {
    const each: number[] = [];
    for (let s = 0; s < seconds; s++) {
      const before = pictures;
      await act(async () => { for (let i = 0; i < HZ; i++) frame(look); });
      each.push(pictures - before);
      for (; lower > 0; lower--) await show({ quality: cheaperQuality(props.quality, 1) });
      for (; higher > 0; higher--) await show({ quality: dearerQuality(props.quality, initialQuality({ devicePixelRatio: 1 }), 1) });
    }
    return each;
  };
  await show({});
  // The models are read over a few turns; a guard against hanging, not a claim about speed.
  for (let turns = 0, ready = 0; ready < 20; turns++) {
    assert.ok(turns < 5000, 'the models never came');
    await act(async () => { frame(); });
    await new Promise(done => setImmediate(done));
    ready = scene.getObjectsByProperty('name', 'person-body').length === props.people.length ? ready + 1 : 0;
  }
  return { scene, show, run, times, level: () => props.quality.level, pace: () => (globalThis.window as unknown as { __AO_OFFICE3D_STATS__: { pace: unknown } }).__AO_OFFICE3D_STATS__.pace };
}

const bodyOf = (o: Office, id: string) => o.scene.getObjectByName('person:' + id)!;
const armOf = (o: Office, id: string) => bodyOf(o, id).getObjectByName('arm-left')!;
const rainOf = (o: Office) => ((o.scene.getObjectByName('decor-fall') as THREE.Points).material as THREE.ShaderMaterial).uniforms.uTime as { value: number };
const petsOf = (o: Office) => {
  const corners: number[] = [];
  o.scene.getObjectByName('pets')!.traverse(c => {
    const mesh = c as THREE.Mesh;
    if (mesh.isMesh && !mesh.name.startsWith('hit-pet:')) corners.push(...Array.from(mesh.geometry.getAttribute('position').array).slice(0, 3000));
  });
  return corners;
};
const rates = (each: number[]) => each.every(n => n >= QUIET_FPS - 1 && n <= idle.picturesPerSecond);
/** Who sits at a desk and works. */
const typist = (props: OfficeCanvasProps) => props.people.find(p => p.working && p.spot.kind === 'desk' && p.spot.pose === 'sit')!.id;

// ---- What it does -----------------------------------------------------------------------------------

test('nobody touches it for a minute: people type, pets breathe and rain falls, at the low rate and no more', async () => {
  const o = await open();
  const id = typist(team());
  await o.run(AWAKE_MS / 1000 + 5);
  const seen = { arm: [] as THREE.Quaternion[], rain: [] as number[], pets: [] as number[][] };
  for (let i = 0; i < 20; i++) {
    const each = await o.run(2);
    for (const n of each) assert.ok(n <= idle.picturesPerSecond && n >= QUIET_FPS - 1, `${n} pictures in a second`);
    assert.equal(o.pace(), 'quiet');
    seen.arm.push(armOf(o, id).quaternion.clone());
    seen.rain.push(rainOf(o).value);
    seen.pets.push(petsOf(o));
  }
  for (let i = 1; i < 20; i++) {
    assert.ok(Math.abs(seen.rain[i] - seen.rain[i - 1] - 2) < 0.1, `two seconds of rain: ${seen.rain[i] - seen.rain[i - 1]}`);
    assert.ok(seen.pets[i].some((v, k) => Math.abs(v - seen.pets[i - 1][k]) > 1e-5), 'the pets stand still');
  }
  const turns = seen.arm.slice(1).map((q, i) => q.angleTo(seen.arm[i]));
  assert.ok(turns.filter(a => a > 0.005).length >= 8, `the hands hardly move: ${turns.map(a => a.toFixed(3))}`);
  assert.ok(o.times.every(ms => Math.abs(ms - 1000 / HZ) < 0.01), `the low rate is taken for a slow machine: ${o.times}`);
});

test('hidden: not one picture; shown again: it goes on, and nobody has jumped', async () => {
  const o = await open();
  await o.run(20);
  await o.show({ visible: false });
  await o.run(1);
  assert.deepEqual(await o.run(30), new Array(30).fill(0));
  assert.equal(o.pace(), 'hidden');
  assert.deepEqual([waiting.size, looks.length], [0, 0], 'nobody is even called: no frame asked for, no timer');
  const rain = rainOf(o).value;
  await o.show({ visible: true });
  const steps: number[] = [];
  let was = rain;
  const each = await o.run(3, () => { steps.push(rainOf(o).value - was); was = rainOf(o).value; });
  for (const n of each) assert.ok(n >= QUIET_FPS - 1 && n <= idle.picturesPerSecond + 1, `${n}`);
  assert.ok(Math.max(...steps) <= 0.1 + 1e-9, `half a minute of rain at once: ${Math.max(...steps)}`);
});

test('hidden in the middle of a walk: the time nobody saw is no slow frame', async () => {
  const o = await open();
  await o.run(1);
  const props = team();
  const walker = props.people.find(p => !p.working)!;
  o.times.length = 0;
  const people = (x: number) => props.people.map(p => (p === walker ? { ...p, spot: { ...p.spot, x: p.spot.x + x, z: p.spot.z + 0.3 } } : p));
  await o.show({ people: people(0.9) });
  await o.run(1);
  assert.equal(o.pace(), 'full');
  await o.show({ visible: false });
  await o.run(30);
  await o.show({ visible: true, people: people(-0.9) });
  await o.run(3);
  assert.ok(o.times.length >= 2 && Math.max(...o.times) < 1000 / HZ + 0.01, `${o.times}`);
});

test('the canvas itself draws nothing either while it is hidden, whoever asks', () => {
  assert.match(readFileSync(new URL('../../src/office3d/scene/OfficeCanvas.tsx', import.meta.url), 'utf8'), /<Canvas\s[^>]*?frameloop=\{props\.visible \? 'demand' : 'never'\}/);
});

test('a slow graphics card: fewer pictures, then a lower quality, then rest; a renderer in software rests at once', async () => {
  for (const [name, ms, pictures, level] of [['a card', 12, 10, 0], ['a card', 30, 0, 2], ['ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device), SwiftShader driver)', 30, 0, 0], ['llvmpipe (LLVM 17.0.6, 256 bits)', 30, 0, 0], ['Microsoft Basic Render Driver', 30, 0, 0]] as const) {
    Object.assign(card, { name, ms });
    const o = await open({ quality: initialQuality({ devicePixelRatio: 1 }) });
    assert.ok((await o.run(5)).at(-1)! >= 15, 'as lively as ever at first');
    await o.run(20);
    assert.deepEqual([await o.run(10), o.level()], [new Array(10).fill(pictures), level], `${name}, ${ms} ms`);
    assert.deepEqual([o.pace(), looks.length], [pictures ? 'quiet' : 'rest', 0]);
    await close();
  }
});

test('what a picture takes is never told as less: seen for the first time when it is done, all of it was the price; no way to tell is the dearest', async () => {
  for (const [how, pictures] of [[{ ms: 25, late: true }, 0], [{ ms: 12, late: true }, 10], [{ ms: 3, late: true }, 15], [{ mute: true }, 0]] as const) {
    Object.assign(card, how);
    const o = await open({ quality: initialQuality({ devicePixelRatio: 1 }) });
    await o.run(35);
    assert.deepEqual(await o.run(5), new Array(5).fill(pictures), JSON.stringify(how));
    const { pictureMs } = (globalThis.window as unknown as { __AO_OFFICE3D_STATS__: { pictureMs: number } }).__AO_OFFICE3D_STATS__;
    assert.ok(pictureMs >= ('ms' in how ? how.ms : 250) && pictureMs <= ('ms' in how ? how.ms + 1 : 250), `${JSON.stringify(how)}: told ${pictureMs} ms`);
    await close();
  }
});

test('the machine was busy for a minute: the office rests, then lives on by itself in the quality it had', async () => {
  const o = await open({ quality: initialQuality({ devicePixelRatio: 1 }) });
  Object.assign(card, { ms: 40 });
  await o.run(60);
  assert.deepEqual([o.pace(), o.level()], ['rest', 2]);
  Object.assign(card, { ms: 2, until: 0 });
  await o.run(150);
  assert.deepEqual([o.pace(), o.level(), await o.run(3)], ['quiet', 0, [15, 15, 15]]);
});

test('a graphics card that never says it is done: the office rests, and nobody goes on asking', async () => {
  const never = async () => {
    Object.assign(card, { ms: Infinity });
    const o = await open({ quality: initialQuality({ devicePixelRatio: 1 }) });
    await o.run(17);
    assert.equal(looks.length, 1, 'a picture is waited for');
    return o;
  };
  const o = await never();
  await o.run(100);
  assert.deepEqual([o.pace(), o.level()], ['rest', 2]);
  assert.ok((await o.run(60)).reduce((a, b) => a + b) <= 20, 'a few pictures to see whether it is still so');
  await close();
  card.until = 0;
  await never();
  await mounted!.unmount();
  mounted = null;
  tick();
  assert.equal(looks.length, 0, 'the view is closed');
  card.until = 0;
});

test('the performance script may see the low rate on every machine', async () => {
  Object.assign(card, { name: 'llvmpipe', ms: 60 });
  Object.assign(globalThis.window, { __AO_OFFICE3D_QUIET__: true });
  try {
    const o = await open();
    await o.run(20);
    assert.deepEqual([rates(await o.run(5)), o.pace(), o.level()], [true, 'quiet', team().quality.level]);
  } finally {
    Object.assign(globalThis.window, { __AO_OFFICE3D_QUIET__: undefined });
  }
});

test('a heavy office keeps under the draw calls a second of the budget, shadow pass included', async () => {
  card.calls = 110;
  const o = await open();
  await o.run(20);
  const each = await o.run(20);
  const calls = each.reduce((a, b) => a + b, 0) * 110 / 20;
  assert.ok(calls <= idle.drawCallsPerSecond && calls > idle.drawCallsPerSecond * 0.7, `${calls} draw calls a second: ${each}`);
});

test('reduced motion and the simplest picture come to rest', async () => {
  const still = await open({ reducedMotion: true, pets: { ...team().pets!, still: true } });
  await still.run(5);
  assert.deepEqual(await still.run(20), new Array(20).fill(0));
  await close();
  const simplest = await open({ quality: { ...team().quality, level: 3, shadowMapSize: 512 }, pets: { ...team().pets!, still: true } });
  assert.ok((await simplest.run(5)).at(-1)! > 10, 'lively at first');
  await simplest.run(AWAKE_MS / 1000);
  assert.deepEqual(await simplest.run(20), new Array(20).fill(0));
});

test('nobody really there: plants and people of an old picture do not keep it going, one person, one pet or the rain does', async () => {
  const { people, decor } = officeProps({ level: 3, full: false });
  const empty = { people: [], pets: undefined, decor };
  const o = await open(empty);
  assert.ok(o.scene.getObjectsByProperty('type', 'Mesh').length > 20, 'an office stands there');
  await o.run(AWAKE_MS / 1000 + 5);
  assert.deepEqual([o.pace(), await o.run(3)], ['rest', [0, 0, 0]]);
  const pets = team().pets!;
  const lives: Array<[string, Partial<OfficeCanvasProps>, boolean]> = [
    ['everybody away', { people: people.map(p => ({ ...p, away: true })) }, false],
    ['one of them here', { people: people.map((p, i) => ({ ...p, away: i > 0 })) }, true],
    ['a fish tank', { pets: { ...pets, pets: pets.pets.filter(p => p.kind === 'goldfish') } }, true],
    ['a cat', { pets: { ...pets, pets: pets.pets.slice(0, 1) } }, true],
    ['pets, but none out today', { pets: { ...pets, pets: [] } }, false],
    ['rain', { decor: team().decor }, true],
  ];
  for (const [name, life, goes] of lives) {
    await o.show({ ...empty, ...life });
    await o.run(3);
    const each = await o.run(5);
    assert.deepEqual([o.pace(), goes ? rates(each) : each], goes ? ['quiet', true] : ['rest', [0, 0, 0, 0, 0]], name);
    await o.show(empty);
    await o.run(2);
    assert.deepEqual([o.pace(), await o.run(3)], ['rest', [0, 0, 0]], `${name}: gone again`);
  }
});

test('from the low rate to a walk and back: the full rate while they walk, no jump at either change, and the walk is as long as ever', async () => {
  const o = await open();
  const props = team();
  await o.run(20);
  const [walker, id] = [props.people.find(p => !p.working)!, typist(props)];
  const other = { ...walker.spot, x: walker.spot.x + 0.9, z: walker.spot.z + 0.3 };
  const body = bodyOf(o, walker.id);
  const place = body.position.clone();
  const hand = armOf(o, id).quaternion.clone();
  const jumps: string[] = [];
  let rain = rainOf(o).value;
  const look = (dt: number) => {
    // Nobody goes faster than a run, no hand faster than the quickest typing.
    if (body.position.distanceTo(place) > 2.5 * dt + 1e-6) jumps.push(`walks ${body.position.distanceTo(place).toFixed(3)} in ${dt.toFixed(3)} s`);
    if (armOf(o, id).quaternion.angleTo(hand) > 4 * dt + 1e-3) jumps.push(`hand ${armOf(o, id).quaternion.angleTo(hand).toFixed(3)} in ${dt.toFixed(3)} s`);
    if (Math.abs(rainOf(o).value - rain - dt) > 1e-6) jumps.push(`rain ${(rainOf(o).value - rain).toFixed(4)} in ${dt.toFixed(4)} s`);
    place.copy(body.position);
    hand.copy(armOf(o, id).quaternion);
    rain = rainOf(o).value;
  };
  await o.run(1, look);
  const from = body.position.clone();
  await o.show({ people: props.people.map(p => (p.id === walker.id ? { ...p, spot: other } : p)) });
  const each = await o.run(12, look);
  assert.ok(body.position.distanceTo(from) > 0.5, 'they went');
  // React Three Fiber draws a picture it was asked for in one frame in the next one, so that is every other frame.
  assert.ok(each[0] >= HZ / 2 - 1, `the walk at the full rate: ${each}`);
  assert.ok(each.at(-1)! <= idle.picturesPerSecond, `quiet again: ${each}`);
  assert.deepEqual(jumps, []);
  assert.ok(o.times.every(ms => ms < SLOW_FRAME_MS), `the picture would be lowered: ${o.times}`);
});

test('the same ten seconds look the same with fifteen pictures a second as with sixty', async () => {
  const props = team();
  const walker = props.people.find(p => !p.working)!;
  const moved = props.people.map(p => (p.id === walker.id ? { ...p, spot: { ...p.spot, x: p.spot.x + 0.9 } } : p));
  const states: Array<{ rain: number; at: THREE.Vector3; hands: THREE.Quaternion; pets: number[] }> = [];
  const start = now;
  for (const perSecond of [60, 15]) {
    now = start;
    const rest = { ...props, visible: false };
    const m = await mountScene(createElement(SceneRoot, rest), { width: 1440, height: 900, gl: counting(() => {}) });
    mounted = m;
    const step = async (seconds: number) => {
      for (let i = 0; i < Math.round(seconds * perSecond); i++) {
        now += 1000 / perSecond;
        await m.play(1 / perSecond, 1 / perSecond);
      }
    };
    for (let turns = 0, ready = 0; ready < 20; turns++) {
      assert.ok(turns < 5000, 'the models never came');
      await m.play(0);
      await m.render(createElement(SceneRoot, rest));
      await new Promise(done => setImmediate(done));
      ready = m.scene.getObjectsByProperty('name', 'person-body').length === props.people.length ? ready + 1 : 0;
    }
    await step(2);
    await m.render(createElement(SceneRoot, { ...rest, people: moved }));
    await step(10);
    const o = { scene: m.scene } as Office;
    states.push({ rain: rainOf(o).value, at: bodyOf(o, walker.id).position.clone(), hands: armOf(o, typist(props)).quaternion.clone(), pets: petsOf(o) });
    await close();
  }
  const [many, few] = states;
  assert.ok(Math.abs(many.rain - few.rain) < 0.05, `rain ${many.rain} ${few.rain}`);
  assert.ok(many.at.distanceTo(few.at) < 0.02, `walk ${many.at.toArray()} ${few.at.toArray()}`);
  assert.ok(many.hands.angleTo(few.hands) < 0.02, `hands ${many.hands.angleTo(few.hands)}`);
  assert.ok(many.pets.every((v, i) => Math.abs(v - few.pets[i]) < 0.02), 'pets');
});
