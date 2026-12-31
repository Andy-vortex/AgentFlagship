// Parts of scripts/verify-office3d-perf.mjs that need no browser of their own; covered by scripts/office3d-perf.test.mjs.
// `quietFrames`, `watchQuiet`, `cheapPicture`, `countPictures` and `watchAlone` run in the page (their source is sent there), so they use nothing
// from outside themselves. The last part decides pass or fail from the finished report alone (`judgeReport`).
import { checkBudget, measuredValues } from '../packages/ui/src/office3d/logic/frameStats.ts';
import { MAX_SWEATING } from '../packages/ui/src/office3d/logic/gestureCues.ts';
import { MAX_HANDOFFS } from '../packages/ui/src/office3d/logic/handoff.ts';

/** The numbers that have to stand still: the ones `settled` in logic/frameStats.ts compares (the test holds the two together). */
export const STEADY_KEYS = ['mainCalls', 'shadowCalls', 'mainTriangles', 'shadowTriangles', 'geometries', 'textures', 'programs'];
/** Steady: every frame the same for this long, and for this many frames (the probe estimates the texture bytes anew every 30). */
export const STEADY_MS = 2500;
export const STEADY_FRAMES = 31;
/** What the script and the test give to `quietFrames`. */
export const STEADY_RULE = { keys: STEADY_KEYS, spanMs: STEADY_MS, frames: STEADY_FRAMES };

/**
 * Tells when the numbers have stood still: every drawn frame is looked at, and all of them have been the same for
 * `spanMs` and over at least `frames` different frames. null (nothing drawn yet, or other people) starts over.
 */
export function quietFrames({ keys, spanMs, frames }) {
  let same = null;
  let since = 0;
  let count = 0;
  let last = null;
  return (frame, now) => {
    const numbers = frame && keys.map(k => frame[k]).join('/');
    if (numbers !== same) {
      same = numbers;
      since = now;
      count = 0;
      last = null;
    }
    if (!frame) return false;
    if (frame.frame !== last) count += 1;
    last = frame.frame;
    return count >= frames && now - since >= spanMs;
  };
}

/** Page: looks at every animation frame and leaves the steady numbers in `__AO_PERF_QUIET__` (null until then). A newer watch ends the one before. */
export function watchQuiet(page, quiet, people) {
  const watch = {};
  page.__AO_PERF_QUIET__ = null;
  page.__AO_PERF_WATCH__ = watch;
  const look = () => {
    if (page.__AO_PERF_WATCH__ !== watch) return;
    const s = page.__AO_OFFICE3D_STATS__ || {};
    const frame = s.frame && s.frame.people === people ? s.frame : null;
    if (quiet(frame, page.performance.now())) page.__AO_PERF_QUIET__ = { frame, gpu: s.gpuBytesEstimate };
    else page.requestAnimationFrame(look);
  };
  page.requestAnimationFrame(look);
}

/**
 * Page: takes away what costs a software renderer most and is in none of the counts.
 *   __AO_PERF_BLUR__(on): the frosted glass behind 20 name tags is blurred anew for every frame of the canvas under it.
 *     Off from the start.
 *   __AO_PERF_PIXELS__(on): off, WebGL still gets and works through every draw call with all its vertices, in both
 *     passes, but fills no pixels (RASTERIZER_DISCARD). On from the start.
 * Draw calls, triangles, geometries, textures, programs and texture bytes are counted by three before any of this.
 */
export function cheapPicture(page) {
  const contexts = new Set();
  const proto = page.HTMLCanvasElement.prototype;
  const getContext = proto.getContext;
  proto.getContext = function (...args) {
    const gl = getContext.apply(this, args);
    if (gl && gl instanceof page.WebGL2RenderingContext) contexts.add(gl);
    return gl;
  };
  const sheet = new page.CSSStyleSheet();
  sheet.replaceSync('*, *::before, *::after { -webkit-backdrop-filter: none !important; backdrop-filter: none !important; }');
  page.document.adoptedStyleSheets = [...page.document.adoptedStyleSheets, sheet];
  page.__AO_PERF_BLUR__ = on => { sheet.disabled = on; };
  page.__AO_PERF_PIXELS__ = on => {
    let live = 0;
    for (const gl of contexts) {
      if (gl.isContextLost()) continue;
      live += 1;
      if (on) gl.disable(gl.RASTERIZER_DISCARD);
      else gl.enable(gl.RASTERIZER_DISCARD);
    }
    return live;
  };
}

