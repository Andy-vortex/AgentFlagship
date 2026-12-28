import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { settled } from '../packages/ui/src/office3d/logic/frameStats.ts';
import { SCENES, STEADY_FRAMES, STEADY_KEYS, STEADY_MS, STEADY_RULE, cheapPicture, compareScenes, countPictures, judgeReport, quietFrames, reportScenes, sceneTimes, watchAlone, watchQuiet } from './office3d-perf-lib.mjs';

const frameOf = (n, over = {}) => ({
  mainCalls: 1, shadowCalls: 2, calls: 3, mainTriangles: 4, shadowTriangles: 5, triangles: 9, points: 0, lines: 0,
  geometries: 6, textures: 7, programs: 8, people: 20, frame: n, ...over,
});
/** The first frame from `n` on that is steady; never more than 1000 further. */
function steadyAt(quiet, n, msPerFrame) {
  for (let i = n; i < n + 1000; i++) if (quiet(frameOf(i), i * msPerFrame)) return i;
  return null;
}
const rule = STEADY_RULE; // the very one the script uses

test('office3d perf: the wait for steady numbers is never shorter than 2500 ms and 31 frames', () => {
  assert.ok(STEADY_MS >= 2500, `STEADY_MS ${STEADY_MS}`);
  assert.ok(STEADY_FRAMES >= 31, `STEADY_FRAMES ${STEADY_FRAMES}`);
  assert.deepEqual(STEADY_RULE, { keys: STEADY_KEYS, spanMs: STEADY_MS, frames: STEADY_FRAMES });
});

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

test('office3d perf: an office left alone is counted by the frames of the page, at the low rate only', async () => {
  const { page, tick } = fakePage();
  const timeline = { currentTime: 0 };
  page.document.timeline = timeline;
  const drawn = [];
  Object.assign(page.WebGL2RenderingContext.prototype, Object.fromEntries(['drawElements', 'drawArrays', 'drawElementsInstanced', 'drawArraysInstanced'].map(name => [name, function (...args) { drawn.push([name, ...args]); return name; }])));
  page.requestAnimationFrame = (add => f => add(() => f(page.performance.now())))(page.requestAnimationFrame);
  sent(countPictures)(page);
  const gl = new page.WebGL2RenderingContext();
  /** A frame of the page; every `every`th one draws a picture of three calls. */
  let n = 0;
  const frame = (mode, every) => {
    page.__AO_OFFICE3D_STATS__ = { pace: mode };
    timeline.currentTime += 20;
    if (every && n++ % every === 0) for (const name of ['drawElements', 'drawArraysInstanced', 'drawArrays']) assert.equal(gl[name](4, 6), name);
    tick(20);
  };
  let got = null;
  void sent(watchAlone)(page, ['quiet', 'rest'], 2000).then(r => { got = r; });
  for (let i = 0; i < 200; i++) frame('full', 1);
  for (let i = 0; i < 50; i++) frame('quiet', 4);
  // Somebody walks by: what was counted before does not do.
  for (let i = 0; i < 30; i++) frame('gentle', 1);
  n = 0;
  for (let i = 0; i < 102; i++) { frame('quiet', 4); await null; }
  assert.equal(got, null);
  frame('quiet', 4);
  await null;
  assert.deepEqual(got, { mode: 'quiet', ms: 2000, frames: 100, pictures: 25, calls: 75 });
  assert.deepEqual(drawn[0], ['drawElements', 4, 6]);
  assert.equal(page.__AO_PERF_DRAWN__.calls, drawn.length);
});

