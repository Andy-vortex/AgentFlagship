// Parts of scripts/verify-office3d-perf.mjs that need no browser of their own; covered by scripts/office3d-perf.test.mjs.
// `quietFrames`, `watchQuiet` and `cheapPicture` run in the page (their source is sent there), so they use nothing
// from outside themselves.

/** The numbers that have to stand still: the ones `settled` in logic/frameStats.ts compares (the test holds the two together). */
export const STEADY_KEYS = ['mainCalls', 'shadowCalls', 'mainTriangles', 'shadowTriangles', 'geometries', 'textures', 'programs'];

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