/**
 * Page: counts every WebGL draw call and every picture (a frame of the page in which at least one was made) from the start
 * in `__AO_PERF_DRAWN__`. Between the two the shadow pass and the picture itself are not told apart: both cost.
 */
export function countPictures(page) {
  const drawn = { calls: 0, pictures: 0 };
  page.__AO_PERF_DRAWN__ = drawn;
  let last = null;
  const proto = page.WebGL2RenderingContext.prototype;
  for (const name of ['drawElements', 'drawArrays', 'drawElementsInstanced', 'drawArraysInstanced']) {
    const draw = proto[name];
    proto[name] = function (...args) {
      drawn.calls += 1;
      const frame = page.document.timeline.currentTime;
      if (frame !== last) drawn.pictures += 1;
      last = frame;
      return draw.apply(this, args);
    };
  }
}

/**
 * Page: what an office that is left alone draws in `ms` milliseconds at one of the `modes` of logic/framePace.ts. Somebody
 * may walk or wave in between: that time is not counted, and neither is the first picture after it, which was asked for
 * before. The rate is worked out from frames of the page, so a slow machine only makes it lower.
 * `never`: a mode the office may not be in at all, not even for a moment: seen, it is the answer, and nobody waits for the rest.
 * And one that draws a burst and then nothing for a quarter of the time is told as the mode `stands still`, whatever it says of itself.
 */
export function watchAlone(page, modes, ms, never = []) {
  return new Promise(done => {
    const got = { mode: null, ms: 0, frames: 0, pictures: 0, calls: 0 };
    let before = null;
    let without = 0;
    let still = 0;
    let steady = 0;
    const look = now => {
      const mode = (page.__AO_OFFICE3D_STATS__ || {}).pace;
      const { calls, pictures } = page.__AO_PERF_DRAWN__;
      if (mode !== got.mode) {
        Object.assign(got, { mode, ms: 0, frames: 0, pictures: 0, calls: 0 });
        without = 0;
        still = 0;
      }
      if (never.includes(mode)) {
        done(got);
        return;
      }
      steady = modes.includes(mode) && before && before.mode === mode ? steady + 1 : 0;
      if (steady > 2) {
        got.ms += now - before.now;
        got.frames += 1;
        got.pictures += pictures - before.pictures;
        got.calls += calls - before.calls;
        without = pictures === before.pictures ? without + 1 : 0;
        still = Math.max(still, without);
      }
      before = { mode, now, calls, pictures };
      if (got.ms >= ms) done(got.mode === 'quiet' && still * 4 > got.frames ? { ...got, mode: 'stands still' } : got);
      else page.requestAnimationFrame(look);
    };
    page.requestAnimationFrame(look);
  });
}

/**
 * Page: what an office that never settles into `quiet` (e.g. with every small thing moving) draws in `ms` milliseconds,
 * recording the highest draw calls of any single picture (`maxCalls`).
 */
export function watchPictureCalls(page, ms) {
  return new Promise(done => {
    const got = { ms: 0, frames: 0, pictures: 0, calls: 0, maxCalls: 0 };
    let before = null;
    const look = now => {
      const { calls, pictures } = page.__AO_PERF_DRAWN__;
      if (before) {
        got.ms += now - before.now;
        got.frames += 1;
        const dp = pictures - before.pictures;
        const dc = calls - before.calls;
        if (dp > 0) {
          got.pictures += dp;
          got.calls += dc;
          got.maxCalls = Math.max(got.maxCalls, dc / dp);
        }
      }
      if (pictures > 0 || before) before = { now, calls, pictures };
      if (got.ms >= ms) done(got);
      else page.requestAnimationFrame(look);
    };
    page.requestAnimationFrame(look);
  });
}

/** Prints when each scene starts and how long it took, also when it fails; only for reading, nothing is asserted on it. */
export function sceneTimes(print, now = () => performance.now()) {
  const begin = now();
  const seconds = ms => (ms / 1000).toFixed(1) + ' s';
  return async (scene, run) => {
    const start = now();
    print(`[${seconds(start - begin)}] ${scene}: start`);
    let end = 'failed after';
    try {
      const result = await run();
      end = 'took';
      return result;
    } finally {
      print(`[${seconds(now() - begin)}] ${scene}: ${end} ${seconds(now() - start)}`);
    }
  };
}

export const RESOURCE_KEYS = ['geometries', 'textures', 'programs'];
/** Programs the steady scene uses: renderer.info's count without the left-over pre-shadow variants (PROGRAM_PROBE in the script). */
export const programCount = r => r.programs - r.leftoverPrograms;
/**
 * Differences from the baseline, as text; empty when every count is back where it was. Tolerance 0 for
 * geometries, textures and the programs in use; the census has to agree with renderer.info, otherwise the
 * left-overs could not be told apart and the program comparison would mean nothing. A count that is no number fails.
 */
