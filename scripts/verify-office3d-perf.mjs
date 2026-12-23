// Counts what the 3D office draws for 20 people and fails when a number goes above its cap in
// scripts/office3d-budget.json. Real headless Chrome, production UI build, isolated fixture kernel
// (scripts/delivery-fixture.mts, scenario EMPTY); no model calls, no request leaves 127.0.0.1.
//
//   node scripts/verify-office3d-perf.mjs <output folder>
//
// Needs `pnpm --filter "@agent-office/ui..." build` first. Chrome is taken from $CHROME, else
// `google-chrome` / `chromium` on PATH (Linux, macOS) or the default install folder (Windows). It is
// driven over the DevTools protocol with Node's built-in WebSocket, so nothing is installed for it.
//
// Only counts are asserted (draw calls of the main and the shadow pass, triangles, geometries,
// textures, programs, texture bytes): they are the same on any GPU for the same scene and viewport.
// Frame rate is not asserted; headless Chrome on CI renders with SwiftShader on the CPU.
//
// Then the resource baseline (world-rulings, B3): what the renderer holds (renderer.info.memory geometries
// and textures, and the number of compiled programs) must come back to the first steady values
//   - after the 3D view is unmounted and mounted again, twice (after each unmount geometries and textures
//     must be 0 before the WebGL context is dropped), and
//   - after the number of people goes 20 -> 5 -> 20 while the view stays mounted, twice: a second fixture
//     kernel (scenario CROWD) reports 20 or 5 installed tools, changed by POST /api/agents/scan, so the
//     office gets new members over the WebSocket like in the app (the stand-in team is fixed per mount).
// Tolerance 0: for the same scene and viewport these counts are the same on every frame once steady (the
// budget check above relies on that too), so any difference is something kept or lost across the change.
// The numbers go to office3d-perf.json under "baseline" and to the log.
//
// Then the worst cases, under the very same caps: everybody wears the heaviest thing in every place, the room has
// its heaviest decor, and both at once, in the smallest and the largest offices; the same with every kind of furniture put
// out, from a kernel world (layout.placements, layout.decor), on levels 0, 3, 5 and 6. Then closer, where the full versions
// of people and things are drawn: from the usual view and from as far out as it goes, (with the furniture) also while a milestone is celebrated, and at every
// place of the room, all the way in: the highest count of all frames on the way. After dressing everybody anew 30 times, and redecorating 30 times, the
// counts must be exactly those of before. A third page is told that the kernel has no world (404), so the page
// switches __AO_OFFICE3D_LOOKS__ and __AO_OFFICE3D_DECOR__ decide; BENCH_CHANGE_EVENT makes the view read them again.
// Last on each furnished page one person is clicked (the ring on the floor, the card) and the counts are read again.
// The numbers go to office3d-perf.json under "worst".
//
// Then the office at its fullest (住满了): the largest one with 80 pieces standing, everybody in full dress with the
// heaviest desk equipment, the heaviest pets that can be out at once, every facility and snow outside, seen from
// everywhere like the other worst cases. Its own cap on triangles (`crowded` in the budget file); every other cap is
// the one of the other scenes.
//
// Coming closer takes thousands of frames, and CI's software renderer needs over 100 ms for one with all its pixels.
// So the name tags' frosted glass is off, and while coming closer no pixels are filled; every frame is still drawn
// and counted (office3d-perf-lib.mjs, cheapPicture). Pictures are taken with both on. Every scene prints when it
// starts and how long it took, so a slow or cancelled run shows where the time went.
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { createServer } from 'node:net';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { APPEARANCE_REGISTRY } from '../packages/ui/src/office3d/logic/appearance.ts';
import { FACILITY_IDS } from '../packages/ui/src/office3d/logic/facilities.ts';
import { DECOR_REGISTRY } from '../packages/ui/src/office3d/logic/decor.ts';
import { BENCH_CHANGE_EVENT, demoTeam } from '../packages/ui/src/office3d/logic/demoTeam.ts';
import { GEAR_REGISTRY } from '../packages/ui/src/office3d/logic/gear.ts';
import { MAX_PETS, PET_REGISTRY } from '../packages/ui/src/office3d/logic/pets.ts';
import { checkBudget, measuredValues } from '../packages/ui/src/office3d/logic/frameStats.ts';
import { blockedCells, checkPlacement } from '../packages/ui/src/office3d/logic/furnitureGrid.ts';
import { memberZoneOf } from '../packages/ui/src/office3d/logic/members.ts';
import { createOfficePlanner, zoneBounds } from '../packages/ui/src/office3d/logic/officePlan.ts';
import { handParts, ornamentParts, wearableParts } from '../packages/ui/src/office3d/scene/accessoryShapes.ts';
import { gearGeometry } from '../packages/ui/src/office3d/scene/gearShapes.ts';
import { petGeometry } from '../packages/ui/src/office3d/scene/petShapes.ts';
import { farHandParts, farOrnamentParts, farWearableParts } from '../packages/ui/src/office3d/scene/farShapes.ts';
import { createFixtureWorld } from '../packages/ui/src/world/fixture.ts';
import { STEADY_KEYS, cheapPicture, quietFrames, sceneTimes, watchQuiet } from './office3d-perf-lib.mjs';

const root = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const requireFromUi = createRequire(path.join(root, 'packages', 'ui', 'package.json'));
const { MILESTONES } = await import(pathToFileURL(requireFromUi.resolve('@agent-office/shared/world')).href);
const TEAM = 20;
/** Noon: daylight, evening lamps off, so the lights (and the programs they compile) are the same on every run. */
const CLOCK = 720;
const VIEW = { width: 1440, height: 900 };
/** A moment of the idle schedule at which three people use facilities (logic/routine.ts); in benchmark mode it stands still. */
const CROWDED_AT = 241290000;
/** Steady: every frame the same for this long, and for this many frames (the probe estimates the texture bytes anew every 30). */
const STEADY_MS = 2500;
const STEADY_FRAMES = 31;
/** Coming closer: this many turns of the wheel (from the usual view, and from as far out as it goes, to as close as it goes), and every count is read on this many frames after each. */
const ZOOM_TICKS = 30;
const FAR_TICKS = 40;
const ZOOM_FRAMES = 2;
const TIMEOUT_MS = 120000;

const out = path.resolve(process.argv[2] ?? '');
if (!process.argv[2]) throw new Error('usage: node scripts/verify-office3d-perf.mjs <output folder>');
mkdirSync(out, { recursive: true });
const budget = JSON.parse(readFileSync(path.join(root, 'scripts', 'office3d-budget.json'), 'utf8'));