test('office3d perf: an office that stands still at any time while it is watched is red, and nobody waits for it', async () => {
  /** Watched by the page for up to ten minutes; what `modeAt` says is what the office does, a picture in every fourth frame at the low rate. */
  const watched = async (modeAt, draws = () => true) => {
    let due = [];
    let now = 0;
    let got = null;
    const page = { __AO_PERF_DRAWN__: { calls: 0, pictures: 0 }, requestAnimationFrame: f => due.push(f) };
    void sent(watchAlone)(page, ['quiet'], 10000, ['rest']).then(r => { got = r; });
    for (let i = 0; i < 36000 && !got; i++) {
      now = i * 1000 / 60;
      page.__AO_OFFICE3D_STATS__ = { pace: modeAt(now) };
      if (modeAt(now) === 'quiet' && draws(now) && i % 4 === 0) { page.__AO_PERF_DRAWN__.pictures++; page.__AO_PERF_DRAWN__.calls += 75; }
      const all = due;
      due = [];
      for (const f of all) f(now);
      await null;
    }
    return { got, seconds: now / 1000, problems: got && judged(r => { r.alone.seen = got; }) };
  };
  const lives = await watched(t => (t < 15000 ? 'awake' : 'quiet'));
  assert.deepEqual(lives.problems, []);
  const frozen = await watched(t => (t < 15000 ? 'awake' : 'rest'));
  assert.ok(frozen.got && frozen.seconds < 16, 'at once, not at the end of the job');
  assert.match(frozen.problems.join(), /^left alone: nothing measured: 0 pictures .*\(rest\)$/);
  const now = await watched(t => (t % 10000 < 1000 ? 'quiet' : 'rest'));
  assert.ok(now.got && now.seconds < 11);
  assert.match(now.problems.join(), /^left alone: nothing measured: .*\(rest\)$/);
  // The same with an office that does not even say so.
  const lies = await watched(() => 'quiet', t => t % 10000 < 1000);
  assert.match(lies.problems.join(), /^left alone: nothing measured: .*\(stands still\)$/);
  assert.match((await watched(() => 'quiet', () => false)).problems.join(), /^left alone: nothing measured: 0 pictures .*\(stands still\)$/);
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

// ── The verdict: made from the report alone ──

const budget = JSON.parse(readFileSync(new URL('./office3d-budget.json', import.meta.url), 'utf8'));
/** Caps may come down, never up; going up needs a reason and a change here. Of the rest of the file only `crowded` is looked at. */
const HIGHEST_CAPS = { mainCalls: 160, shadowCalls: 100, mainTriangles: 45000, geometries: 120, textures: 34, programs: 16, textureBytes: 12582912 };
/** The office at its fullest has triangles of its own; everything else there is under the caps above. */
const HIGHEST_CROWDED = { mainTriangles: 90000 };

/** An office nobody touches: the low rate of logic/framePace.ts, and what a picture of twelve people, three pets and rain takes. */
const HIGHEST_IDLE = { picturesPerSecond: 16, drawCallsPerSecond: 1300, drawCallsPerPicture: 173 };

test('office3d perf: no cap is higher than it was', () => {
  const { about: why, ...idle } = budget.idle;
  assert.equal(typeof why, 'string');
  assert.deepEqual(Object.keys(idle), Object.keys(HIGHEST_IDLE));
  for (const [key, highest] of Object.entries(HIGHEST_IDLE)) assert.ok(idle[key] > 0 && idle[key] <= highest, `idle ${key}: cap ${idle[key]} is above ${highest}`);
  for (const [key, highest] of Object.entries(HIGHEST_CAPS)) {
    assert.equal(typeof budget.limits[key], 'number', `${key} has a cap`);
    assert.ok(budget.limits[key] <= highest, `${key}: cap ${budget.limits[key]} is above ${highest}`);
  }
  const { about, ...crowded } = budget.crowded;
  assert.equal(typeof about, 'string');
  assert.deepEqual(Object.keys(crowded), Object.keys(HIGHEST_CROWDED), 'no other cap of its own');
  assert.equal(typeof crowded.mainTriangles, 'number');
  assert.ok(crowded.mainTriangles <= HIGHEST_CROWDED.mainTriangles, `crowded: cap ${crowded.mainTriangles} is above ${HIGHEST_CROWDED.mainTriangles}`);
});

const caps = { limits: HIGHEST_CAPS, crowded: HIGHEST_CROWDED, idle: HIGHEST_IDLE };
const FULLEST = "L6 at its fullest, 80 pieces, 6 pets, everybody's own desk";
const capOf = (name, key) => (name.startsWith(FULLEST) && HIGHEST_CROWDED[key]) || HIGHEST_CAPS[key];
const held = (over = {}) => ({ geometries: 40, textures: 20, programs: 12, glPrograms: 12, leftoverPrograms: 2, shadowsOn: true, ...over });
/** A report as the script writes it, every number well within its cap; the scenes are written out here a second time on purpose. */
function goodReport(pieces = 65) {
  const values = mainTriangles => ({ mainCalls: 90, shadowCalls: 50, mainTriangles, geometries: 40, textures: 20, programs: 12, textureBytes: 1000 });
  const cases = [];
  const near = ['room', 'far out'];
  const party = ['room, celebrating', 'far out, celebrating'];
  const zones = {
    0: ['desks', 'board', 'lounge', 'shop'],
    3: ['desks', 'board', 'meeting', 'lounge', 'shop'],
    5: ['desks', 'board', 'meeting', 'lounge', 'shop', 'terrace', 'lobby'],
    6: ['desks', 'board', 'meeting', 'lounge', 'shop', 'terrace', 'lobby', 'executive'],
  };
  for (const level of [0, 3, 5, 6]) {
    const tiles = zones[level].map(z => 'zone-' + z);
    for (const what of ['as built', 'full dress', 'everybody different', 'decor', 'everybody different and decor', 'full dress and decor']) cases.push({ name: `L${level} ${what}`, values: values(20000) });
    if (level === 0 || level === 6) {
      cases.push({ name: `L${level} full dress and decor, coming closer`, values: values(30000), places: [...near, ...tiles] });
      cases.push({ name: `L${level} everybody in a wheelchair`, values: values(20000) }, { name: `L${level} everybody in a wheelchair, coming closer`, values: values(30000), places: [...near, ...tiles] });
    }
    for (const more of ['', ', all with badges']) {
      const name = `L${level} ${pieces} pieces, full dress and decor${more}`;
      const badges = more ? { placed: 20, worn: 20, trianglesEach: 8 } : null;
      const steady = more ? 30160 : 30000;
      cases.push({ name, values: values(steady), badges }, { name: `${name}, coming closer`, values: values(40000), places: [...near, ...party, ...tiles], badges }, { name: `${name}, one person selected`, values: values(steady), badges });
    }
  }
  for (const level of [5, 6]) {
    const name = `L${level} ${pieces} pieces, full dress and decor, all with badges, 6 drops of sweat and 2 folders`;
    const more = { badges: { placed: 20, worn: 20, trianglesEach: 8 }, small: { drops: 6, folders: 2, drawn: 8 } };
    cases.push({ name, values: values(30700), ...more }, { name: `${name}, coming closer`, values: values(40000), places: [...near, ...party, ...zones[level].map(z => 'zone-' + z)], ...structuredClone(more) });
    const shop = `L${level} ${pieces} pieces, full dress and decor, all with badges, 6 drops of sweat and 2 folders, looking where the heaviest piece would stand`;
    const looking = { id: 'furniture.teddy-bear', near: 900, far: 600, added: 610 };
    cases.push({ name: shop, values: values(30760), ...structuredClone(more), looking: { ...looking } }, { name: `${shop}, coming closer`, values: values(40000), frames: 900, places: [...near, ...party, ...zones[level].map(z => 'zone-' + z)], ...structuredClone(more), looking: { ...looking, frames: 900 } });
  }
  // More triangles than any other scene may have.
  const badges = { placed: 20, worn: 20, trianglesEach: 8 };
  cases.push({ name: FULLEST, values: values(60000), badges }, { name: `${FULLEST}, coming closer`, values: values(80000), places: [...near, ...party, ...zones[6].map(z => 'zone-' + z)], badges });
  const { textureBytes, ...frame } = values(20000);
  const switching = [['noon', true], ['night', false], ['noon again', true], ['simplest picture', false], ['best picture again', true], ['after 20 times round', true]]
    .map(([state, shadowsOn]) => ({ state, values: values(60000), counts: held({ leftoverPrograms: 0, shadowsOn, geometries: shadowsOn ? 40 : 38 }) }));
  return {
    team: 20,
    frame: { ...frame, people: 20 },
    gpuBytesEstimate: { textures: textureBytes },
    baseline: {
      mount: { base: held(), cycles: [1, 2].map(cycle => ({ cycle, afterUnmount: { geometries: 0, textures: 0, programs: 3 }, remounted: held() })) },
      people: { base: held(), steps: [1, 2].flatMap(cycle => [{ cycle, people: 5, counts: held({ geometries: 30 }) }, { cycle, people: 20, counts: held() }]) },
    },
    worst: { cases, switching, changes: ['outfits', 'decors'].map(what => ({ what, turns: 30, before: held({ textureBytes: 5 }), after: held({ textureBytes: 5 }) })) },
    alone: {
      people: 12, renderer: 'ANGLE (some card)', mainThreadShare: 0.1,
      seen: { mode: 'quiet', ms: 10000, frames: 600, pictures: 150, calls: 150 * 75 }, hidden: { mode: 'hidden', ms: 3000, frames: 180, pictures: 0, calls: 0 },
      fullest: { mode: 'quiet', ms: 10000, frames: 600, pictures: 80, calls: 80 * 150 }, machine: { mode: 'quiet', ms: 5000, frames: 300, pictures: 75, calls: 75 * 75, pictureMs: 1.2 },
    },
    pages: ['left alone', 'left alone at its fullest', 'left alone on this machine', 'CROWD', 'L0 furnished', 'L3 furnished', 'L5 furnished', 'L6 furnished', 'L0 badges', 'L3 badges', 'L5 badges', 'L6 badges', 'L5 looking', 'L6 looking', 'L5 small things', 'L6 small things', 'fullest', 'switching', 'worst cases', 'stand-in team'].map(name => ({ name, errors: [], blocked: [] })),
  };
}
const judged = (change, report = goodReport()) => { change(report); return judgeReport(report, caps); };
const caseOf = (report, name) => report.worst.cases.find(c => c.name === name);

test('office3d perf: a whole report passes, with any number of pieces and in any order', () => {
  assert.deepEqual(judgeReport(goodReport(), caps), []);
  for (const pieces of [1, 9, 10, 120]) assert.deepEqual(judgeReport(goodReport(pieces), caps), []);
  assert.deepEqual(judged(r => { r.worst.cases.reverse(); r.worst.changes.reverse(); r.pages.reverse(); r.baseline.mount.cycles.reverse(); for (const c of r.worst.cases) c.places?.reverse(); }), []);
  assert.deepEqual(compareScenes(['a', 'b'], ['b', 'a']), []);
});

test('office3d perf: any one scene left out fails and is named, whatever kind it is', () => {
  const lists = r => [r.baseline.mount.cycles, r.baseline.people.steps, r.worst.cases, r.worst.switching, r.worst.changes, r.pages, ...r.worst.cases.flatMap(c => c.places ? [c.places] : [])];
  const scenesOf = r => reportScenes(r, caps).map(s => s.name);
  let left = 0;
  for (const [i, list] of lists(goodReport()).entries()) for (let n = 0; n < list.length; n++) {
    const report = goodReport();
    lists(report)[i].splice(n, 1);
    const now = scenesOf(report);
    const gone = scenesOf(goodReport()).filter(name => !now.includes(name)).map(name => 'scene not measured: ' + name.replace('65 pieces', 'N pieces'));
    assert.ok(gone.length > 0);
    assert.deepEqual(judgeReport(report, caps), gone);
    left += 1;
  }
  assert.equal(left, 2 + 4 + 64 + 6 + 2 + 20 + 2 * (6 + 10) + 2 * (8 + 9 + 11 + 12) + 2 * (11 + 12) + 12);
  // The three that are no part of a list.
  assert.deepEqual(['20 people', 'baseline before unmounting', 'baseline with 20 members'].filter(name => !SCENES.includes(name)), []);
  assert.deepEqual(judged(r => { delete r.alone; }), ['left alone', 'left alone, hidden', 'left alone at its fullest', 'left alone on this machine'].map(name => 'scene not measured: ' + name));
  assert.deepEqual(judged(r => { delete r.alone.hidden; }), ['scene not measured: left alone, hidden']);
});

test('office3d perf: a scene too many, one there twice, other people or fewer changes fail and are named', () => {
  assert.deepEqual(judged(r => { r.worst.cases.push({ ...r.worst.cases[0], name: 'L1 as built' }); }), ['scene not in the list (SCENES in office3d-perf-lib.mjs), or there twice: L1 as built']);
  assert.deepEqual(judged(r => { r.worst.cases.push(r.worst.cases[0]); }), ['scene not in the list (SCENES in office3d-perf-lib.mjs), or there twice: L0 as built']);
  assert.match(judged(r => { r.frame.people = 19; }).join('\n'), /not measured: 20 people\n.*: 19 people/);
  assert.match(judged(r => { r.worst.changes[0].turns = 29; }).join('\n'), /not measured: baseline after 30 outfits\n.*: baseline after 29 outfits/);
});

test('office3d perf: no furniture fails, none standing as well as none in the picture', () => {
  const none = judgeReport(goodReport(0), caps);
  assert.ok(none.includes('scene not measured: L0 N pieces, full dress and decor'), none.join('\n'));
  assert.ok(none.some(f => f.endsWith(': L0 0 pieces, full dress and decor')));
  for (const level of [0, 3, 5, 6]) for (const more of ['', ', all with badges']) {
    const name = `L${level} 65 pieces, full dress and decor${more}`;
    assert.deepEqual(judged(r => { caseOf(r, name).values.mainTriangles = 20000; }), [
      `${name}: no furniture in the picture: mainTriangles 20000, without furniture 20000`,
      ...(more ? [`${name}: badges not in the picture: -10000 triangles more than without, 20 badges of 8`] : []),
    ]);
  }
});

test('office3d perf: a scene with badges in which nobody, or not everybody, wears one fails', () => {
  const meant = goodReport().worst.cases.filter(c => c.badges).map(c => c.name);
  assert.equal(meant.length, 4 * 3 + 4 * 2 + 2);
  for (const name of meant) {
    const wrong = (badges, said) => assert.deepEqual(judged(r => { caseOf(r, name).badges = badges; }), [`${name}: badges: ${said}`]);
    const all = { placed: 20, worn: 20, trianglesEach: 8 };
    wrong({ ...all, worn: 0 }, 'worn by 0, meant for 20, of 20 people');
    wrong({ ...all, worn: 19 }, 'worn by 19, meant for 20, of 20 people');
    wrong({ ...all, placed: 0, worn: 0 }, 'worn by 0, meant for 0, of 20 people');
    wrong({ ...all, placed: 19, worn: 19 }, 'worn by 19, meant for 19, of 20 people');
    wrong(null, 'worn by undefined, meant for undefined, of 20 people');
    if (name.endsWith('coming closer') || name === FULLEST || name.includes('folders')) continue;
    // Marks on the tags alone are not enough: the chests have to be drawn, every one.
    assert.deepEqual(judged(r => { caseOf(r, name).values.mainTriangles -= 160; }), [`${name}: badges not in the picture: 0 triangles more than without, 20 badges of 8`]);
    assert.deepEqual(judged(r => { caseOf(r, name).values.mainTriangles -= 8; }), [`${name}: badges not in the picture: 152 triangles more than without, 20 badges of 8`]);
    assert.deepEqual(judged(r => { caseOf(r, name).values.mainTriangles -= 160; caseOf(r, name).badges.trianglesEach = 0; }), [`${name}: badges not in the picture: 0 triangles more than without, 20 badges of 0`]);
  }
});

test('office3d perf: the scene with every small thing fails with one drop of sweat or one folder missing, or never all drawn at once', () => {
  const meant = goodReport().worst.cases.filter(c => c.small).map(c => c.name);
  assert.equal(meant.length, 8);
  for (const name of meant) {
    const wrong = (small, said) => assert.deepEqual(judged(r => { caseOf(r, name).small = small; }), [`${name}: small things: ${said}, meant to be 6 and 2`]);
    wrong({ drops: 5, folders: 2, drawn: 7 }, '5 drops of sweat and 2 folders, 7 drawn at once');
    wrong({ drops: 5, folders: 2, drawn: 8 }, '5 drops of sweat and 2 folders, 8 drawn at once');
    wrong({ drops: 6, folders: 1, drawn: 8 }, '6 drops of sweat and 1 folders, 8 drawn at once');
    wrong({ drops: 6, folders: 2, drawn: 6 }, '6 drops of sweat and 2 folders, 6 drawn at once');
    wrong(undefined, 'undefined drops of sweat and undefined folders, undefined drawn at once');
  }
});

test('office3d perf: the scene with the shop open at a place fails when the piece is not shown, not in every frame, or not in the picture', () => {
  const meant = goodReport().worst.cases.filter(c => c.looking).map(c => c.name);
  assert.equal(meant.length, 4);
  for (const name of meant) {
    const wrong = (change, said) => assert.deepEqual(judged(r => { change(caseOf(r, name)); }), [`${name}: looking: ${said}`]);
    wrong(c => { c.looking = undefined; }, 'at nothing');
    if (name.endsWith('coming closer')) {
      wrong(c => { c.looking.frames = 899; }, 'at furniture.teddy-bear in 899 of 900 frames');
      wrong(c => { c.looking.frames = c.frames = 0; }, 'at furniture.teddy-bear in 0 of 0 frames');
    } else {
      wrong(c => { c.looking.added = 599; }, 'furniture.teddy-bear is not in the picture: 599 triangles more than before, it has 600');
      wrong(c => { c.looking.added = undefined; }, 'furniture.teddy-bear is not in the picture: undefined triangles more than before, it has 600');
      wrong(c => { c.looking.far = 0; }, 'furniture.teddy-bear is not in the picture: 610 triangles more than before, it has 0');
    }
  }
});

test('office3d perf: the office at its fullest has exactly 80 pieces, its own triangles and nobody else has them', () => {
  for (const n of [0, 65, 79, 81]) {
    const report = goodReport();
    for (const c of report.worst.cases) if (c.name.startsWith(FULLEST)) c.name = c.name.replace('80', n);
    const failures = judgeReport(report, caps);
    assert.ok(failures.includes(`scene not measured: ${FULLEST}`) && failures.includes(`scene not measured: ${FULLEST}, coming closer`), failures.join('\n'));
  }
  // The same for the pets in the picture.
  for (const n of [0, 5, 7]) {
    const report = goodReport();
    for (const c of report.worst.cases) if (c.name.startsWith(FULLEST)) c.name = c.name.replace('6 pets', `${n} pets`);
    assert.ok(judgeReport(report, caps).includes(`scene not measured: ${FULLEST}`), `${n} pets`);
  }
  assert.deepEqual(judged(r => { caseOf(r, 'L6 65 pieces, full dress and decor, coming closer').values.mainTriangles = 45001; }), ['L6 65 pieces, full dress and decor, coming closer: mainTriangles 45001 > 45000']);
});

test('office3d perf: every number of every scene is held against its cap; the cap itself still passes', () => {
  const names = goodReport().worst.cases.map(c => c.name);
  for (const [key, cap] of Object.entries(HIGHEST_CAPS)) {
    for (const name of names) {
      const cap = capOf(name, key);
      const over = judged(r => { caseOf(r, name).values[key] = cap + 1; });
      assert.ok(over.includes(`${name}: ${key} ${cap + 1} > ${cap}`), `${name} ${key}: ${over}`);
    }
    assert.deepEqual(judged(r => { for (const c of r.worst.cases) if (/pieces|closer/.test(c.name) || key !== 'mainTriangles') c.values[key] = capOf(c.name, key) - (key === 'mainTriangles' && c.badges === null ? 160 : 0); }), [], key);
    const first = value => judged(r => { if (key === 'textureBytes') r.gpuBytesEstimate.textures = value; else r.frame[key] = value; });
    assert.deepEqual(first(cap + 1), [`20 people: ${key} ${cap + 1} > ${cap}`]);
    assert.deepEqual(first(cap), []);
    assert.deepEqual(judged(r => { delete caseOf(r, 'L0 as built').values[key]; }), [`L0 as built: ${key} not measured (limit ${cap})`]);
  }
});

test('office3d perf: every resource baseline is compared again, and a count that was not taken is no match', () => {
  const places = {
    'baseline after unmount and mount (cycle 2)': r => r.baseline.mount.cycles[1].remounted,
    'baseline after 20 -> 5 -> 20 people (cycle 1, 20 people)': r => r.baseline.people.steps[1].counts,
    'baseline after 20 -> 5 -> 20 people (cycle 2, 5 people)': r => r.baseline.people.steps[2].counts,
    'baseline after 20 -> 5 -> 20 people (cycle 2, 20 people)': r => r.baseline.people.steps[3].counts,
    'baseline after 30 outfits': r => r.worst.changes[0].after,
    'baseline after 30 decors': r => r.worst.changes[1].after,
  };
  for (const [name, at] of Object.entries(places)) {
    for (const key of ['geometries', 'textures']) {
      const was = at(goodReport())[key];
      assert.deepEqual(judged(r => { at(r)[key] += 1; }), [`${name}: ${key} ${was} -> ${was + 1}`]);
    }
    assert.match(judged(r => { at(r).programs += 1; at(r).glPrograms += 1; }).join('\n'), /programs in use 10 -> 11/);
    assert.deepEqual(judged(r => { at(r).programs += 1; at(r).glPrograms += 1; at(r).leftoverPrograms += 1; }), [], 'left-overs from before the shadows do not count');
    assert.deepEqual(judged(r => { at(r).glPrograms += 1; }), [`${name}: program census 13 does not match renderer.info 12`]);
  }
  for (const key of ['geometries', 'textures']) {
    assert.match(judged(r => { r.baseline.mount.cycles[0].afterUnmount[key] = 1; }).join('\n'), /^baseline after unmount and mount \(cycle 1\): after unmount .* still held \(expected 0\)$/);
    assert.ok(judged(r => { delete r.baseline.mount.base[key]; for (const c of r.baseline.mount.cycles) delete c.remounted[key]; }).includes(`baseline before unmounting: ${key} not measured`));
    assert.ok(judged(r => { delete r.baseline.people.base[key]; }).includes(`baseline with 20 members: ${key} not measured`));
  }
  assert.deepEqual(judged(r => { r.worst.changes[1].after.textureBytes = 6; }), ['baseline after 30 decors: texture bytes 5 -> 6']);
  assert.deepEqual(judged(r => { for (const at of ['before', 'after']) delete r.worst.changes[0][at].textureBytes; }), ['baseline after 30 outfits: texture bytes undefined -> undefined']);
});

test('office3d perf: left open from day to night and in a simpler picture, no program of another state is kept', () => {
  const states = goodReport().worst.switching.map(s => s.state);
  const wrong = (state, change) => judged(r => change(r.worst.switching.find(s => s.state === state)));
  for (const [i, state] of states.entries()) {
    for (const [key, cap] of Object.entries({ ...HIGHEST_CAPS, ...HIGHEST_CROWDED })) {
      assert.deepEqual(wrong(state, s => { s.values[key] = cap + 1; }), [`switching: ${state}: ${key} ${cap + 1} > ${cap}`]);
    }
    // Three.js as it is: what was compiled for the other state stays.
    assert.ok(wrong(state, s => { s.counts.programs += 7; s.counts.glPrograms += 7; s.counts.leftoverPrograms = 7; }).includes(`switching: ${state}: 7 programs of another state are still held`));
    assert.ok(wrong(state, s => { s.counts.shadowsOn = !s.counts.shadowsOn; }).some(f => f.startsWith(`switching: ${state}: shadows `)));
    assert.ok(wrong(state, s => { s.counts.glPrograms += 1; }).some(f => f.startsWith(`switching: ${state}: program census `)));
    if (i === 0 || !/again|round/.test(state)) continue;
    for (const key of ['geometries', 'textures']) assert.equal(wrong(state, s => { s.counts[key] += 1; }).length, 1, `${state} ${key}`);
    assert.match(wrong(state, s => { s.counts.programs += 1; s.counts.glPrograms += 1; }).join(), /programs in use 12 -> 13/);
  }
});

test('office3d perf: an office left alone is measured at work, costs no more than its caps, and draws nothing that nobody can see', () => {
  const wrong = change => judged(r => change(r.alone));
  for (const [key, name] of [['seen', 'left alone'], ['fullest', 'left alone at its fullest']]) {
    const at = change => wrong(a => Object.assign(a[key], change));
    // Ten seconds at the cap, and the one picture that may be at either end.
    assert.deepEqual(at({ pictures: 161, calls: 161 * 80 }), []);
    assert.deepEqual(at({ pictures: 162, calls: 162 * 80 }), [`${name}: picturesPerSecond 16.2 > 16`]);
    const { drawCallsPerSecond: second, drawCallsPerPicture: picture } = HIGHEST_IDLE;
    assert.deepEqual(at({ pictures: 100, calls: second * 10 + second / 10 }), []);
    assert.deepEqual(at({ pictures: 100, calls: second * 10.2 }), [`${name}: drawCallsPerSecond ${second * 1.02} > ${second}`]);
    assert.deepEqual(at({ pictures: 50, calls: 50 * picture }), []);
    assert.deepEqual(at({ pictures: 50, calls: 50 * picture + 50 }), [`${name}: drawCallsPerPicture ${picture + 1} > ${picture}`]);
    // At rest every number is under its cap: that is no pass, whatever the renderer.
    for (const nothing of [{ mode: 'rest', pictures: 0, calls: 0 }, { pictures: 0 }, { calls: 0 }, { mode: 'rest' }, { mode: 'awake' }, { ms: 0 }, { pictures: undefined }]) {
      for (const renderer of ['ANGLE (some card)', SOFTWARE]) {
        const problems = wrong(a => { a.renderer = renderer; a.machine = { ...a.machine, mode: 'rest', pictures: 0, calls: 0 }; Object.assign(a[key], nothing); });
        assert.equal(problems.length, 1);
        assert.ok(problems[0].startsWith(`${name}: nothing measured: `), problems[0]);
      }
    }
  }
  assert.deepEqual(wrong(a => { a.hidden.pictures = 1; }), ['left alone, hidden: 1 pictures in 3 s nobody can see (hidden)']);
  assert.deepEqual(wrong(a => { a.hidden.mode = 'quiet'; }), ['left alone, hidden: 0 pictures in 3 s nobody can see (quiet)']);
});

const SOFTWARE = 'ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device), SwiftShader driver)';
test('office3d perf: without a graphics card an office left alone has to come to rest, with one it may', () => {
  const machine = (renderer, seen) => judged(r => { r.alone.renderer = renderer; Object.assign(r.alone.machine, seen); });
  const rests = { mode: 'rest', pictures: 0, calls: 0 };
  assert.deepEqual(machine('ANGLE (some card)', {}), []);
  assert.deepEqual(machine('ANGLE (some card)', rests), []);
  assert.deepEqual(machine(SOFTWARE, rests), []);
  for (const renderer of [SOFTWARE, 'llvmpipe (LLVM 17.0.6, 256 bits)']) assert.deepEqual(machine(renderer, {}), [`left alone on this machine: 75 pictures in 5000 ms (quiet, ${renderer})`]);
  for (const seen of [{ ...rests, pictures: 3 }, { pictures: 0 }, { mode: 'full' }, { ...rests, ms: 0 }]) assert.equal(machine('ANGLE (some card)', seen).length, 1);
});

test('office3d perf: an error or a request to elsewhere on any page fails', () => {
  for (const [i, { name }] of goodReport().pages.entries()) {
    assert.deepEqual(judged(r => { r.pages[i].errors.push('boom', 'again'); }), [`page (${name}): page errors: boom | again`]);
    assert.deepEqual(judged(r => { r.pages[i].blocked.push('https://x/'); }), [`page (${name}): requests outside 127.0.0.1: https://x/`]);
  }
});

test('office3d perf: the script waits by the shared rule, judges by the budget file and exits with the verdict', () => {
  const script = readFileSync(new URL('./verify-office3d-perf.mjs', import.meta.url), 'utf8').replaceAll('\r\n', '\n');
  for (const text of [
    "const budget = JSON.parse(readFileSync(path.join(root, 'scripts', 'office3d-budget.json'), 'utf8'));",
    '(${quietFrames})(${JSON.stringify(STEADY_RULE)})',
    'const failures = judgeReport(report, budget);',
    // The scenes with badges, on the four levels, and the fullest office: the organization in which everybody has a position.
    "  for (const level of [0, 3, 5, 6]) await furnishedCase(level, { placed: everybodyPlaced(), more: ', all with badges', shot: 'badges' });\n",
    // The scenes with every small thing on people, asked for by the most there can be.
    "  for (const level of [5, 6]) await furnishedCase(level, { placed: everybodyPlaced(), more: `, all with badges${SMALL_THINGS}`, shot: 'small things', small: true });\n",
    'TEAM_IDS.slice(0, MAX_SWEATING)', 'Array.from({ length: MAX_HANDOFFS }',
    // The same with the shop open at the place of its heaviest piece.
    "  for (const level of [5, 6]) await furnishedCase(level, { placed: everybodyPlaced(), more: `, all with badges${SMALL_THINGS}${LOOKING}`, shot: 'looking', small: true, looking: toLookAt });\n",
    'const toLookAt = await heaviestToLookAt();',
    '{ world: crowded, org: placed.org }',
    '{ world: furnished, org: placed?.org }',
    "  if (failures.length) {\n    console.error('office3d perf: FAIL\\n  ' + failures.join('\\n  '));\n  } else {\n    console.log('office3d perf: PASS');\n    failed = false;\n  }\n",
    'process.exitCode = failed ? 1 : 0;',
  ]) assert.equal(script.split(text).length - 1, 1, `once in the script: ${text}`);
  assert.deepEqual(script.match(/\bfailed = .*/g), ['failed = true;', 'failed = false;'], 'failed until the verdict is empty');
});