export function differs(base, now) {
  const problems = ['geometries', 'textures'].filter(k => now[k] !== base[k]).map(k => `${k} ${base[k]} -> ${now[k]}`);
  if (programCount(now) !== programCount(base)) {
    problems.push(`programs in use ${programCount(base)} -> ${programCount(now)} (renderer.info ${base.programs} -> ${now.programs}, left over before shadows ${base.leftoverPrograms} -> ${now.leftoverPrograms})`);
  }
  for (const r of [base, now]) {
    if (r.glPrograms !== r.programs) problems.push(`program census ${r.glPrograms} does not match renderer.info ${r.programs}`);
    for (const k of [...RESOURCE_KEYS, 'leftoverPrograms']) if (!Number.isFinite(r[k])) problems.push(`${k} not measured`);
  }
  return [...new Set(problems)];
}

/**
 * How many pieces of furniture stand in a furnished room follows the catalog: any number but 0 is N in the list of
 * scenes. Not at its fullest: the script asks for 80 pieces and six pets there, so another number is another scene.
 */
const anyPieces = name => name.replace(/^(L\d+) [1-9]\d* pieces\b/, '$1 N pieces');

/** The office at its fullest (level 6, every facility, 80 pieces, the pets in the picture): the one scene with triangles of its own in the budget file. */
const FULLEST = "L6 at its fullest, 80 pieces, 6 pets, everybody's own desk";
const capsOf = (name, budget) => name.startsWith('L6 at its fullest, ')
  ? { ...budget, limits: { ...budget.limits, mainTriangles: budget.crowded.mainTriangles } }
  : budget;

/** The places the camera can go to on each level; while coming closer every one of them is a scene. */
const ZONES = {
  0: ['zone-desks', 'zone-board', 'zone-lounge', 'zone-shop'],
  3: ['zone-desks', 'zone-board', 'zone-meeting', 'zone-lounge', 'zone-shop'],
  5: ['zone-desks', 'zone-board', 'zone-meeting', 'zone-lounge', 'zone-shop', 'zone-terrace', 'zone-lobby'],
  6: ['zone-desks', 'zone-board', 'zone-meeting', 'zone-lounge', 'zone-shop', 'zone-terrace', 'zone-lobby', 'zone-executive'],
};
/** The most small things that hang on people at once: a drop of sweat on as many as can have one, and every folder that can be on its way. */
export const SMALL_THINGS = `, ${MAX_SWEATING} drops of sweat and ${MAX_HANDOFFS} folders`;
/** The shop is open at 「看看摆哪」: one more piece in the picture, where it would stand, with its brackets and its arrow. */
export const LOOKING = ', looking where the heaviest piece would stand';
/** 「布置办公室」 is open and one piece selected there: its brackets and its arrow are one more mesh in the picture. */
export const ARRANGING = ', one piece selected in the arrange panel';
const placesOf = (level, party) => ['room', 'far out', ...(party ? ['room, celebrating', 'far out, celebrating'] : []), ...ZONES[level]];
const closer = (level, name, party) => [name, ...placesOf(level, party).map(place => `${name}: ${place}`)];

/**
 * Page: lets the script say how long a frame takes. `__AO_PERF_STEP__(ms)`: from now on performance.now(), which
 * everything that moves in the 3D view goes by, stands still within a frame and is `ms` further in the next one, however
 * long the machine needs; 0: the real clock again, going on from there. So a path is drawn in the very same frames on
 * every machine, and in those of a slow one on a fast one. Sent to the page as source like the ones above, before the
 * page's own scripts: its callback is then the first of every frame.
 */
export function stepClock(page) {
  const real = page.performance.now.bind(page.performance);
  let ahead = 0;
  let now = null;
  let step = 0;
  page.performance.now = () => now ?? real() + ahead;
  const tick = () => {
    page.requestAnimationFrame(tick);
    if (now !== null) now += step;
  };
  page.requestAnimationFrame(tick);
  page.__AO_PERF_STEP__ = ms => {
    if (ms) {
      now ??= real() + ahead;
      step = ms;
    } else if (now !== null) {
      ahead = now - real();
      now = null;
    }
  };
}

