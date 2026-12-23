import assert from 'node:assert/strict';
import test from 'node:test';
import { settled } from '../packages/ui/src/office3d/logic/frameStats.ts';
import { STEADY_KEYS, cheapPicture, quietFrames, sceneTimes, watchQuiet } from './office3d-perf-lib.mjs';

const frameOf = (n, over = {}) => ({
  mainCalls: 1, shadowCalls: 2, calls: 3, mainTriangles: 4, shadowTriangles: 5, triangles: 9, points: 0, lines: 0,
  geometries: 6, textures: 7, programs: 8, people: 20, frame: n, ...over,
});
/** The first frame from `n` on that is steady; never more than 1000 further. */
function steadyAt(quiet, n, msPerFrame) {
  for (let i = n; i < n + 1000; i++) if (quiet(frameOf(i), i * msPerFrame)) return i;
  return null;
}
const rule = { keys: STEADY_KEYS, spanMs: 2500, frames: 31 };

test('office3d perf: steady takes the whole time and enough different frames, whichever is longer', () => {
  assert.equal(steadyAt(quietFrames(rule), 0, 10), 250);
  assert.equal(steadyAt(quietFrames(rule), 0, 200), 30);
  const frozen = quietFrames(rule);
  for (let i = 0; i < 1000; i++) assert.equal(frozen(frameOf(1), i * 100), false, 'one frame shown again and again is no evidence');
});

test('office3d perf: one different frame, or one without the people, starts the wait over', () => {
  for (const odd of [frameOf(100, { programs: 99 }), null]) {
    const quiet = quietFrames(rule);
    for (let i = 0; i < 100; i++) assert.equal(quiet(frameOf(i), i * 20), false);
    assert.equal(quiet(odd, 2000), false);
    assert.equal(steadyAt(quiet, 101, 20), 101 + 125);
  }
});

test('office3d perf: steady compares every number that settled() compares, and no other', () => {
  for (const key of Object.keys(frameOf(0))) {
    const [a, b] = [frameOf(1), frameOf(1, { [key]: 1000 })];
    const quiet = quietFrames({ keys: STEADY_KEYS, spanMs: 0, frames: 2 });
    quiet(frameOf(0), 0);
    assert.equal(quiet({ ...b, frame: 2 }, 1), settled([a, b], 2), key);
  }
});

/** A page as far as the two page functions use it; `tick` is one animation frame. */
function fakePage() {
  const calls = [];
  class WebGL2RenderingContext {
    RASTERIZER_DISCARD = 0x8c89;
    lost = false;
    isContextLost() { return this.lost; }
    enable(what) { calls.push(['enable', what]); }
    disable(what) { calls.push(['disable', what]); }
  }
  class HTMLCanvasElement {
    getContext(kind) { return kind === 'webgl2' ? (this.gl ??= new WebGL2RenderingContext()) : kind === '2d' ? {} : null; }
  }
  class CSSStyleSheet { disabled = false; replaceSync(text) { this.text = text; } }
  let waiting = [];
  let now = 0;
  const page = { WebGL2RenderingContext, HTMLCanvasElement, CSSStyleSheet, document: { adoptedStyleSheets: ['own'] },
    performance: { now: () => now }, requestAnimationFrame: f => waiting.push(f) };
  return { page, calls, waiting: () => waiting.length, tick(ms) { now += ms; const run = waiting; waiting = []; for (const f of run) f(); } };
}
/** As the script sends it: the source alone, without anything of this module around it. */
const sent = f => new Function(`return (${f});`)();

test('office3d perf: the watch reads the page on every frame, waits for the right people, and a newer watch ends it', () => {
  const { page, tick, waiting } = fakePage();
  const begin = people => sent(watchQuiet)(page, sent(quietFrames)({ ...rule, spanMs: 100, frames: 3 }), people);
  begin(20);
  tick(50);
  for (let i = 0; i < 10; i++) { page.__AO_OFFICE3D_STATS__ = { frame: frameOf(i, { people: 5 }) }; tick(50); }
  assert.equal(page.__AO_PERF_QUIET__, null);
  begin(5);
  for (let i = 10; i < 13; i++) {
    assert.equal(page.__AO_PERF_QUIET__, null);
    page.__AO_OFFICE3D_STATS__ = { frame: frameOf(i, { people: 5 }), gpuBytesEstimate: { textures: i } };
    tick(50);
  }
  assert.deepEqual(page.__AO_PERF_QUIET__, { frame: frameOf(12, { people: 5 }), gpu: { textures: 12 } });
  assert.equal(waiting(), 0);
});

test('office3d perf: pixels are switched on every live WebGL 2 canvas and nowhere else; the blur is off until asked for', () => {
  const { page, calls } = fakePage();
  sent(cheapPicture)(page);
  const [own, sheet] = page.document.adoptedStyleSheets;
  assert.equal(own, 'own');
  assert.match(sheet.text, /^\*, \*::before, \*::after \{ -webkit-backdrop-filter: none !important; backdrop-filter: none !important; \}$/);
  assert.equal(sheet.disabled, false);
  page.__AO_PERF_BLUR__(true);
  assert.equal(sheet.disabled, true);
  page.__AO_PERF_BLUR__(false);
  assert.equal(sheet.disabled, false);

  assert.equal(page.__AO_PERF_PIXELS__(false), 0);
  const canvas = new page.HTMLCanvasElement();
  const gone = new page.HTMLCanvasElement();
  assert.equal(canvas.getContext('webgl2'), canvas.gl);
  gone.getContext('webgl2').lost = true;
  new page.HTMLCanvasElement().getContext('2d');
  assert.deepEqual(calls, [], 'a new view fills its pixels');
  assert.equal(page.__AO_PERF_PIXELS__(false), 1);
  assert.equal(page.__AO_PERF_PIXELS__(true), 1);
  assert.deepEqual(calls, [['enable', 0x8c89], ['disable', 0x8c89]]);
});

test('office3d perf: every scene prints its start and its time, also when it fails, and passes the result on', async () => {
  const lines = [];
  let clock = 1000;
  const scene = sceneTimes(line => lines.push(line), () => clock);
  clock = 3500;
  assert.equal(await scene('L0 as built', async () => { clock += 4200; return 7; }), 7);
  await assert.rejects(scene('L3 as built', async () => { clock += 100; throw new Error('no'); }), /no/);
  assert.deepEqual(lines, [
    '[2.5 s] L0 as built: start', '[6.7 s] L0 as built: took 4.2 s',
    '[6.7 s] L3 as built: start', '[6.8 s] L3 as built: failed after 0.1 s',
  ]);
});