function findChrome() {
  if (process.env.CHROME) return process.env.CHROME;
  if (process.platform === 'win32') {
    for (const base of [process.env.PROGRAMFILES, process.env['PROGRAMFILES(X86)'], process.env.LOCALAPPDATA]) {
      const exe = base && path.join(base, 'Google', 'Chrome', 'Application', 'chrome.exe');
      if (exe && existsSync(exe)) return exe;
    }
  } else if (process.platform === 'darwin') {
    const exe = '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
    if (existsSync(exe)) return exe;
  } else {
    for (const name of ['google-chrome', 'google-chrome-stable', 'chromium', 'chromium-browser']) {
      const found = spawnSync('which', [name], { encoding: 'utf8' });
      if (found.status === 0 && found.stdout.trim()) return found.stdout.trim();
    }
  }
  throw new Error('Chrome not found; set CHROME to its executable');
}

function freePort() {
  return new Promise((resolve, reject) => {
    const server = createServer();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
}

const scene = sceneTimes(line => console.log('office3d perf: ' + line));
const sleep = ms => new Promise(r => setTimeout(r, ms));

async function waitFor(what, check, timeout = TIMEOUT_MS) {
  const end = Date.now() + timeout;
  for (;;) {
    const value = await check();
    if (value) return value;
    if (Date.now() > end) throw new Error('timed out waiting for ' + what);
    await sleep(200);
  }
}

/** Resolves when the process has exited, or after `ms` (false then). */
function exited(p, ms) {
  if (!p || p.exitCode !== null || p.signalCode !== null) return Promise.resolve(true);
  return new Promise(resolve => {
    const timer = setTimeout(() => resolve(false), ms);
    p.once('exit', () => { clearTimeout(timer); resolve(true); });
  });
}

/**
 * Removes the scratch folder. On Windows Chrome's helper processes can hold files in the profile for a
 * moment after the browser process itself has exited (EPERM / EBUSY), so this tries again with growing
 * pauses and in the end only warns: what is left is scratch, and the measurement has already decided.
 */
async function removeScratch(dir) {
  const tries = 8;
  for (let i = 1; ; i++) {
    try {
      rmSync(dir, { recursive: true, force: true });
      return;
    } catch (error) {
      if (i >= tries) {
        console.warn(`office3d perf: warning: could not remove the scratch folder ${dir} (${error.code ?? error.message}); left behind`);
        return;
      }
      await sleep(250 * i);
    }
  }
}

/** Minimal DevTools protocol client over one browser WebSocket, flat sessions. */
class Cdp {
  constructor(url) {
    this.ws = new WebSocket(url);
    this.next = 1;
    this.pending = new Map();
    this.listeners = [];
    this.ws.addEventListener('message', event => {
      const msg = JSON.parse(String(event.data));
      if (msg.id && this.pending.has(msg.id)) {
        const { resolve, reject } = this.pending.get(msg.id);
        this.pending.delete(msg.id);
        if (msg.error) reject(new Error(msg.error.message));
        else resolve(msg.result);
      } else if (msg.method) {
        for (const l of this.listeners) l(msg);
      }
    });
  }
  open() {
    return new Promise((resolve, reject) => {
      this.ws.addEventListener('open', resolve, { once: true });
      this.ws.addEventListener('error', () => reject(new Error('DevTools socket failed')), { once: true });
    });
  }
  send(method, params = {}, sessionId) {
    const id = this.next++;
    this.ws.send(JSON.stringify({ id, method, params, ...(sessionId ? { sessionId } : {}) }));
    return new Promise((resolve, reject) => this.pending.set(id, { resolve, reject }));
  }
  on(listener) {
    this.listeners.push(listener);
  }
  close() {
    this.ws.close();
  }
}

const home = mkdtempSync(path.join(out, 'af-browser-'));
const env = homeDir => {
  // The fixture insists on a home folder named af-browser-*; it splits on '/', so give it forward slashes.
  const homeArg = homeDir.split(path.sep).join('/');
  const extra = {
    ...(process.env.AF_KERNEL_BIN ? { AF_KERNEL_BIN: process.env.AF_KERNEL_BIN } : {}),
  };
  return process.platform === 'win32'
    ? { SystemRoot: process.env.SystemRoot, PATH: process.env.PATH, HOME: homeArg, USERPROFILE: homeArg, TEMP: homeDir, TMP: homeDir, LANG: 'en_US.UTF-8', GIT_CONFIG_NOSYSTEM: '1', ...extra }
    : { HOME: homeDir, TMPDIR: homeDir, LANG: 'en_US.UTF-8', PATH: '/usr/bin:/bin', GIT_CONFIG_NOSYSTEM: '1', ...extra };
};

/** One isolated fixture kernel in its own af-browser-* home; `ready` resolves once it prints AF_READY. */
async function startKernel(homeDir, scenario) {
  const port = await freePort();
  const proc = spawn(process.execPath, ['--experimental-strip-types',
    'scripts/delivery-fixture.mts', String(port), scenario], { cwd: root, env: env(homeDir), stdio: ['pipe', 'pipe', 'inherit'], windowsHide: true });
  const waiters = [];
  const lines = createInterface({ input: proc.stdout });
  lines.on('line', line => {
    for (let i = waiters.length - 1; i >= 0; i--) {
      if (waiters[i].match(line)) {
        const [w] = waiters.splice(i, 1);
        w.resolve(line);
      }
    }
  });
  const waitLine = (match, label) => new Promise((resolve, reject) => {
    const waiter = { match, resolve, reject };
    waiters.push(waiter);
    proc.once('exit', code => {
      const idx = waiters.indexOf(waiter);
      if (idx !== -1) {
        waiters.splice(idx, 1);
        reject(new Error(`fixture kernel (${scenario}) exited with ${code} while waiting for ${label}`));
      }
    });
  });
  const ready = waitLine(line => line.startsWith('AF_READY'), 'AF_READY');
  ready.catch(() => {});
  const sendControl = async (command, expectedPrefix) => {
    const ack = waitLine(line => line.startsWith(expectedPrefix), expectedPrefix);
    proc.stdin.write(command + '\n');
    await ack;
  };
  return { proc, port, url: `http://127.0.0.1:${port}/`, home: homeDir, ready, sendControl };
}

const kernel = await startKernel(home, 'EMPTY');
const kernels = [kernel];

const profile = path.join(home, 'chrome');
const chromeArgs = [
  '--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--no-first-run',
  '--no-default-browser-check', '--disable-background-networking', '--disable-extensions', '--mute-audio',
  '--hide-scrollbars', '--enable-unsafe-swiftshader', `--window-size=${VIEW.width},${VIEW.height}`,
  '--force-device-scale-factor=1', '--lang=zh-CN',
  // As Playwright launches it on CI (chromiumSandbox defaults to false there).
  ...(process.platform === 'linux' ? ['--no-sandbox'] : []),
  'about:blank',
];

/**
 * A new tab on `kernel` with `init` run before the page's own scripts: page errors are collected, every
 * request that does not go to that kernel is failed and listed, the viewport is VIEW. Connects with the
 * fixture's session token and returns once the kernel connection is up. `world: false`: every /api/world request is
 * answered with 404, as by a kernel without the world; `world` with a `fetch`: that one answers them.
 */
async function openPage(cdp, k, init, { world = true } = {}) {
  const { targetId } = await cdp.send('Target.createTarget', { url: 'about:blank' });
  const { sessionId } = await cdp.send('Target.attachToTarget', { targetId, flatten: true });
  const page = (method, params) => cdp.send(method, params, sessionId);
  const errors = [];
  const blocked = [];
  cdp.on(msg => {
    if (msg.sessionId !== sessionId) return;
    if (msg.method === 'Runtime.exceptionThrown') errors.push(msg.params.exceptionDetails?.exception?.description ?? msg.params.exceptionDetails?.text);
    if (msg.method === 'Fetch.requestPaused') {
      const { requestId, request } = msg.params;
      if (!world && request.url.startsWith(k.url + 'api/world')) {
        void page('Fetch.fulfillRequest', { requestId, responseCode: 404, body: '' }).catch(() => {});
      } else if (world.fetch && request.url.startsWith(k.url + 'api/world')) {
        void world.fetch(request.url.slice(k.url.length - 1), { method: request.method, body: request.postData })
          .then(async r => page('Fetch.fulfillRequest', { requestId, responseCode: r.status, responseHeaders: [{ name: 'Content-Type', value: 'application/json' }], body: Buffer.from(await r.text()).toString('base64') }))
          .catch(() => {});
      } else if (request.url.startsWith(k.url)) void page('Fetch.continueRequest', { requestId }).catch(() => {});
      else {
        blocked.push(request.url);
        void page('Fetch.failRequest', { requestId, errorReason: 'BlockedByClient' }).catch(() => {});
      }
    }
  });
  await page('Runtime.enable');
  await page('Fetch.enable', { patterns: [{ urlPattern: '*' }] });
  await page('Emulation.setDeviceMetricsOverride', { ...VIEW, deviceScaleFactor: 1, mobile: false });
  await page('Page.enable');
  await page('Page.addScriptToEvaluateOnNewDocument', { source: `(${cheapPicture})(window);${init}` });
  const evaluate = async expression => {
    const r = await page('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
    if (r.exceptionDetails) throw new Error('page: ' + (r.exceptionDetails.exception?.description ?? r.exceptionDetails.text));
    return r.result.value;
  };
  await page('Page.navigate', { url: k.url });
  await waitFor('the credential form', () => evaluate(`!!document.querySelector('[aria-label="本机开发会话凭据"]')`), 30000);
  const token = readFileSync(path.join(k.home, 'fixture-session'), 'utf8');
  await evaluate(`(() => { const i = document.querySelector('[aria-label="本机开发会话凭据"]'); i.value = ${JSON.stringify(token)}; i.form.requestSubmit(); })()`);
  await waitFor('the kernel connection', () => evaluate(`!!document.querySelector('[data-kernel-status=connected]')`), 30000);
  return { page, evaluate, errors, blocked, token, targetId };
}

/** Clicks a view tab in the conversation header (it is there once the page is connected). */
async function clickTab(p, key) {
  await waitFor(`the ${key} tab`, () => p.evaluate(`(() => { const t = document.querySelector('[data-testid=view-tab-${key}]'); if (t) t.click(); return !!t; })()`), 30000);
}

/** Waits until `people` are drawn and the numbers stand still (quietFrames); they are read in the page, on every frame. */
function steady(p, people, what) {
  return scene(what, async () => {
    const start = Date.now();
    await p.evaluate(`(${watchQuiet})(window, (${quietFrames})(${JSON.stringify({ keys: STEADY_KEYS, spanMs: STEADY_MS, frames: STEADY_FRAMES })}), ${people})`);
    const last = await waitFor(what, () => p.evaluate('window.__AO_PERF_QUIET__'));
    return { ...last, seconds: Number(((Date.now() - start) / 1000).toFixed(1)) };
  });
}

/** Saves what the page shows, frosted glass and all. */
async function picture(p, file) {
  const show = on => p.evaluate(`new Promise(done => { __AO_PERF_BLUR__(${on}); requestAnimationFrame(() => requestAnimationFrame(() => done(true))); })`);
  await show(true);
  const shot = await p.page('Page.captureScreenshot', { format: 'png' });
  await show(false);
  writeFileSync(path.join(out, file), Buffer.from(shot.data, 'base64'));
}

/**
 * Page script for the baseline checks only (it changes nothing that is drawn or counted): wraps the WebGL
 * calls that make and delete shader programs and keeps, per live program of a live context, whether it is a
 * lit material (MeshStandard and the like) and whether it was compiled with the shadow map on. three keeps
 * every program variant a material has used until the material is disposed, and the first frames of a view
 * can be drawn before the shadow map is switched on: those lit programs without USE_SHADOWMAP are left over
 * from that moment and are never used again while shadows are on. Whether a material was drawn in such a
 * frame depends on timing (which models had loaded), so renderer.info's program count moves between, for
 * example, 10 and 13 for the same scene; the leftovers are subtracted before comparing (see `programCount`).
 */
const PROGRAM_PROBE = `(() => {
  const live = new Map();
  const lit = /#define SHADER_TYPE Mesh(Standard|Physical|Lambert|Phong|Toon)Material/;
  for (const C of [window.WebGL2RenderingContext, window.WebGLRenderingContext]) {
    if (!C) continue;
    const P = C.prototype, shaderSource = P.shaderSource, attachShader = P.attachShader, createProgram = P.createProgram, deleteProgram = P.deleteProgram;
    const sources = new WeakMap();
    P.shaderSource = function (shader, source) { sources.set(shader, String(source)); return shaderSource.call(this, shader, source); };
    P.createProgram = function () { const p = createProgram.call(this); if (p) live.set(p, { gl: this, lit: false, shadow: false }); return p; };
    P.attachShader = function (program, shader) {
      const e = live.get(program), s = sources.get(shader) || '';
      if (e) { e.lit = e.lit || lit.test(s); e.shadow = e.shadow || /#define USE_SHADOWMAP/.test(s); }
      return attachShader.call(this, program, shader);
    };
    P.deleteProgram = function (program) { live.delete(program); return deleteProgram.call(this, program); };
  }
  window.__AO_PERF_PROGRAMS__ = () => {
    const now = [...live.values()].filter(e => !e.gl.isContextLost());
    const shadowsOn = now.some(e => e.lit && e.shadow);
    return { live: now.length, shadowsOn, leftover: shadowsOn ? now.filter(e => e.lit && !e.shadow).length : 0 };
  };
})();`;

/** Page script: hands the page a milestone as the kernel's own event, a new one every time (each is celebrated once). */
const CELEBRATE = `(() => {
  const Native = window.WebSocket, sockets = [], ids = ${JSON.stringify(MILESTONES.filter(m => m.scope === 'company' && m.metric !== 'level').map(m => m.id))};
  window.WebSocket = class extends Native { constructor(...args) { super(...args); sockets.push(this); } };
  window.__AO_PERF_CELEBRATE__ = () => {
    const milestones = [{ id: ids.shift(), agentId: null, achievedAt: 1, backfilled: false, bonus: 0 }];
    sockets.filter(s => s.readyState === Native.OPEN).at(-1).dispatchEvent(new MessageEvent('message', { data: JSON.stringify({ type: 'WORLD_MILESTONE', milestones }) }));
  };
})();`;

const RESOURCE_KEYS = ['geometries', 'textures', 'programs'];
/** renderer.info counts of a steady frame plus the program census taken right after it. */
async function resources(p, frame) {
  const census = await p.evaluate('window.__AO_PERF_PROGRAMS__()');
  return { ...Object.fromEntries(RESOURCE_KEYS.map(k => [k, frame[k]])), glPrograms: census.live, leftoverPrograms: census.leftover, shadowsOn: census.shadowsOn };
}
/** Programs the steady scene uses: renderer.info's count without the left-over pre-shadow variants. */
const programCount = r => r.programs - r.leftoverPrograms;
/**
 * Differences from the baseline, as text; empty when every count is back where it was. Tolerance 0 for
 * geometries, textures and the programs in use; the census has to agree with renderer.info, otherwise the
 * left-overs could not be told apart and the program comparison would mean nothing.
 */
function differs(base, now) {
  const problems = ['geometries', 'textures'].filter(k => now[k] !== base[k]).map(k => `${k} ${base[k]} -> ${now[k]}`);
  if (programCount(now) !== programCount(base)) {
    problems.push(`programs in use ${programCount(base)} -> ${programCount(now)} (renderer.info ${base.programs} -> ${now.programs}, left over before shadows ${base.leftoverPrograms} -> ${now.leftoverPrograms})`);
  }
  for (const r of [base, now]) if (r.glPrograms !== r.programs) problems.push(`program census ${r.glPrograms} does not match renderer.info ${r.programs}`);
  return [...new Set(problems)];
}
const triangleCount = parts => parts.reduce((n, g) => n + (g.index?.count ?? g.getAttribute('position').count) / 3, 0);
/** The heaviest thing of every place in one version, by its key. Sunglasses are a model file and lighter than glasses. */
function heaviestLook(detail) {
  const make = {
    head: detail === 'far' ? farWearableParts : wearableParts, face: detail === 'far' ? farWearableParts : wearableParts,
    hand: detail === 'far' ? farHandParts : handParts, desk: detail === 'far' ? farOrnamentParts : ornamentParts,
  };
  const best = {};
  for (const e of Object.values(APPEARANCE_REGISTRY)) {
    if (e.kind !== 'procedural' || !make[e.place]) continue;
    const triangles = triangleCount(make[e.place](e.shape, e.color, e.accent));
    if (!best[e.place] || triangles > best[e.place].triangles) best[e.place] = { key: e.key, triangles };
  }
  return best;
}
const TEAM_IDS = demoTeam(TEAM).map(m => m.id);
const keysOf = place => Object.values(APPEARANCE_REGISTRY).filter(e => e.place === place).map(e => e.key);
/** Everybody in the same things. */
const allIn = best => TEAM_IDS.map(agentId => ({ agentId, equipment: Object.fromEntries(Object.entries(best).map(([place, { key }]) => [place, key])) }));
/** Everybody in something else, everything a different thing from last time as `turn` goes up. */
const allMixed = turn => TEAM_IDS.map((agentId, i) => ({ agentId, equipment: Object.fromEntries(['head', 'face', 'hand', 'desk', 'top', 'bottom'].map((place, p) => {
  const keys = keysOf(place);
  return [place, keys[(i + turn * (p + 1)) % keys.length]];
})) }));
/**
 * A world whose company owns every piece of furniture in the catalog (the milestones' gifts too), all of them standing in the room of `level` as
 * near to the desks as they fit (large pieces first; what does not fit in a small room stays away), so a close view of
 * the people has the furniture in it too, and whose members wear `looks`. The page's own stand-in kernel (world/fixture.ts) sells and answers; places and clothes are written into
 * its snapshot, so the scene does not depend on what a level costs. `pieces`: more copies of the small
 * ones, until that many stand; `facilities` and `pets` (item ids) are the company's too.
 */
async function furnishedWorld(level, looks, { pieces: wanted = 0, facilities, pets = [] } = {}) {
  const catalog = JSON.parse(readFileSync(path.join(root, 'packages/ui/test/fixtures/world-catalog.json'), 'utf8'));
  const world = createFixtureWorld({ agents: TEAM_IDS, catalog, milestones: true });
  world.paySalaries('run-perf', Array.from({ length: facilities ? 3000 : 1000 }, (_, i) => ({ taskId: `perf-${i}`, agentId: TEAM_IDS[0], baseTier: 3, taskTitle: 'perf', sessionId: 'perf' })));
  const pieces = catalog.items.filter(i => i.category === 'furniture');
  const buy = async (itemId, i) => {
    const r = await world.fetch('/api/world/purchases', { method: 'POST', body: JSON.stringify({ itemId, payer: { kind: 'treasury' }, requestId: `perf-buy-${String(i).padStart(3, '0')}` }) });
    if (!r.ok) throw new Error(`could not buy ${itemId}: ${await r.text()}`);
    return (await r.json()).owned.id;
  };
  for (const [i, room] of ['room.open-plan', 'room.lounge', 'room.meeting-room'].entries()) await buy(room, i);
  // A milestone's gift cannot be bought: a thousand deliveries brought all of them.
  const { inventory } = await (await world.fetch('/api/world', { method: 'GET' })).json();
  const given = itemId => {
    const owned = inventory.find(o => o.itemId === itemId && o.owner === 'treasury');
    if (!owned) throw new Error(`no milestone gave ${itemId}`);
    return owned.id;
  };
  const { plan } = createOfficePlanner(memberZoneOf)({ level, facilities }, demoTeam(TEAM), new Map());
  const blocked = blockedCells(plan);
  const placed = [];
  const desks = zoneBounds(plan, 'desks');
  const cells = [];
  for (let row = 0; row < plan.gridRows; row++) for (let col = 0; col < plan.gridCols; col++) {
    cells.push({ col, row, away: Math.hypot(plan.origin.x + (col + 0.5) * plan.cell - (desks.minX + desks.maxX) / 2, plan.origin.z + (row + 0.5) * plan.cell - (desks.minZ + desks.maxZ) / 2) });
  }
  cells.sort((a, b) => a.away - b.away);
  const area = i => (i.footprint?.w ?? 1) * (i.footprint?.d ?? 1);
  for (const [i, item] of [...pieces].sort((a, b) => area(b) - area(a) || (a.id < b.id ? -1 : 1)).entries()) {
    const ownedId = item.reward ? given(item.id) : await buy(item.id, 100 + i);
    const placement = cells.flatMap(({ col, row }) => [0, 1].map(turns => ({ ownedId, col, row, turns })))
      .find(at => !checkPlacement(plan, blocked, placed, { placement: at, footprint: item.footprint }));
    if (placement) placed.push({ placement, footprint: item.footprint, item });
  }
  // More copies of the small stackable things, heaviest models or not, until `wanted` pieces stand there.
  const more = pieces.filter(i => i.stackable && !i.reward).sort((a, b) => area(a) - area(b) || (a.id < b.id ? -1 : 1));
  for (let n = 0, missed = 0; placed.length < wanted && missed < more.length; n++) {
    const item = more[n % more.length];
    const at = cells.find(({ col, row }) => !checkPlacement(plan, blocked, placed, { placement: { ownedId: 'try', col, row, turns: 0 }, footprint: item.footprint }));
    missed = at ? 0 : missed + 1;
    if (at) placed.push({ placement: { ownedId: await buy(item.id, 400 + n), col: at.col, row: at.row, turns: 0 }, footprint: item.footprint, item });
  }
  if (placed.length < wanted) throw new Error(`only ${placed.length} pieces fit at level ${level}`);
  // Everything else the company can own at once: the facilities, and the pets asked for.
  if (facilities) for (const [i, id] of ['room.rooftop', 'room.lobby', 'room.executive', ...facilities, ...pets].entries()) await buy(id, 700 + i);
  const equipment = new Map(looks.map(l => [l.agentId, Object.fromEntries(Object.entries(l.equipment).map(([slot, assetKey]) => [slot, { ownedId: `own_${slot}`, itemId: `perf.${slot}`, assetKey }]))]));
  return {
    pieces: placed.length,
    async fetch(url, init) {
      const answer = await world.fetch(url, init);
      if (url.split('?')[0] !== '/api/world' || init.method !== 'GET') return answer;
      const snapshot = await answer.json();
      snapshot.members = snapshot.members.map(m => ({ ...m, equipment: equipment.get(m.agentId) ?? {} }));
      snapshot.layout.placements = placed.map(({ placement: p, item }) => ({ ownedId: p.ownedId, itemId: item.id, col: p.col, row: p.row, rotation: p.turns * 90 }));
      snapshot.layout.decor = Object.fromEntries(Object.entries(HEAVY_DECOR).map(([slot, assetKey]) => [slot, { ownedId: `own_${slot}`, itemId: `perf.${slot}`, assetKey }]));
      return new Response(JSON.stringify(snapshot));
    },
  };
}
const decorKeys = slot => Object.values(DECOR_REGISTRY).filter(e => e.slot === slot).map(e => e.key);
/** One picture for each surface, the lamps with the most parts, and something falling outside. */
const HEAVY_DECOR = { floor: 'decor.floor-herringbone.honey', wall: 'decor.wall-bookshelf.oak', light: 'decor.light-lantern.paper', window: 'decor.window-view.snow' };
const decorOf = turn => Object.fromEntries(['floor', 'wall', 'light', 'window'].map((slot, p) => [slot, decorKeys(slot)[(turn * (p + 1)) % decorKeys(slot).length]]));

/** The heaviest chair, screens and desk, and the heaviest pets out at once: four that walk, and all that stay in one place. */
const heaviestOf = (entries, geometryOf, n) => entries.map(e => ({ key: e.key, triangles: triangleCount([geometryOf(e)]) })).sort((a, b) => b.triangles - a.triangles).slice(0, n);
const HEAVY_GEAR = Object.fromEntries(['chair', 'monitor', 'deskset'].map(place => [place, heaviestOf(Object.values(GEAR_REGISTRY).filter(e => e.place === place), e => gearGeometry(e.shape), 1)[0]]));
const petsOf = settled => Object.values(PET_REGISTRY).filter(e => e.settled === settled);
const HEAVY_PETS = [[false, MAX_PETS], [true, petsOf(true).length]].flatMap(([settled, n]) => heaviestOf(petsOf(settled), e => petGeometry(e.kind, 'near').geometry, n));

const pick = frame => Object.fromEntries(RESOURCE_KEYS.map(k => [k, frame[k]]));

let chrome;
let cdp;
let failed = true;
try {
  await kernel.ready;
  chrome = spawn(findChrome(), chromeArgs, { stdio: 'ignore', windowsHide: true });
  const portFile = path.join(profile, 'DevToolsActivePort');
  const [devPort, devPath] = await waitFor('Chrome DevTools port', () =>
    existsSync(portFile) && readFileSync(portFile, 'utf8').trim().split('\n').length === 2 ? readFileSync(portFile, 'utf8').trim().split('\n') : null, 30000);
  cdp = new Cdp(`ws://127.0.0.1:${devPort}${devPath}`);
  await cdp.open();
  // The program census (PROGRAM_PROBE) only watches shader programs being made; nothing drawn or counted changes.
  const first = await openPage(cdp, kernel,
    `${PROGRAM_PROBE}window.__AO_OFFICE3D_TEAM__=${TEAM};window.__AO_OFFICE3D_CLOCK__=${CLOCK};window.__AO_OFFICE3D_BENCH__=true;`);
  const { errors, blocked } = first;
  await clickTab(first, '3d');

  const measured = await steady(first, TEAM, `${TEAM} people and steady numbers`);
  const seconds = measured.seconds.toFixed(1);
  await picture(first, 'office3d-20.png');

  const { frame, gpu } = measured;
  const { rows, failures } = checkBudget(measuredValues(frame, gpu), budget);

  // ── Resource baseline 1: unmount and mount the 3D view again (the stand-in team of 20, same page) ──
  const baseline = { tolerance: 0, mount: { base: await resources(first, frame), cycles: [] }, people: null };
  for (let cycle = 1; cycle <= 2; cycle++) {
    await first.evaluate('window.__AO_OFFICE3D_STATS__ = {}; true');
    await clickTab(first, 'list'); // the docked stage shows the roster: the 3D view unmounts
    const gone = await waitFor('the 3D view released and its context dropped', () => first.evaluate(
      `(() => { const s = window.__AO_OFFICE3D_STATS__ || {}; return !document.querySelector('[data-testid=office3d]') && s.afterUnmount && s.afterContextLoss
        ? { afterUnmount: s.afterUnmount, afterContextLoss: s.afterContextLoss } : null; })()`), 30000);
    await first.evaluate('window.__AO_OFFICE3D_STATS__ = {}; true');
    await clickTab(first, '3d');
    const again = await steady(first, TEAM, `${TEAM} people steady after mounting again (cycle ${cycle})`);
    const unmounted = pick(gone.afterUnmount);
    const now = await resources(first, again.frame);
    const problems = differs(baseline.mount.base, now);
    // README: the shadow map's own depth programs stay counted until the context goes; geometries and textures must not.
    if (unmounted.geometries !== 0 || unmounted.textures !== 0) {
      problems.push(`after unmount ${unmounted.geometries} geometries and ${unmounted.textures} textures are still held (expected 0)`);
    }
    baseline.mount.cycles.push({ cycle, afterUnmount: unmounted, afterContextLoss: pick(gone.afterContextLoss),
      remounted: now, frame: again.frame, settledAfterSeconds: again.seconds, problems });
    for (const p of problems) failures.push(`baseline after unmount and mount (cycle ${cycle}): ${p}`);
  }

  // ── Resource baseline 2: 20 -> 5 -> 20 people with the view mounted (CROWD kernel, real members) ──
  const crowdHome = mkdtempSync(path.join(home, 'af-browser-'));
  const crowd = await startKernel(crowdHome, 'CROWD');
  kernels.push(crowd);
  await crowd.ready;
  const second = await openPage(cdp, crowd, `${PROGRAM_PROBE}window.__AO_OFFICE3D_CLOCK__=${CLOCK};window.__AO_OFFICE3D_BENCH__=true;`);
  await clickTab(second, '3d');
  const setPeople = async n => {
    writeFileSync(path.join(crowdHome, 'crowd-size'), String(n));
    await crowd.sendControl(`CROWD ${n}`, `CROWD_SYNCED ${n}`);
    const res = await fetch(crowd.url + 'api/agents/scan', { method: 'POST', headers: { Authorization: 'Bearer ' + second.token } });
    if (!res.ok) throw new Error(`POST /api/agents/scan answered ${res.status}`);
    await res.arrayBuffer();
  };
  const crowdBase = await steady(second, 20, '20 members steady (CROWD)');
  baseline.people = { base: await resources(second, crowdBase.frame), steps: [] };
  const fewer = [];
  for (let cycle = 1; cycle <= 2; cycle++) {
    for (const n of [5, 20]) {
      await setPeople(n);
      const at = await steady(second, n, `${n} members steady (CROWD, cycle ${cycle})`);
      const now = await resources(second, at.frame);
      // 20 again: back to the first 20. 5: the same as the first time at 5.
      const problems = n === 20 ? differs(baseline.people.base, now) : fewer.length ? differs(fewer[0], now) : [];
      if (n === 5) fewer.push(now);
      baseline.people.steps.push({ cycle, people: n, counts: now, frame: at.frame, settledAfterSeconds: at.seconds, problems });
      for (const p of problems) failures.push(`baseline after 20 -> 5 -> 20 people (cycle ${cycle}, ${n} people): ${p}`);
    }
  }
  if (second.errors.length) failures.push('page errors (CROWD): ' + second.errors.join(' | '));
  if (second.blocked.length) failures.push('requests outside 127.0.0.1 (CROWD): ' + second.blocked.join(' '));

  // ── Worst cases: the heaviest outfits and decor, the same caps (EMPTY kernel without a world) ──
  const third = await openPage(cdp, kernel, `${PROGRAM_PROBE}window.__AO_OFFICE3D_TEAM__=${TEAM};window.__AO_OFFICE3D_CLOCK__=${CLOCK};window.__AO_OFFICE3D_BENCH__=true;`, { world: false });
  const worst = { heaviest: { far: heaviestLook('far'), near: heaviestLook('near') }, cases: [], changes: [] };
  /** Sets both page switches and lets the open view (if any) read them; resolves after two drawn frames. */
  const put = (looks, decor) => third.evaluate(`new Promise(done => {
    window.__AO_OFFICE3D_LOOKS__ = ${JSON.stringify(looks)}; window.__AO_OFFICE3D_DECOR__ = ${JSON.stringify(decor)};
    window.dispatchEvent(new Event(${JSON.stringify(BENCH_CHANGE_EVENT)}));
    requestAnimationFrame(() => requestAnimationFrame(() => done(true)));
  })`);
  const openLevel = async level => {
    if (await third.evaluate(`!!document.querySelector('[data-testid=office3d]')`)) {
      await clickTab(third, 'list');
      await waitFor('the 3D view to close', () => third.evaluate(`!document.querySelector('[data-testid=office3d]')`), 30000);
    }
    await third.evaluate(`window.__AO_OFFICE3D_STATS__ = {}; window.__AO_OFFICE3D_LEVEL__ = ${level}; true`);
    await clickTab(third, '3d');
  };
  /** Notes the values of one case and what is over the caps. */
  const judge = (name, values, { caps = budget, ...more } = {}) => {
    const over = checkBudget(values, caps).failures;
    worst.cases.push({ name, values, failures: over, ...more });
    for (const f of over) failures.push(`${name}: ${f}`);
  };
  const weigh = async name => {
    const at = await steady(third, TEAM, name);
    judge(name, measuredValues(at.frame, at.gpu));
  };
  /**
   * All the way in: from the usual view and from as far out as the camera goes, both also while a milestone is
   * celebrated (confetti, everybody jumps; `party`: only a page with a world is told of one), and from every place of the room (keys 1 to 8). The highest value of every count over the frames of the camera's move and over ZOOM_FRAMES frames
   * after each turn of the wheel: what is drawn is not the most at either end, since on the way the nearest people are
   * drawn in full while the room still fills the picture. The wheel goes to the canvas itself: a name tag under the
   * pointer would keep it.
   */
  const comeCloser = async (p, name, { party = false, caps } = {}) => {
    if (!(await p.evaluate('__AO_PERF_PIXELS__(false)'))) throw new Error(`${name}: no WebGL 2 canvas`);
    const seen = await scene(name, () => p.evaluate(`(async () => {
      const view = document.querySelector('[data-testid=office3d]'), canvas = view.querySelector('canvas'), r = canvas.getBoundingClientRect(), seen = [];
      const frames = async (where, tick, n) => {
        for (let i = 0; i < n; i++) {
          await new Promise(done => requestAnimationFrame(() => done()));
          const s = window.__AO_OFFICE3D_STATS__;
          seen.push({ where, tick, frame: s.frame, gpu: s.gpuBytesEstimate });
        }
      };
      const tiles = [...view.querySelectorAll('[data-testid^=office3d-zone-]')].filter(b => b.getAttribute('aria-disabled') !== 'true');
      const wheel = deltaY => canvas.dispatchEvent(new WheelEvent('wheel', { deltaY, clientX: r.x + r.width / 2, clientY: r.y + r.height / 2, bubbles: true, cancelable: true }));
      const move = async (where, ms) => { for (const end = performance.now() + ms; performance.now() < end;) await frames(where, 0, 1); };
      const celebrating = () => !!document.querySelector('[data-celebrating]');
      const all = [['room'], ['far out', true], ...(${party} ? [['room, celebrating', false, true], ['far out, celebrating', true, true]] : []), ...tiles.map(b => [b.textContent, false, false, b])];
      for (const [where, far, party, tile] of all) {
        if (tile) tile.click();
        else view.querySelector('[data-testid=office3d-reset-view]').click();
        await move(where, 1100);
        if (far) for (let i = 0; i < 20; i++) { wheel(240); await frames(where, 0, 1); }
        if (party) {
          window.__AO_PERF_CELEBRATE__();
          for (let i = 0; i < 60 && !celebrating(); i++) await frames(where, 0, 1);
          if (!celebrating()) throw new Error('no celebration: ' + where);
        }
        for (let tick = 0; tick <= (far ? ${FAR_TICKS} : ${ZOOM_TICKS}); tick++) {
          if (tick) wheel(-120);
          await frames(where, tick, ${ZOOM_FRAMES});
        }
        if (party) while (celebrating()) await frames(where, 'last', 1);
      }
      return seen;
    })()`));
    await p.evaluate('__AO_PERF_PIXELS__(true)');
    const most = {};
    const at = {};
    for (const f of seen) {
      if (f.frame.people !== TEAM) throw new Error(`${name}: ${f.frame.people} people`);
      for (const [k, v] of Object.entries(measuredValues(f.frame, f.gpu))) if (!(v <= most[k])) [most[k], at[k]] = [v, `${f.where} ${f.tick}`];
    }
    judge(name, most, { caps, frames: seen.length, at });
  };
  const heavy = allIn(worst.heaviest.far);
  for (const level of [0, 3, 5, 6]) {
    await put(null, null);
    await openLevel(level);
    await weigh(`L${level} as built`);
    await put(heavy, null);
    await weigh(`L${level} full dress`);
    await put(allMixed(0), null);
    await weigh(`L${level} everybody different`);
    await put(null, HEAVY_DECOR);
    await weigh(`L${level} decor`);
    await put(allMixed(0), HEAVY_DECOR);
    await weigh(`L${level} everybody different and decor`);
    await put(heavy, HEAVY_DECOR);
    await weigh(`L${level} full dress and decor`);
    if (level !== 0 && level !== 6) continue;
    // Close by: the full versions of the nearest people and things.
    await put(allIn(worst.heaviest.near), HEAVY_DECOR);
    await steady(third, TEAM, `L${level} before coming closer`);
    await comeCloser(third, `L${level} full dress and decor, coming closer`);
    await picture(third, `office3d-worst-L${level}-close.png`);
  }

  // ── The same with every piece of furniture in the catalog standing in the room (a world of its own) ──
  for (const level of [0, 3, 5, 6]) {
    const furnished = await furnishedWorld(level, allIn(worst.heaviest.near));
    const p = await openPage(cdp, kernel, `${CELEBRATE}${PROGRAM_PROBE}window.__AO_OFFICE3D_TEAM__=${TEAM};window.__AO_OFFICE3D_CLOCK__=${CLOCK};window.__AO_OFFICE3D_BENCH__=true;window.__AO_OFFICE3D_LEVEL__=${level};`, { world: furnished });
    await clickTab(p, '3d');
    const name = `L${level} ${furnished.pieces} pieces, full dress and decor`;
    const at = await steady(p, TEAM, name);
    judge(name, measuredValues(at.frame, at.gpu));
    await picture(p, `office3d-worst-L${level}-furnished.png`);
    await comeCloser(p, `${name}, coming closer`, { party: true });
    await picture(p, `office3d-worst-L${level}-furnished-close.png`);
    // One person clicked: their ring is drawn on top of all that, and must not need a program of its own.
    await p.evaluate(`(() => {
      document.querySelector('[data-testid=office3d-reset-view]').click();
      document.querySelector('[data-testid=desk-tag][data-member=${TEAM_IDS[0]}]').click();
    })()`);
    await waitFor('the card of the person clicked', () => p.evaluate(`!!document.querySelector('[data-testid=office3d-card]') && !!document.querySelector('[data-testid=desk-tag][data-member=${TEAM_IDS[0]}][data-selected]')`), 30000);
    const one = await steady(p, TEAM, `${name}, one person selected`);
    judge(`${name}, one person selected`, measuredValues(one.frame, one.gpu));
    await picture(p, `office3d-worst-L${level}-furnished-selected.png`);
    if (p.errors.length) failures.push(`page errors (L${level} furnished): ` + p.errors.join(' | '));
    if (p.blocked.length) failures.push(`requests outside 127.0.0.1 (L${level} furnished): ` + p.blocked.join(' '));
    await cdp.send('Target.closeTarget', { targetId: p.targetId });
  }

  // ── The office at its fullest: level 6, every facility and three of them in use, 80 pieces of furniture,
  // everybody's own desk and as many pets as can be out ──
  {
    const caps = { ...budget, limits: { ...budget.limits, mainTriangles: budget.crowded.mainTriangles } };
    const crowded = await furnishedWorld(6, allIn({ ...worst.heaviest.near, ...HEAVY_GEAR }), {
      pieces: 80, facilities: new Set(FACILITY_IDS), pets: HEAVY_PETS.map(p => p.key.replace(/\.default$/, '')),
    });
    const p = await openPage(cdp, kernel, `${CELEBRATE}${PROGRAM_PROBE}window.__AO_OFFICE3D_TEAM__=${TEAM};window.__AO_OFFICE3D_CLOCK__=${CLOCK};window.__AO_OFFICE3D_BENCH__=true;`
      + `window.__AO_OFFICE3D_LEVEL__=6;window.__AO_OFFICE3D_FACILITIES__=true;window.__AO_OFFICE3D_IDLE_CLOCK__=${CROWDED_AT};`, { world: crowded });
    await clickTab(p, '3d');
    const name = `L6 at its fullest, ${crowded.pieces} pieces, ${HEAVY_PETS.length} pets, everybody's own desk`;
    const at = await steady(p, TEAM, name);
    const petsShown = await p.evaluate(`document.querySelectorAll('[data-testid=office3d-pet-key]').length`);
    if (petsShown !== HEAVY_PETS.length) failures.push(`${name}: ${petsShown} pets in the picture, expected ${HEAVY_PETS.length}`);
    judge(name, measuredValues(at.frame, at.gpu), { caps });
    await picture(p, 'office3d-worst-L6-fullest.png');
    await comeCloser(p, `${name}, coming closer`, { party: true, caps });
    await picture(p, 'office3d-worst-L6-fullest-close.png');
    if (p.errors.length) failures.push('page errors (fullest): ' + p.errors.join(' | '));
    if (p.blocked.length) failures.push('requests outside 127.0.0.1 (fullest): ' + p.blocked.join(' '));
    await cdp.send('Target.closeTarget', { targetId: p.targetId });
  }

  // ── Resource baseline 3: 30 new outfits for everybody, 30 new decors, then back to the first ──
  await put(allMixed(0), HEAVY_DECOR);
  await openLevel(0);
  for (const [what, change] of [['outfits', turn => put(allMixed(turn), HEAVY_DECOR)], ['decors', turn => put(allMixed(0), decorOf(turn))]]) {
    const before = await resources(third, (await steady(third, TEAM, `steady before changing ${what}`)).frame);
    const bytes = (await third.evaluate('window.__AO_OFFICE3D_STATS__.gpuBytesEstimate.textures'));
    await scene(`30 ${what}`, async () => { for (let turn = 1; turn <= 30; turn++) await change(turn); });
    await put(allMixed(0), HEAVY_DECOR);
    const after = await resources(third, (await steady(third, TEAM, `steady after 30 ${what}`)).frame);
    const bytesAfter = (await third.evaluate('window.__AO_OFFICE3D_STATS__.gpuBytesEstimate.textures'));
    const problems = differs(before, after);
    if (bytes !== bytesAfter) problems.push(`texture bytes ${bytes} -> ${bytesAfter}`);
    worst.changes.push({ what, before, after, problems });
    for (const p of problems) failures.push(`baseline after 30 ${what}: ${p}`);
  }
  if (third.errors.length) failures.push('page errors (worst cases): ' + third.errors.join(' | '));
  if (third.blocked.length) failures.push('requests outside 127.0.0.1 (worst cases): ' + third.blocked.join(' '));

  if (errors.length) failures.push('page errors: ' + errors.join(' | '));
  if (blocked.length) failures.push('requests outside 127.0.0.1: ' + blocked.join(' '));
  const report = { team: TEAM, clock: CLOCK, viewport: VIEW, renderer: frame.renderer, settledAfterSeconds: Number(seconds), frame, gpuBytesEstimate: gpu, rows, baseline, worst, failures };
  writeFileSync(path.join(out, 'office3d-perf.json'), JSON.stringify(report, null, 2) + '\n');

  const pad = (v, n) => String(v).padStart(n);
  console.log(`office3d perf: ${TEAM} people, ${VIEW.width}x${VIEW.height}, renderer ${frame.renderer || '(unknown)'}, steady after ${seconds} s`);
  console.log(`  all passes: ${frame.calls} draw calls, ${frame.triangles} triangles (shadow pass ${frame.shadowTriangles}), points ${frame.points}, lines ${frame.lines}`);
  console.log(`  GPU estimate: geometries ${gpu.geometries} B, textures ${gpu.textures} B, shadow maps ${gpu.renderTargets} B, total ${gpu.total} B`);
  console.log(`  ${'key'.padEnd(14)}${pad('actual', 10)}${pad('limit', 10)}${pad('target', 10)}`);
  for (const r of rows) console.log(`  ${r.key.padEnd(14)}${pad(r.actual, 10)}${pad(r.limit ?? '-', 10)}${pad(r.target ?? '-', 10)}${r.over ? '  OVER' : ''}`);
  const fmt = c => `geometries ${c.geometries}, textures ${c.textures}, programs ${c.programs}`
    + (c.leftoverPrograms === undefined ? '' : ` (in use ${programCount(c)}, left over before shadows ${c.leftoverPrograms})`);
  console.log(`  resource baseline (tolerance 0), first steady view: ${fmt(baseline.mount.base)}`);
  for (const c of baseline.mount.cycles) {
    console.log(`    unmount ${c.cycle}: after unmount ${fmt(c.afterUnmount)}; mounted again: ${fmt(c.remounted)}${c.problems.length ? '  DIFFERS' : ''}`);
  }
  console.log(`  resource baseline (tolerance 0), 20 members (CROWD): ${fmt(baseline.people.base)}`);
  for (const s of baseline.people.steps) {
    console.log(`    cycle ${s.cycle}, ${String(s.people).padStart(2)} people: ${fmt(s.counts)}${s.problems.length ? '  DIFFERS' : ''}`);
  }
  console.log(`  worst cases (main draw calls, main triangles, geometries, textures, programs, texture bytes)`);
  for (const c of worst.cases) {
    const v = c.values;
    console.log(`    ${c.name.padEnd(56)}${pad(v.mainCalls, 5)}${pad(v.mainTriangles, 8)}${pad(v.geometries, 5)}${pad(v.textures, 4)}${pad(v.programs, 4)}${pad(v.textureBytes, 10)}${c.at ? '  most triangles: ' + c.at.mainTriangles : ''}${c.failures.length ? '  OVER' : ''}`);
  }
  for (const c of worst.changes) console.log(`  resource baseline (tolerance 0), 30 ${c.what}: ${fmt(c.before)}; after: ${fmt(c.after)}${c.problems.length ? '  DIFFERS' : ''}`);
  if (failures.length) {
    console.error('office3d perf: FAIL\n  ' + failures.join('\n  '));
  } else {
    console.log('office3d perf: PASS');
    failed = false;
  }
} finally {
  // Ask Chrome to close and give it time to leave the profile before killing it.
  if (cdp) await Promise.race([cdp.send('Browser.close').catch(() => {}), sleep(5000)]);
  cdp?.close();
  if (chrome && !(await exited(chrome, 10000))) chrome.kill();
  for (const k of kernels) if (k.proc.exitCode === null) k.proc.kill('SIGTERM');
  await Promise.all([chrome, ...kernels.map(k => k.proc)].map(p => exited(p, 30000)));
  // The fixtures' homes and Chrome's profile are scratch; only the report and the screenshot stay.
  await removeScratch(home);
}
process.exitCode = failed ? 1 : 0;