/** How long a frame takes on the paths below, in milliseconds: from a quick machine to a very slow one. */
export const FRAME_MS = [16, 33, 66, 100, 250];
/**
 * The ways through the office of which every single frame is held against the caps, at each of FRAME_MS: `ms` is how long
 * the way takes at least. Home from as close as the camera goes to each place, closer: from the whole room to the desks
 * and on with the wheel, from close by one place over to another, over to a pet with 去看看, dragged from one
 * side round to the other and back (as a whole, and with the nearest people in full), and with the picture's quality
 * changing on the way home.
 */
export const PATHS = [
  ...['room', ...ZONES[6]].map(place => ({ path: `home from ${place}`, ms: 1100 })),
  // The first frame after a press is a long one on every machine (the panels change too): the camera counts 100 ms of it.
  { path: 'home from room, after a slow start', ms: 1100 },
  { path: 'closer to zone-desks', ms: 2200 },
  { path: 'zone-board over to zone-desks', ms: 2200 },
  { path: 'to see a pet', ms: 1100 },
  { path: 'dragged round', ms: 1600 },
  { path: 'dragged round, closer', ms: 1600 },
  { path: 'home in another quality', ms: 1100 },
  // On the page of the heaviest piece looked at with 看看摆哪: from as close as it goes, and from the piece itself.
  { path: 'home from room, a piece tried out', ms: 1100, tried: true },
  { path: 'home from room, a piece tried out, after a slow start', ms: 1100, tried: true },
  { path: 'home from the piece tried out', ms: 1100, tried: true },
];
const everyFrame = (path, frameMs) => `every frame, ${path}, ${frameMs} ms`;

const between = (a, b) => Math.hypot(...a.eye.map((v, i) => v - b.eye[i]));

/** What is wrong with one way: a frame over a cap, wherever on the way it is, or frames that are not those of the whole way. */
function pathProblems({ path, frameMs, frames, values }, budget) {
  const problems = [];
  const most = key => Math.max(...frames.map(f => f[key]));
  // Not the script's word for it: the two that matter are looked up in every frame again.
  problems.push(...checkBudget({ ...values, mainTriangles: most('mainTriangles'), mainCalls: most('mainCalls') }, budget).failures);
  const { ms } = PATHS.find(p => p.path === path) ?? { ms: NaN };
  if (!(frames.length * frameMs >= ms)) problems.push(`${frames.length} frames of ${frameMs} ms are not the whole way (${ms} ms)`);
  const next = frames.slice(1).map((f, i) => [frames[i], f]);
  if (!next.every(([a, b]) => b.frame === a.frame || b.frame === a.frame + 1)) problems.push('a frame was drawn and not looked at');
  // Once the camera has arrived the view may leave a frame of the page out; before that it would take a longer step than meant.
  const later = frames.filter((f, i) => i === 0 || f.frame !== frames[i - 1].frame);
  const left = later.slice(1).some((f, i) => frames.filter(g => g.frame === later[i].frame).length > 1 && between(f, later[i]) > 1e-3);
  if (left) problems.push('no picture for a frame on the way');
  if (!next.every(([a, b]) => Math.abs(b.now - a.now - frameMs) < 1e-3)) problems.push(`a frame took other than ${frameMs} ms`);
  const far = Math.max(...frames.map(f => between(f, frames[0])));
  if (!(far > 1)) problems.push(`the camera went ${far} m, so this is no way`);
  if (path.endsWith('another quality') && new Set(frames.map(f => f.shadowMapSize).filter(n => n > 0)).size < 2) problems.push('the quality did not change');
  return problems;
}

/**
 * Every scene the script has to measure, by the names `judgeReport` gives them. Written down here and not taken from the
 * script, so a scene that is left out there fails; whoever adds or removes one changes this list too.
 */
export const SCENES = [
  '20 people',
  'baseline before unmounting',
  'baseline after unmount and mount (cycle 1)',
  'baseline after unmount and mount (cycle 2)',
  'baseline with 20 members',
  'baseline after 20 -> 5 -> 20 people (cycle 1, 5 people)',
  'baseline after 20 -> 5 -> 20 people (cycle 1, 20 people)',
  'baseline after 20 -> 5 -> 20 people (cycle 2, 5 people)',
  'baseline after 20 -> 5 -> 20 people (cycle 2, 20 people)',
  ...[0, 3, 5, 6].flatMap(level => [
    `L${level} as built`,
    `L${level} full dress`,
    `L${level} everybody different`,
    `L${level} decor`,
    `L${level} everybody different and decor`,
    `L${level} full dress and decor`,
  ]),
  ...[0, 6].flatMap(level => closer(level, `L${level} full dress and decor, coming closer`, false)),
  ...[0, 6].flatMap(level => [`L${level} everybody in a wheelchair`, ...closer(level, `L${level} everybody in a wheelchair, coming closer`, false)]),
  ...['', ', all with badges'].flatMap(more => [0, 3, 5, 6].flatMap(level => [
    `L${level} N pieces, full dress and decor${more}`,
    ...closer(level, `L${level} N pieces, full dress and decor${more}, coming closer`, true),
    `L${level} N pieces, full dress and decor${more}, one person selected`,
  ])),
  ...[5, 6].flatMap(level => [
    `L${level} N pieces, full dress and decor, all with badges${SMALL_THINGS}`,
    ...closer(level, `L${level} N pieces, full dress and decor, all with badges${SMALL_THINGS}, coming closer`, true),
    `L${level} N pieces, full dress and decor, all with badges${SMALL_THINGS}${LOOKING}`,
    ...closer(level, `L${level} N pieces, full dress and decor, all with badges${SMALL_THINGS}${LOOKING}, coming closer`, true),
    `L${level} N pieces, full dress and decor, all with badges${SMALL_THINGS}${ARRANGING}`,
    ...closer(level, `L${level} N pieces, full dress and decor, all with badges${SMALL_THINGS}${ARRANGING}, coming closer`, true),
  ]),
  ...closer(6, `${FULLEST}, coming closer`, true),
  FULLEST,
  ...['noon', 'night', 'noon again', 'simplest picture', 'best picture again', 'after 20 times round'].map(state => `switching: ${state}`),
  ...PATHS.flatMap(({ path }) => FRAME_MS.map(ms => everyFrame(path, ms))),
  'page (every frame)',
  'baseline after 30 outfits',
  'baseline after 30 decors',
  'left alone',
  'left alone, hidden',
  'left alone at its fullest',
  'left alone at its fullest, with every small thing',
  `left alone at its fullest, with every small thing${LOOKING}`,
  'left alone on this machine',
  ...['left alone', 'left alone at its fullest', 'left alone at its fullest, with every small thing', `left alone at its fullest, with every small thing${LOOKING}`, 'left alone on this machine', 'stand-in team', 'CROWD', 'worst cases', 'L0 furnished', 'L3 furnished', 'L5 furnished', 'L6 furnished', 'L0 badges', 'L3 badges', 'L5 badges', 'L6 badges', 'L5 looking', 'L6 looking', 'L5 arranging', 'L6 arranging', 'L5 small things', 'L6 small things', 'fullest', 'switching'].map(page => `page (${page})`),
];

/** The office left open: the first state, those it goes through, and how often it goes round all of them before the last look. */
export const SWITCH_ROUNDS = 20;

/** What is missing from `names` and what is too many, in any order; a name that is there twice is one too many. */
export function compareScenes(expected, names) {
  const left = [...names];
  const missing = expected.filter(name => {
    const i = left.indexOf(name);
    if (i !== -1) left.splice(i, 1);
    return i === -1;
  });
  return [...missing.map(name => `scene not measured: ${name}`), ...left.map(name => `scene not in the list (SCENES in office3d-perf-lib.mjs), or there twice: ${name}`)];
}

/**
 * In a scene that is there for the badges everybody wears one: the page says so (the marks on the name tags), and the
 * chests are in the picture, seen by the triangles it has more than the same scene without. While coming closer the
 * highest counts of two runs are not of the same frame, and the fullest office has no scene without: there only the first.
 */
function badgeProblems({ name, values, badges }, team, cases) {
  const { placed, worn, trianglesEach } = badges ?? {};
  if (!(worn > 0 && worn === placed && placed === team)) return [`badges: worn by ${worn}, meant for ${placed}, of ${team} people`];
  const without = cases.find(other => name.includes(', all with badges') && !name.endsWith('coming closer') && other.name === name.replace(', all with badges', ''));
  if (!without) return [];
  const more = values.mainTriangles - without.values.mainTriangles;
  // A card and one bar are the least a badge is.
  return more >= worn * Math.max(4, trianglesEach) ? [] : [`badges not in the picture: ${more} triangles more than without, ${worn} badges of ${trianglesEach}`];
}

/**
 * All of them hang on people in every single frame (`drops`, `folders`: the fewest of any frame), and together they were
 * really drawn, in one and the same frame (`drawn`): with one missing it is not the worst case.
 */
function smallThingProblems({ small }) {
  const { drops, folders, drawn } = small ?? {};
  return drops === MAX_SWEATING && folders === MAX_HANDOFFS && drawn === MAX_SWEATING + MAX_HANDOFFS ? []
    : [`small things: ${drops} drops of sweat and ${folders} folders, ${drawn} drawn at once, meant to be ${MAX_SWEATING} and ${MAX_HANDOFFS}`];
}

/** How many of these triangles (`points`: nine numbers each, counter-clockwise from the front) look at a camera that stands at `eye`; one without a size looks nowhere. */
export function facing(points, eye) {
  let n = 0;
  for (let i = 0; i < points.length; i += 9) {
    const [ax, ay, az, bx, by, bz, cx, cy, cz] = points.slice(i, i + 9);
    const normal = [(by - ay) * (cz - az) - (bz - az) * (cy - ay), (bz - az) * (cx - ax) - (bx - ax) * (cz - az), (bx - ax) * (cy - ay) - (by - ay) * (cx - ax)];
    if (normal[0] * (eye[0] - ax) + normal[1] * (eye[1] - ay) + normal[2] * (eye[2] - az) > 0) n += 1;
  }
  return n;
}

/**
 * The pixels of a picture these triangles cover, as `y * width + x` of the whole page: by plain geometry, whatever stands
 * in front of them. `camera`: at `eye`, looking against `from` (a direction of length 1) with `fovDeg` from top to bottom,
 * its canvas at `left`, `top` of a page `page` pixels wide.
 */
export function covered(points, { eye, from, fovDeg, left, top, width, height, page }) {
  const flat = Math.hypot(from.x, from.z);
  const right = [from.z / flat, 0, -from.x / flat];
  const up = [from.y * right[2], from.z * right[0] - from.x * right[2], -from.y * right[0]];
  const scale = height / 2 / Math.tan((fovDeg * Math.PI) / 360);
  const dot = (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
  const pixels = new Set();
  for (let i = 0; i < points.length; i += 9) {
    const [a, b, c] = [0, 3, 6].map(k => {
      const to = eye.map((v, j) => points[i + k + j] - v);
      const depth = -dot(to, [from.x, from.y, from.z]);
      return [left + width / 2 + (dot(to, right) / depth) * scale, top + height / 2 - (dot(to, up) / depth) * scale];
    });
    const side = (p, q, x, y) => (q[0] - p[0]) * (y - p[1]) - (q[1] - p[1]) * (x - p[0]);
    const [xs, ys] = [0, 1].map(k => [a, b, c].map(p => p[k]));
    for (let y = Math.max(top, Math.floor(Math.min(...ys))); y <= Math.min(top + height - 1, Math.max(...ys)); y++) {
      for (let x = Math.max(left, Math.floor(Math.min(...xs))); x <= Math.min(left + width - 1, Math.max(...xs)); x++) {
        const s = [side(a, b, x + 0.5, y + 0.5), side(b, c, x + 0.5, y + 0.5), side(c, a, x + 0.5, y + 0.5)];
        if (s.every(v => v > 0) || s.every(v => v < 0)) pixels.add(y * page + x);
      }
    }
  }
  return pixels;
}

/**
 * The piece that is looked at is really in the picture. In every frame while coming closer the view says it shows it. The
 * scene itself is seen from the usual view (`zone`), and a step beside that, held against the same picture without the
 * piece (`moved`: how far apart the two cameras are):
 *   - `added` triangles more were drawn, exactly the `faces` of the piece and its marks that look at this very camera and
 *     `left` that look away and are sent all the same (scene/facing.ts cuts its list at both ends, not in between);
 *   - of the `pixels` where the piece itself is by geometry more than half have `changed`: with nothing in front of it
 *     nearly all do, behind something none. What is counted above is counted hidden or not.
 */
function lookingProblems({ name, looking, frames }) {
  if (!looking?.id) return ['looking: at nothing'];
  const { id, zone, moved, added, faces, left, pixels, changed } = looking;
  if (name.endsWith('coming closer')) return looking.frames > 0 && looking.frames === frames ? [] : [`looking: at ${id} in ${looking.frames} of ${frames} frames`];
  const problems = [];
  if (zone !== 'home') problems.push(`looking: the camera is at ${zone}, not at home`);
  if (moved !== 0) problems.push(`looking: the camera is ${moved} m from where it was without ${id}`);
  if (!(faces > 0 && left >= 0 && added === faces + left)) problems.push(`looking: ${id} is not in the picture as it is: ${added} triangles more than without it, not the ${faces} that face the camera and ${left} between them`);
  if (!(pixels > 0 && changed > pixels / 2)) problems.push(`looking: ${id} is not to be seen: ${changed} of its ${pixels} pixels are other than without it`);
  return problems;
}

/**
 * A piece is really selected: in every frame while coming closer its row in the panel says so, and from the usual place the
 * picture has at least the triangles of the marks (`marks`) more than just before (`added`).
 */
function arrangingProblems({ name, arranging, frames }) {
  if (!arranging?.id) return ['arranging: nothing selected'];
  if (name.endsWith('coming closer')) return arranging.frames > 0 && arranging.frames === frames ? [] : [`arranging: ${arranging.id} selected in ${arranging.frames} of ${frames} frames`];
  return arranging.marks > 0 && arranging.added >= arranging.marks ? [] : [`arranging: the marks are not in the picture: ${arranging.added} triangles more than before, they have ${arranging.marks}`];
}

/**
 * An office nobody touches costs power for as long as it is open. First of all it has to have been seen at the low rate, and
 * drawn: numbers of an office at rest are under every cap and say nothing. Then no more pictures and draw calls a second
 * than the caps in `idle` of the budget file, and no more draw calls in one picture, which no slow machine can hide.
 */
function aloneProblems({ mode, ms, pictures, calls }, idle) {
  if (mode !== 'quiet' || !(pictures > 0) || !(calls > 0) || !(ms > 0)) return [`nothing measured: ${pictures} pictures and ${calls} draw calls in ${ms} ms (${mode})`];
  const problems = [];
  const caps = [
    ['picturesPerSecond', pictures * 1000 / ms, 1000 / ms],
    ['drawCallsPerSecond', calls * 1000 / ms, (calls / pictures) * (1000 / ms)],
    ['drawCallsPerPicture', calls / pictures, 0],
  ];
  // The time begins and ends anywhere between two pictures, so there may be one more of them than the rate.
  for (const [key, value, one] of caps) if (!(value <= idle[key] + one)) problems.push(`${key} ${Number(value.toFixed(2))} > ${idle[key]}`);
  return problems;
}

/**
 * The fullest office with every small thing moving never settles into `quiet`: judged by the heaviest single picture
 * drawn during the watch, against `idle.drawCallsPerPicture`.
 */
function aloneFullestSmallProblems({ ms, pictures, calls, maxCalls }, idle) {
  if (!(pictures > 0) || !(calls > 0) || !(ms > 0) || !Number.isFinite(maxCalls)) {
    return [`nothing measured: ${pictures} pictures and ${calls} draw calls in ${ms} ms`];
  }
  return maxCalls <= idle.drawCallsPerPicture ? [] : [`drawCallsPerPicture ${Number(maxCalls.toFixed(2))} > ${idle.drawCallsPerPicture}`];
}

/** On the machine as it is an office may rest, and one that draws in software has to: a picture there keeps every core busy. */
function onThisMachine({ mode, ms, pictures }, renderer) {
  const software = /swiftshader|llvmpipe|software|basic render/i.test(renderer);
  const right = ms > 0 && (mode === 'rest' ? pictures === 0 : mode === 'quiet' && !software && pictures > 0);
  return right ? [] : [`${pictures} pictures in ${ms} ms (${mode}, ${renderer})`];
}

/** Every scene of a report with what is wrong in it, worked out anew from the numbers in the report. */
export function reportScenes(report, budget) {
  const scenes = [];
  const note = (name, problems) => scenes.push({ name, problems });
  const overCaps = (values, caps = budget) => checkBudget(values, caps).failures;
  const { baseline: { mount, people }, worst } = report;

  note(`${report.frame.people} people`, overCaps(measuredValues(report.frame, report.gpuBytesEstimate)));

  note('baseline before unmounting', differs(mount.base, mount.base));
  for (const c of mount.cycles) {
    const problems = differs(mount.base, c.remounted);
    // README: the shadow map's own depth programs stay counted until the context goes; geometries and textures must not.
    const { geometries, textures } = c.afterUnmount;
    if (geometries !== 0 || textures !== 0) problems.push(`after unmount ${geometries} geometries and ${textures} textures are still held (expected 0)`);
    note(`baseline after unmount and mount (cycle ${c.cycle})`, problems);
  }

  note(`baseline with ${report.team} members`, differs(people.base, people.base));
  for (const s of people.steps) {
    // Everybody again: back to the first counts. Fewer: the same as the first time with that many.
    const before = s.people === report.team ? people.base : people.steps.find(first => first.people === s.people).counts;
    note(`baseline after 20 -> 5 -> 20 people (cycle ${s.cycle}, ${s.people} people)`, differs(before, s.counts));
  }

  for (const c of worst.cases) {
    const problems = overCaps(c.values, capsOf(c.name, budget));
    // Furniture that is in the world but not in the picture would leave the count as in the same room without any.
    const level = /^(L\d+) \d+ pieces, full dress and decor(?:, all with badges)?$/.exec(c.name)?.[1];
    const bare = level && worst.cases.find(other => other.name === `${level} full dress and decor`);
    if (bare && !(c.values.mainTriangles > bare.values.mainTriangles)) {
      problems.push(`no furniture in the picture: mainTriangles ${c.values.mainTriangles}, without furniture ${bare.values.mainTriangles}`);
    }
    if (c.name.includes(', all with badges') || c.name.startsWith('L6 at its fullest, ')) problems.push(...badgeProblems(c, report.team, worst.cases));
    if (c.name.includes(SMALL_THINGS)) problems.push(...smallThingProblems(c));
    if (c.name.includes(LOOKING)) problems.push(...lookingProblems(c));
    if (c.name.includes(ARRANGING)) problems.push(...arrangingProblems(c));
    note(c.name, problems);
    for (const place of c.places ?? []) note(`${c.name}: ${place}`, []);
  }

  // Left open from day to night and from the best picture to the simplest: the caps are the same in every state, no state
  // keeps the programs of another one, and the first state is the first state again whenever it comes back.
  const start = worst.switching.find(s => s.state === 'noon');
  for (const { state, values, counts } of worst.switching) {
    const problems = [...overCaps(values, capsOf(FULLEST, budget)), ...differs(counts, counts)];
    if (counts.leftoverPrograms !== 0) problems.push(`${counts.leftoverPrograms} programs of another state are still held`);
    // Without the first state the scene is reported as missing, and there is nothing to compare with.
    if (start && /again$|times round$/.test(state)) problems.push(...differs(start.counts, counts));
    // The two ends of the switch are in the picture: with shadows, and without, which is only at night. The simplest
    // picture has them, too: people and furniture would float.
    const shadows = state !== 'night';
    if (counts.shadowsOn !== shadows) problems.push(`shadows ${counts.shadowsOn ? 'on' : 'off'}, meant to be ${shadows ? 'on' : 'off'}`);
    note(`switching: ${state}`, [...new Set(problems)]);
  }

  for (const way of worst.paths) note(everyFrame(way.path, way.frameMs), pathProblems(way, budget));

  for (const { what, turns, before, after } of worst.changes) {
    const problems = differs(before, after);
    if (!Number.isFinite(before.textureBytes) || before.textureBytes !== after.textureBytes) problems.push(`texture bytes ${before.textureBytes} -> ${after.textureBytes}`);
    note(`baseline after ${turns} ${what}`, problems);
  }

  if (report.alone?.seen) note('left alone', aloneProblems(report.alone.seen, budget.idle));
  if (report.alone?.fullest) note('left alone at its fullest', aloneProblems(report.alone.fullest, budget.idle));
  if (report.alone?.fullestSmall) note('left alone at its fullest, with every small thing', aloneFullestSmallProblems(report.alone.fullestSmall, budget.idle));
  if (report.alone?.fullestSmallLooking) note(`left alone at its fullest, with every small thing${LOOKING}`, aloneFullestSmallProblems(report.alone.fullestSmallLooking, budget.idle));
  if (report.alone?.machine) note('left alone on this machine', onThisMachine(report.alone.machine, report.alone.renderer));
  if (report.alone?.hidden) {
    const { mode, pictures, ms } = report.alone.hidden;
    note('left alone, hidden', mode === 'hidden' && pictures === 0 && ms > 0 ? [] : [`${pictures} pictures in ${Math.round(ms / 1000)} s nobody can see (${mode})`]);
  }

  for (const { name, errors, blocked } of report.pages) {
    note(`page (${name})`, [
      ...(errors.length ? ['page errors: ' + errors.join(' | ')] : []),
      ...(blocked.length ? ['requests outside 127.0.0.1: ' + blocked.join(' ')] : []),
    ]);
  }
  return scenes;
}

/**
 * Everything that makes the run fail, as text; empty is a pass. Only the report counts: every number in it is held
 * against the caps or its baseline again, and its scenes against `expected`.
 */
export function judgeReport(report, budget, expected = SCENES) {
  const scenes = reportScenes(report, budget);
  return [
    ...compareScenes(expected, scenes.map(s => anyPieces(s.name))),
    ...scenes.flatMap(s => s.problems.map(problem => `${s.name}: ${problem}`)),
  ];
}
