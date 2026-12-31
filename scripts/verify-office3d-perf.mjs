// Counts what the 3D office draws for 20 people and fails when a number goes above its cap in
// scripts/office3d-budget.json. Real headless Chrome, production UI build, isolated fixture kernel
// (scripts/delivery-fixture.mts, scenario EMPTY); no model calls, no request leaves 127.0.0.1.
//
//   node scripts/verify-office3d-perf.mjs <output folder>
//
// Needs `pnpm --filter "@agent-office/ui..." build` first. Chrome is taken from $CHROME; only on CI ($CI is set) else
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
// out, from a kernel world (layout.placements, layout.decor), on levels 0, 3, 5 and 6, and once more with a position's badge on every chest. Then closer, where the full versions
// of people and things are drawn: from the usual view and from as far out as it goes, (with the furniture) also while a milestone is celebrated, and at every
// place of the room, all the way in: the highest count of all frames on the way. After dressing everybody anew 30 times, and redecorating 30 times, the
// counts must be exactly those of before. A third page is told that the kernel has no world (404), so the page
// switches __AO_OFFICE3D_LOOKS__ and __AO_OFFICE3D_DECOR__ decide; BENCH_CHANGE_EVENT makes the view read them again.
// Last on each furnished page one person is clicked (the ring on the floor, the card) and the counts are read again.
// The numbers go to office3d-perf.json under "worst".
//
// Then, in the two largest offices with furniture and badges, every small thing that can hang on people at once: a drop
// of sweat on six and a folder with two (`small` in the report: there in every frame, and all of them drawn in one).
//
// Then the same two once more with the shop's 「看看摆哪」 on top of all that: the heaviest piece that can still be bought
// stands where it would be put, with its brackets and its arrow (`looking` in the report: in every frame; and held against the
// same picture without it, by the triangles that look at the camera and by the pixels where the piece is).
//
// And the same two with 「布置办公室」 open instead and one of the pieces selected (`arranging` in the report: in every frame).
//
// Then the office at its fullest (住满了): the largest one with 80 pieces standing, everybody in full dress with the
// heaviest desk equipment and a badge, the heaviest pets that can be out at once, every facility and snow outside, seen from
// everywhere like the other worst cases. Its own cap on triangles (`crowded` in the budget file); every other cap is
// the one of the other scenes.
//
// And with that office left open: from noon to night and back, down to the simplest picture and up to the best again, then
// twenty times round all of it. In every one of those states the counts are under the same caps and no shader program of
// another state is still held; back at noon in the best picture they are exactly those of before. (`worst.switching`)
//
// Last an office nobody touches, not in benchmark mode: at the low rate of logic/framePace.ts its pictures and draw calls
// are counted and held against `idle` in the budget file (twelve people with pets and rain, and the fullest office), then
// the page says it is hidden and nothing may be drawn. (`alone` in the report, with the time of the main thread to read.)
//
// Coming closer takes thousands of frames, and CI's software renderer needs over 100 ms for one with all its pixels.
// So the name tags' frosted glass is off, and while coming closer no pixels are filled; every frame is still drawn
// and counted (office3d-perf-lib.mjs, cheapPicture). Pictures are taken with both on. Every scene prints when it
// starts and how long it took, so a slow or cancelled run shows where the time went.
//
// Pass or fail is decided at the very end from the report alone (office3d-perf-lib.mjs, judgeReport): every number in it
// against the caps or its baseline, and its scenes against the fixed list SCENES there, so a scene left out fails too.
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { createServer } from 'node:net';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { APPEARANCE_REGISTRY } from '../packages/ui/src/office3d/logic/appearance.ts';
import { FACILITY_IDS } from '../packages/ui/src/office3d/logic/facilities.ts';
import { MAX_SWEATING } from '../packages/ui/src/office3d/logic/gestureCues.ts';
import { MAX_HANDOFFS } from '../packages/ui/src/office3d/logic/handoff.ts';
import { DECOR_REGISTRY } from '../packages/ui/src/office3d/logic/decor.ts';
import { BENCH_CHANGE_EVENT, demoTeam } from '../packages/ui/src/office3d/logic/demoTeam.ts';
import { GEAR_REGISTRY } from '../packages/ui/src/office3d/logic/gear.ts';
import { MAX_PETS, PET_REGISTRY } from '../packages/ui/src/office3d/logic/pets.ts';
import { checkBudget, measuredValues } from '../packages/ui/src/office3d/logic/frameStats.ts';
import { blockedCells, checkPlacement } from '../packages/ui/src/office3d/logic/furnitureGrid.ts';
import { memberZoneOf } from '../packages/ui/src/office3d/logic/members.ts';
import { createOfficePlanner, zoneBounds } from '../packages/ui/src/office3d/logic/officePlan.ts';
import { MARKER_MODELS, isMadeModel } from '../packages/ui/src/office3d/logic/furniture.ts';
import { CABINET_MODEL, ON_CABINET, furnitureModelOf } from '../packages/ui/src/office3d/logic/catalogArt.ts';
import { bakeModel, bakedBatch, IDENTITY, placeMatrix } from '../packages/ui/src/office3d/scene/instancing.ts';
import { selectionMarks } from '../packages/ui/src/office3d/logic/arrangePick.ts';
import { companyFurniture, gridPieces } from '../packages/ui/src/office3d/logic/companyFurniture.ts';
import { placeFinder } from '../packages/ui/src/office3d/logic/placePreview.ts';
import { mergePieces, quarterBatch, squareOf } from '../packages/ui/src/office3d/scene/placedFurniture.ts';
import { leanGeometry } from '../packages/ui/src/office3d/scene/leanMesh.ts';
import { madeGeometry, madeScene } from '../packages/ui/src/office3d/scene/madeFurniture.ts';
import { handParts, ornamentParts, wearableParts } from '../packages/ui/src/office3d/scene/accessoryShapes.ts';
import { DEFAULT_DIR } from '../packages/ui/src/office3d/logic/cameraControl.ts';
import { FRAME_MS, PATHS, covered, facing, stepClock } from './office3d-perf-lib.mjs';
import { gearGeometry } from '../packages/ui/src/office3d/scene/gearShapes.ts';
import { petGeometry } from '../packages/ui/src/office3d/scene/petShapes.ts';
import { BADGE_SHAPES, badgeLook } from '../packages/ui/src/org/badgeShapes.ts';
import { createFixtureOrgSnapshot } from '../packages/ui/src/org/fixture.ts';
import { farHandParts, farOrnamentParts, farWearableParts } from '../packages/ui/src/office3d/scene/farShapes.ts';
import { hoodieShell } from '../packages/ui/src/office3d/scene/hoodie.ts';
import { createFixtureWorld } from '../packages/ui/src/world/fixture.ts';
import { decodePng } from './thumbs/png.mjs';
import { ARRANGING, LOOKING, RESOURCE_KEYS, SMALL_THINGS, STEADY_RULE, SWITCH_ROUNDS, cheapPicture, countPictures, judgeReport, programCount, quietFrames, reportScenes, sceneTimes, watchAlone, watchPictureCalls, watchQuiet } from './office3d-perf-lib.mjs';

const root = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const requireFromUi = createRequire(path.join(root, 'packages', 'ui', 'package.json'));
const { MILESTONES } = await import(pathToFileURL(requireFromUi.resolve('@agent-office/shared/world')).href);
const THREE = await import(pathToFileURL(path.join(path.dirname(requireFromUi.resolve('three')), 'three.module.js')).href);
const { GLTFLoader } = await import(pathToFileURL(requireFromUi.resolve('three/examples/jsm/loaders/GLTFLoader.js')).href);
const { mergeGeometries } = await import(pathToFileURL(requireFromUi.resolve('three/examples/jsm/utils/BufferGeometryUtils.js')).href);
const TEAM = 20;
/** Noon: daylight, evening lamps off, so the lights (and the programs they compile) are the same on every run. */
const CLOCK = 720;
const VIEW = { width: 1440, height: 900 };
/** A moment of the idle schedule at which three people use facilities (logic/routine.ts); in benchmark mode it stands still. */
const CROWDED_AT = 241290000;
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
  // Somebody's own machine: the browser installed there is theirs, and is started only when they say so.
  if (!process.env.CI) throw new Error('set CHROME to the browser to use; only on CI the installed one is looked for');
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

/** Known before anything is started. */
const browser = findChrome();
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
 * answered with 404, as by a kernel without the world; `world` with a `fetch`: that one answers them. `org`: what GET /api/org answers.
 */
async function openPage(cdp, k, init, { world = true, org = null } = {}) {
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
      } else if (org && request.method === 'GET' && request.url === k.url + 'api/org') {
        void page('Fetch.fulfillRequest', { requestId, responseCode: 200, responseHeaders: [{ name: 'Content-Type', value: 'application/json' }], body: Buffer.from(JSON.stringify(org)).toString('base64') }).catch(() => {});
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
    await p.evaluate(`(${watchQuiet})(window, (${quietFrames})(${JSON.stringify(STEADY_RULE)}), ${people})`);
    const last = await waitFor(what, () => p.evaluate('window.__AO_PERF_QUIET__'));
    return { ...last, seconds: Number(((Date.now() - start) / 1000).toFixed(1)) };
  });
}

/** Resolves when the camera has arrived there: the view says so when a move has ended (scene/CameraRig.tsx). What is measured or pressed before that finds it on its way, or not yet gone. */
function cameraAt(p, zone) {
  return waitFor(`the camera at ${zone}`, () => p.evaluate(`document.querySelector('[data-testid=office3d]').dataset.cameraZone === '${zone}'`), 30000);
}

/** Saves what the page shows, frosted glass and all; the bytes of the PNG. */
async function picture(p, file) {
  const show = on => p.evaluate(`new Promise(done => { __AO_PERF_BLUR__(${on}); requestAnimationFrame(() => requestAnimationFrame(() => done(true))); })`);
  await show(true);
  const shot = await p.page('Page.captureScreenshot', { format: 'png' });
  await show(false);
  const png = Buffer.from(shot.data, 'base64');
  writeFileSync(path.join(out, file), png);
  return png;
}

/**
 * Page script for the baseline checks only (it changes nothing that is drawn or counted): wraps the WebGL
 * calls that make and delete shader programs and keeps, per live program of a live context, whether it is a
 * lit material (MeshStandard and the like) and whether it was compiled with the shadow map on. three keeps
 * every program variant a material has used until the material is disposed, and the first frames of a view
 * can be drawn before the shadow map is switched on: those lit programs without USE_SHADOWMAP are left over
 * from that moment and are never used again while shadows are on. Whether a material was drawn in such a
 * frame depends on timing (which models had loaded), so renderer.info's program count moves between, for
 * example, 10 and 13 for the same scene; the leftovers are subtracted before comparing (`programCount` in the lib).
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

/** renderer.info counts of a steady frame plus the program census taken right after it. */
async function resources(p, frame) {
  const census = await p.evaluate('window.__AO_PERF_PROGRAMS__()');
  return { ...Object.fromEntries(RESOURCE_KEYS.map(k => [k, frame[k]])), glPrograms: census.live, leftoverPrograms: census.leftover, shadowsOn: census.shadowsOn };
}
const triangleCount = parts => parts.reduce((n, g) => n + (g.index?.count ?? g.getAttribute('position').count) / 3, 0);
/** The heaviest thing of every place in one version, by its key. Sunglasses are a model file and lighter than glasses. Of the tops only a hoodie has a shape of its own. */
function heaviestLook(detail) {
  const make = {
    head: detail === 'far' ? farWearableParts : wearableParts, face: detail === 'far' ? farWearableParts : wearableParts,
    hand: detail === 'far' ? farHandParts : handParts, desk: detail === 'far' ? farOrnamentParts : ornamentParts,
  };
  const best = { top: { key: 'top.hoodie.blue', triangles: triangleCount(hoodieShell(detail).map(p => p.geometry)) } };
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
  // Collected over a whole year: the seasonal pieces stand there too, whatever the date of this run.
  for (const item of catalog.items) delete item.availability;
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
  // At its fullest the office has every kind of piece, those of a time of the year too: no other scene has them beside all the rest.
  const absent = wanted ? pieces.filter(i => !placed.some(p => p.item.id === i.id)).map(i => i.id) : [];
  if (absent.length) throw new Error(`the fullest office is without ${absent.join(', ')}`);
  // Everything else the company can own at once: the facilities, and the pets asked for.
  if (facilities) for (const [i, id] of ['room.rooftop', 'room.lobby', 'room.executive', ...facilities, ...pets].entries()) await buy(id, 700 + i);
  const equipment = new Map(looks.map(l => [l.agentId, Object.fromEntries(Object.entries(l.equipment).map(([slot, assetKey]) => [slot, { ownedId: `own_${slot}`, itemId: `perf.${slot}`, assetKey }]))]));
  return {
    pieces: placed.length,
    /** Where 「看看摆哪」 shows `itemId` in this room, with its marks, and what stands there: the view's own reckoning (hooks/usePlacePreview.ts). */
    async placeOf(itemId) {
      const { inventory: owned } = await (await world.fetch('/api/world', { method: 'GET' })).json();
      const rows = companyFurniture(owned, catalog, placed.map(p => p.placement), plan);
      return { shown: placeFinder(rows, plan)(catalog.items.find(i => i.id === itemId)).pieces, standing: gridPieces(rows, plan, Date.now()) };
    },
    /** Where 「布置办公室」 puts the brackets and arrow of `ownedId` in this room (logic/arrangePick.ts). */
    async marksOf(ownedId) {
      const { inventory: owned } = await (await world.fetch('/api/world', { method: 'GET' })).json();
      const rows = companyFurniture(owned, catalog, placed.map(p => p.placement), plan);
      return selectionMarks(rows.find(r => r.ownedId === ownedId), plan, Date.now());
    },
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
/** As many as can sweat do, and as many as can bring a folder set out (page switches of logic/gestureCues.ts and logic/handoff.ts); other people each time. */
const EVERY_SMALL_THING = `window.__AO_OFFICE3D_IDLE_CLOCK__=${CROWDED_AT};
  window.__AO_OFFICE3D_CUES__=${JSON.stringify(TEAM_IDS.slice(0, MAX_SWEATING).map(id => ({ id, cue: 'sweat', afterMs: 0 })))};
  window.__AO_OFFICE3D_EPISODES__=${JSON.stringify(Array.from({ length: MAX_HANDOFFS }, (_, i) => ({ kind: 'handoff', id: TEAM_IDS[MAX_SWEATING + i], to: TEAM_IDS[i], afterMs: 0 })))};`;
/** A model of furniture as one geometry, as the view makes it (scene/modelCache.ts, scene/InstancedFurniture.tsx). */
async function furnitureGeometry(model) {
  let scene;
  if (isMadeModel(model)) scene = madeScene(model);
  else {
    const file = readFileSync(path.join(root, 'packages', 'ui', 'public', model));
    ({ scene } = await new GLTFLoader().parseAsync(file.buffer.slice(file.byteOffset, file.byteOffset + file.byteLength), ''));
  }
  const box = new THREE.Box3().setFromObject(scene);
  const middle = box.getCenter(new THREE.Vector3());
  return leanGeometry(bakeModel(scene, new THREE.Vector3(-middle.x, -box.min.y, -middle.z)), model);
}
/**
 * The heaviest piece the shop can show in its place when the company has every kind already: one that can be bought
 * again, with the cabinet it brings. `near`: its triangles as drawn close by, its brackets and its arrow included.
 */
const sumOfTriangles = async models => {
  const all = await Promise.all(models.map(furnitureGeometry));
  return all.reduce((n, g) => n + Math.min(g.index?.count ?? g.getAttribute('position').count, g.drawRange.count) / 3, 0);
};
/** The four brackets and the arrow of a place. */
const marksTriangles = () => sumOfTriangles([...Array(4).fill(MARKER_MODELS.corner), MARKER_MODELS.arrow]);
/** Triangles of `marks` that `SelectionMarks` (scene/ArrangePicker.tsx) actually sends from `eye` after facing.ts cuts away back faces. */
function marksSent(marks, eye) {
  const shapes = new Map(Object.values(MARKER_MODELS).map(m => {
    const lean = leanGeometry(madeGeometry(m), m);
    if (lean.index && lean.drawRange.count < lean.index.count) lean.setIndex([...lean.index.array.slice(0, lean.drawRange.count)]);
    lean.setDrawRange(0, Infinity);
    return [m, lean];
  }));
  const parts = marks.map(m => shapes.get(m.model).clone().applyMatrix4(placeMatrix(m.at.x, m.at.y, m.at.z, (m.at.rotationY * Math.PI) / 180, m.scale)));
  const merged = mergeGeometries(parts, false);
  for (const g of [...parts, ...shapes.values()]) g.dispose();
  const batch = bakedBatch(merged, 1, false);
  batch.setMatrices(IDENTITY);
  const camera = new THREE.PerspectiveCamera();
  camera.position.set(...eye);
  camera.updateMatrixWorld(true);
  const [mesh] = batch.meshes;
  mesh.onBeforeRender(null, null, camera);
  const count = mesh.geometry.drawRange.count / 3;
  batch.dispose();
  return count;
}
async function heaviestToLookAt() {
  const { items } = JSON.parse(readFileSync(path.join(root, 'packages/ui/test/fixtures/world-catalog.json'), 'utf8'));
  let best = null;
  for (const item of items) {
    const model = item.category === 'furniture' && item.stackable && !item.reward ? furnitureModelOf(item.assetKey) : null;
    if (!model) continue;
    const near = await sumOfTriangles(ON_CABINET.has(model) ? [model, CABINET_MODEL] : [model]);
    if (!best || near > best.near) best = { id: item.id, name: item.name, near };
  }
  return { ...best, near: best.near + await marksTriangles() };
}
/**
 * What a picture has of a piece shown in its place (`placeOf` of its room), reckoned from the models and from where
 * the camera stands: how many triangles of it and its marks look at the camera (`faces`), how many more are sent because
 * the list is cut at its ends only (`left`: all that is sent of these squares of the floor with it, less all that is sent
 * without it and `faces`), and the pixels where the piece is and none of its marks. `at`: `eye` and the canvas on the page.
 */
async function inThePicture({ shown, standing }, at) {
  const squares = new Set(shown.map(p => squareOf(p.at)));
  const there = standing.filter(p => squares.has(squareOf(p.at)));
  const models = [...new Set([...there, ...shown].map(p => p.model))];
  const baked = new Map(await Promise.all(models.map(async m => [m, await furnitureGeometry(m)])));
  const pointsOf = pieces => mergePieces(pieces, baked).flatMap(g => {
    const corners = g.getAttribute('position');
    return g.userData.far.index.flatMap(c => [corners.getX(c), corners.getY(c), corners.getZ(c)]);
  });
  const camera = new THREE.PerspectiveCamera();
  camera.position.set(...at.eye);
  camera.updateMatrixWorld(true);
  const sent = pieces => mergePieces(pieces, baked).reduce((n, g) => {
    const batch = quarterBatch(g);
    batch.setMatrices([new THREE.Matrix4()]);
    const [mesh] = batch.meshes;
    mesh.onBeforeRender(null, null, camera);
    return n + mesh.geometry.drawRange.count / 3;
  }, 0);
  const faces = facing(pointsOf(shown), at.eye);
  const marks = new Set(Object.values(MARKER_MODELS));
  const view = { ...at, from: DEFAULT_DIR, fovDeg: 30, page: VIEW.width };
  const over = covered(pointsOf(shown.filter(p => marks.has(p.model))), view);
  const pixels = [...covered(pointsOf(shown.filter(p => !marks.has(p.model))), view)].filter(i => !over.has(i));
  return { faces, left: sent([...there, ...shown]) - sent(there) - faces, pixels };
}
/** Opens the shop at one piece; resolves when it can be looked at in its place. */
async function openShopAt(p, { id, name }) {
  const there = selector => p.evaluate(`!!document.querySelector(${JSON.stringify(selector)})`);
  const press = selector => p.evaluate(`document.querySelector(${JSON.stringify(selector)}).click()`);
  await press('[data-testid=office3d-shop-btn]');
  await waitFor('the shop', () => there('[data-testid=shop-tab-furniture]'), 30000);
  await press('[data-testid=shop-tab-furniture]');
  await p.evaluate(`(() => {
    const field = document.querySelector('[data-testid=shop-search]');
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(field, ${JSON.stringify(name)});
    field.dispatchEvent(new Event('input', { bubbles: true }));
  })()`);
  await waitFor(`「看看摆哪」 of ${id}`, () => there(`[data-testid=shop-item][data-item-id="${id}"] [data-testid=shop-try]:not([aria-disabled])`), 30000);
}
/** Presses 「看看摆哪」 on it, or 「不看了」 when it is there; resolves when it stands in the picture, or is gone. */
async function tryOut(p, { id }, shown) {
  await p.evaluate(`document.querySelector('[data-testid=shop-item][data-item-id="${id}"] [data-testid=shop-try]').click()`);
  await waitFor(`${id} ${shown ? 'in its place' : 'gone'}`, () => p.evaluate(`document.querySelector('[data-testid=office3d]').dataset.placing === ${shown ? JSON.stringify(id) : 'undefined'}`), 30000);
}
/** Presses 「回默认视角」; resolves when the camera is there. */
async function goHome(p) {
  await p.evaluate(`document.querySelector('[data-testid=office3d-reset-view]').click()`);
  await cameraAt(p, 'home');
}
/**
 * Shows it in its place, seen from the usual view. The camera sets out for the piece a moment after it is there: pressed
 * before it has arrived, 「回默认视角」 may be overtaken and the camera stay at the piece. From home, so that `free` can
 * only mean the piece.
 */
async function lookAt(p, item) {
  await goHome(p);
  await tryOut(p, item, true);
  await cameraAt(p, 'free');
  await goHome(p);
}
/** Where the camera stands, what the view says of it, and where on the page its canvas is. */
function cameraOf(p) {
  return p.evaluate(`(() => {
    const view = document.querySelector('[data-testid=office3d]'), { left, top, width, height } = view.querySelector('canvas').getBoundingClientRect();
    return { eye: window.__AO_OFFICE3D_STATS__.eye, zone: view.dataset.cameraZone, left, top, width, height };
  })()`);
}

/** The one piece that is selected in 「布置办公室」, as its row says. */
const SELECTED_PIECE = `(rows => (rows.length === 1 ? rows[0].dataset.ownedId : ''))(document.querySelectorAll('[data-testid=office3d-arrange-piece][data-active]'))`;
/** Opens 「布置办公室」 and waits for the placed pieces list to appear. */
const FIRST_PLACED_PIECE = `document.querySelector('[data-testid=office3d-arrange-piece][data-state=placed] .o3d-grid-item__pick')`;
async function openArrange(p) {
  await p.evaluate(`document.querySelector('[data-testid=office3d-arrange-btn]').click()`);
  await waitFor('the pieces in 「布置办公室」', () => p.evaluate(`!!${FIRST_PLACED_PIECE}`), 30000);
}
/** Selects the first piece that stands in an already-open 「布置办公室」 panel; resolves to its id. */
async function selectPiece(p) {
  await p.evaluate(`${FIRST_PLACED_PIECE}.click()`);
  await waitFor('one piece selected', () => p.evaluate(`!!${SELECTED_PIECE}`), 30000);
  return p.evaluate(SELECTED_PIECE);
}

/** Everybody has the position whose badge takes the most pieces (scene/chestBadge.ts); `badgeTriangles`: what one of them takes from afar, the card and the shape's bars. */
function everybodyPlaced() {
  const org = createFixtureOrgSnapshot();
  const bars = p => BADGE_SHAPES[badgeLook(p.badgeShape).shape].bars.length;
  const p = org.positions.reduce((a, b) => (bars(b) > bars(a) ? b : a));
  const placed = { ...org, members: TEAM_IDS.map(agentId => {
    return { agentId, positionId: p.id, positionName: p.name, rank: p.rank, badge: p.badge, badgeShape: p.badgeShape, departmentId: null, departmentName: null, reportsTo: null, personalDuty: '', limits: {}, known: true, createdAt: 0, updatedAt: 0 };
  }) };
  return { org: placed, badgeTriangles: 2 * (1 + bars(p)) };
}
/** Who should wear a badge, and who does by the marks on the name tags; judgeReport compares them. */
const badgesOn = async (p, placed) => placed && { placed: placed.org.members.length, trianglesEach: placed.badgeTriangles, worn: await p.evaluate(`document.querySelectorAll('[data-testid=desk-tag] svg[data-shape]').length`) };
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
  chrome = spawn(browser, chromeArgs, { stdio: 'ignore', windowsHide: true });
  const portFile = path.join(profile, 'DevToolsActivePort');
  const [devPort, devPath] = await waitFor('Chrome DevTools port', () =>
    existsSync(portFile) && readFileSync(portFile, 'utf8').trim().split('\n').length === 2 ? readFileSync(portFile, 'utf8').trim().split('\n') : null, 30000);
  cdp = new Cdp(`ws://127.0.0.1:${devPort}${devPath}`);
  await cdp.open();
  // The program census (PROGRAM_PROBE) only watches shader programs being made; nothing drawn or counted changes.
  const first = await openPage(cdp, kernel,
    `${PROGRAM_PROBE}window.__AO_OFFICE3D_TEAM__=${TEAM};window.__AO_OFFICE3D_CLOCK__=${CLOCK};window.__AO_OFFICE3D_BENCH__=true;`);
  await clickTab(first, '3d');

  const measured = await steady(first, TEAM, `${TEAM} people and steady numbers`);
  const seconds = measured.seconds.toFixed(1);
  await picture(first, 'office3d-20.png');

  const { frame, gpu } = measured;
  const { rows } = checkBudget(measuredValues(frame, gpu), budget);
  /** What went wrong on each page itself, noted when the script is done with it. */
  const pages = [];
  const donePage = (name, p) => pages.push({ name, errors: [...p.errors], blocked: [...p.blocked] });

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
    baseline.mount.cycles.push({ cycle, afterUnmount: unmounted, afterContextLoss: pick(gone.afterContextLoss),
      remounted: now, frame: again.frame, settledAfterSeconds: again.seconds });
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
  for (let cycle = 1; cycle <= 2; cycle++) {
    for (const n of [5, 20]) {
      await setPeople(n);
      const at = await steady(second, n, `${n} members steady (CROWD, cycle ${cycle})`);
      const now = await resources(second, at.frame);
      baseline.people.steps.push({ cycle, people: n, counts: now, frame: at.frame, settledAfterSeconds: at.seconds });
    }
  }
  donePage('CROWD', second);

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
  /** Notes the values of one case; judgeReport holds them against the caps. */
  const note = (name, values, more = {}) => worst.cases.push({ name, values, ...more });
  const weigh = async name => {
    const at = await steady(third, TEAM, name);
    note(name, measuredValues(at.frame, at.gpu));
  };
  /**
   * All the way in: from the usual view and from as far out as the camera goes, both also while a milestone is
   * celebrated (confetti, everybody jumps; `party`: only a page with a world is told of one), and from every place of the room (keys 1 to 8). The highest value of every count over the frames of the camera's move and over ZOOM_FRAMES frames
   * after each turn of the wheel: what is drawn is not the most at either end, since on the way the nearest people are
   * drawn in full while the room still fills the picture. The wheel goes to the canvas itself: a name tag under the
   * pointer would keep it.
   */
  const comeCloser = async (p, name, { party = false, placed = null, small = false, looking = null, arranging = null } = {}) => {
    if (!(await p.evaluate('__AO_PERF_PIXELS__(false)'))) throw new Error(`${name}: no WebGL 2 canvas`);
    const { seen, places } = await scene(name, () => p.evaluate(`(async () => {
      const view = document.querySelector('[data-testid=office3d]'), canvas = view.querySelector('canvas'), r = canvas.getBoundingClientRect(), seen = [], places = [];
      const frames = async (where, tick, n) => {
        for (let i = 0; i < n; i++) {
          await new Promise(done => requestAnimationFrame(() => done()));
          const s = window.__AO_OFFICE3D_STATS__;
          seen.push({ where, tick, frame: s.frame, gpu: s.gpuBytesEstimate, placing: view.dataset.placing, selected: ${SELECTED_PIECE} });
        }
      };
      const tiles = [...view.querySelectorAll('[data-testid^=office3d-zone-]')].filter(b => b.getAttribute('aria-disabled') !== 'true');
      const wheel = deltaY => canvas.dispatchEvent(new WheelEvent('wheel', { deltaY, clientX: r.x + r.width / 2, clientY: r.y + r.height / 2, bubbles: true, cancelable: true }));
      // Every frame of the camera's move, and on until it is there: the wheel would stop it where it is.
      const move = async (where, zone, ms) => {
        for (const start = performance.now(); performance.now() < start + ms || view.dataset.cameraZone !== zone;) {
          if (performance.now() > start + 30000) throw new Error('the camera did not arrive at ' + zone + ' but is at ' + view.dataset.cameraZone);
          await frames(where, 0, 1);
        }
      };
      const celebrating = () => !!document.querySelector('[data-celebrating]');
      const all = [['room'], ['far out', true], ...(${party} ? [['room, celebrating', false, true], ['far out, celebrating', true, true]] : []), ...tiles.map(b => [b.textContent, false, false, b])];
      for (const [where, far, party, tile] of all) {
        if (tile) tile.click();
        else view.querySelector('[data-testid=office3d-reset-view]').click();
        await move(where, tile ? tile.dataset.testid.replace('office3d-zone-', '') : 'home', 1100);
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
        places.push(tile ? tile.dataset.testid.replace('office3d-', '') : where);
        if (party) while (celebrating()) await frames(where, 'last', 1);
      }
      return { seen, places };
    })()`));
    await p.evaluate('__AO_PERF_PIXELS__(true)');
    const most = {};
    const at = {};
    const things = seen.map(f => f.frame.small);
    for (const f of seen) {
      if (f.frame.people !== TEAM) throw new Error(`${name}: ${f.frame.people} people`);
      for (const [k, v] of Object.entries(measuredValues(f.frame, f.gpu))) if (!(v <= most[k])) [most[k], at[k]] = [v, `${f.where} ${f.tick}`];
    }
    note(name, most, { frames: seen.length, at, places, badges: await badgesOn(p, placed),
      ...(small ? { small: { drops: Math.min(...things.map(t => t.drops)), folders: Math.min(...things.map(t => t.folders)), drawn: Math.max(...things.map(t => t.drawn)) } } : {}),
      ...(looking ? { looking: { ...looking, frames: seen.filter(f => f.placing === looking.id).length } } : {}),
      ...(arranging ? { arranging: { ...arranging, frames: seen.filter(f => f.selected === arranging.id).length } } : {}) });
  };
  /**
   * Goes `ways` (of PATHS) on a page that has stepClock, at every length of a frame, and notes every single frame of them.
   * `item`: the id of the pet that is gone to see, or of the piece that stands there tried out.
   */
  const everyFrameOf = async (p, ways, item) => {
    if (!(await p.evaluate('__AO_PERF_PIXELS__(false)'))) throw new Error('every frame: no WebGL 2 canvas');
    worst.paths ??= [];
    for (const { path: way, ms } of ways) await scene(`every frame, ${way}`, async () => {
      const seen = await p.evaluate(`(async () => {
        const way = ${JSON.stringify(way)}, ms = ${ms};
        const find = id => document.querySelector('[data-testid=' + id + ']'), view = find('office3d'), canvas = view.querySelector('canvas'), r = canvas.getBoundingClientRect();
        const frames = async (n, each = () => {}) => { for (let i = 0; i < n; i++) { await new Promise(done => requestAnimationFrame(() => done())); each(i); } };
        const mouse = (kind, type, x, y, more) => canvas.dispatchEvent(new kind(type, { clientX: r.x + r.width / 2 + x, clientY: r.y + r.height / 2 + y, bubbles: true, cancelable: true, ...more }));
        const wheel = turns => { for (let i = 0; i < turns; i++) mouse(WheelEvent, 'wheel', 0, 0, { deltaY: -120 }); };
        const pointer = (type, x, y) => mouse(PointerEvent, type, x, y, { pointerId: 1, pointerType: 'mouse', button: type === 'pointermove' ? -1 : 0, buttons: type === 'pointerup' ? 0 : 1 });
        // The pointer is made up here, and the browser captures only real ones.
        canvas.setPointerCapture = canvas.releasePointerCapture = () => {};
        const home = () => find('office3d-reset-view').click();
        // As long as a move takes, and on until it is there: what is pressed next must not meet the camera on its way.
        const until = async (what, there, n = 0) => { for (let i = 0; i < n || !there(); i++) { if (i > 600) throw new Error('not there: ' + what); await frames(1); } };
        const arrive = zone => until('the camera at ' + zone, () => view.dataset.cameraZone === zone, 8);
        const quality = level => { window.__AO_OFFICE3D_QUALITY__ = level; window.dispatchEvent(new Event(${JSON.stringify(BENCH_CHANGE_EVENT)})); };
        const closeTo = async place => {
          if (place === 'room') home(); else find('office3d-' + place).click();
          await arrive(place === 'room' ? 'home' : place.replace('zone-', ''));
          wheel(${ZOOM_TICKS});
        };
        const see = () => document.querySelector('[data-testid=shop-item][data-item-id="${item}"] [data-testid=shop-see]');
        const out = [];
        for (const frameMs of ${JSON.stringify(FRAME_MS)}) {
          const seen = [];
          let go = home, each = () => {};
          __AO_PERF_STEP__(250);
          if (way === 'to see a pet') {
            await closeTo('zone-desks');
            if (!find('shop-panel')) find('office3d-shop-btn').click();
            for (let i = 0; i < 60 && !see(); i++) { await frames(1); find('shop-tab-pet')?.click(); }
            go = () => see().click();
          } else if (way.endsWith('to zone-desks')) {
            if (way.startsWith('closer')) { home(); await arrive('home'); } else await closeTo('zone-board');
            go = () => find('office3d-zone-desks').click();
            // Just before it is there, on with the wheel as far as it goes, in every frame, so the camera never stands still in between.
            let left = ${ZOOM_TICKS};
            each = i => {
              if (i * frameMs < 700) return;
              const now = Math.min(left, Math.ceil(${ZOOM_TICKS} * frameMs / 1000));
              wheel(now);
              left -= now;
            };
          } else if (way.startsWith('dragged round')) {
            home();
            await arrive('home');
            if (way.endsWith('closer')) wheel(12);
            go = () => pointer('pointerdown', 0, 0);
            each = i => {
              const at = Math.min(1, (i + 1) * frameMs / ms) * 2 * Math.PI;
              pointer(at < 2 * Math.PI ? 'pointermove' : 'pointerup', 600 * Math.sin(at), 120 * Math.sin(2 * at));
            };
          } else if (way.endsWith('another quality')) {
            await closeTo('zone-desks');
            go = () => { home(); quality(3); };
            each = i => { if (i === Math.floor(ms / 2 / frameMs)) quality(0); };
          } else if (way === 'home from the piece tried out') {
            // The same button takes the piece away again; putting it up is what brings the camera there.
            const put = () => document.querySelector('[data-testid=shop-item][data-item-id="${item}"] [data-testid=shop-try]').click();
            home();
            await arrive('home');
            put();
            await until('the piece gone', () => !view.dataset.placing);
            put();
            await arrive('free');
          } else await closeTo(way.replace('home from ', '').replace(/,.*/, ''));
          if (way.includes('tried out') && view.dataset.placing !== ${JSON.stringify(item)}) throw new Error('the piece is not in its place');
          await frames(6);
          const slow = way.endsWith('a slow start');
          if (slow) go();
          else __AO_PERF_STEP__(frameMs);
          await frames(1);
          if (slow) __AO_PERF_STEP__(frameMs);
          else go();
          // Three more: what is read is the frame before, and the first of a way may be drawn before it sets out.
          await frames(Math.ceil(ms / frameMs) + 3, i => {
            const s = window.__AO_OFFICE3D_STATS__;
            seen.push({ now: performance.now(), eye: s.eye, frame: s.frame, gpu: s.gpuBytesEstimate });
            each(i);
          });
          out.push({ frameMs, seen });
        }
        __AO_PERF_STEP__(0);
        return out;
      })()`);
      for (const { frameMs, seen: all } of seen) {
        const frames = all.map(({ now, eye, frame, gpu }) => ({ now, eye, frame: frame.frame, people: frame.people, shadowTriangles: frame.shadowTriangles, shadowMapSize: frame.shadowMapSize, ...measuredValues(frame, gpu) }));
        if (frames.some(f => f.people !== TEAM)) throw new Error(`every frame, ${way}: not everybody is there`);
        const values = Object.fromEntries(Object.keys(budget.limits).map(k => [k, Math.max(...frames.map(f => f[k]))]));
        worst.paths.push({ path: way, frameMs, values, frames });
      }
    });
    await p.evaluate('__AO_PERF_PIXELS__(true)');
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
    // Everybody in the wheelchair with the most parts, in hoodies, and nothing else: an aid is part of the body, so no draw call more.
    const wheels = TEAM_IDS.map(agentId => ({ agentId, aid: 'wheelchair-power', equipment: { top: 'top.hoodie.blue' } }));
    await put(wheels, null);
    await openLevel(level); // back to the usual view
    await weigh(`L${level} everybody in a wheelchair`);
    await comeCloser(third, `L${level} everybody in a wheelchair, coming closer`);
    await picture(third, `office3d-worst-L${level}-wheelchairs.png`);
  }

  /**
   * The picture with the piece that is shown in its place, and the same without it; the piece stands there again afterwards.
   * One step to the side first (Shift + →): the usual view makes room beside the panel only while a piece is shown, so it
   * would be another one without it, but a camera the user has moved stays where it is. The pictures are of the canvas
   * alone: the panel is shorter without the piece, and its shadow falls on the room.
   */
  const withAndWithout = async (p, name, item, place, file) => {
    await p.evaluate(`document.querySelector('[data-testid=office3d]').dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', shiftKey: true, bubbles: true, cancelable: true }))`);
    await cameraAt(p, 'free');
    await p.evaluate(`(() => {
      const bare = window.__AO_PERF_BARE__ = new CSSStyleSheet();
      bare.replaceSync('* { visibility: hidden !important; } [data-testid=office3d] canvas { visibility: visible !important; }');
      document.adoptedStyleSheets = [...document.adoptedStyleSheets, bare];
    })()`);
    const look = async what => {
      const { frame } = await steady(p, TEAM, `${name}: ${what} it, from beside`);
      return { frame, camera: await cameraOf(p), ...decodePng(await picture(p, `${file}-${what}.png`)) };
    };
    const is = await look('with');
    await tryOut(p, item, false);
    const was = await look('without');
    await p.evaluate('document.adoptedStyleSheets = document.adoptedStyleSheets.filter(s => s !== window.__AO_PERF_BARE__)');
    await lookAt(p, item);
    const { faces, left, pixels } = await inThePicture(place, is.camera);
    const seen = {
      moved: Math.hypot(...is.camera.eye.map((v, i) => v - was.camera.eye[i])), added: is.frame.mainTriangles - was.frame.mainTriangles, faces, left,
      pixels: pixels.length, changed: pixels.filter(i => [0, 1, 2].some(c => is.rgba[i * 4 + c] !== was.rgba[i * 4 + c])).length,
    };
    console.log(`office3d perf: ${name}: ${JSON.stringify(seen)}`);
    return seen;
  };

  // ── The same with every piece of furniture in the catalog standing in the room (a world of its own) ──
  const furnishedCase = async (level, { placed = null, more = '', shot = 'furnished', small = false, looking = null, select = false } = {}) => {
    const furnished = await furnishedWorld(level, allIn(worst.heaviest.near));
    const p = await openPage(cdp, kernel, `${looking ? `(${stepClock})(window);` : ''}${CELEBRATE}${PROGRAM_PROBE}window.__AO_OFFICE3D_TEAM__=${TEAM};window.__AO_OFFICE3D_CLOCK__=${CLOCK};window.__AO_OFFICE3D_BENCH__=true;window.__AO_OFFICE3D_LEVEL__=${level};${small ? EVERY_SMALL_THING : ''}`, { world: furnished, org: placed?.org });
    await clickTab(p, '3d');
    const name = `L${level} ${furnished.pieces} pieces, full dress and decor${more}`;
    if (small) await waitFor('everybody who sweats or carries', () => p.evaluate(`(s => !!s && s.drops === ${MAX_SWEATING} && s.folders === ${MAX_HANDOFFS})(window.__AO_OFFICE3D_STATS__?.frame?.small)`), 30000);
    let before = null;
    let arranging = null;
    if (select) {
      await openArrange(p);
      before = await steady(p, TEAM, `${name}: the room before`);
    }
    if (looking) {
      await openShopAt(p, looking);
      await lookAt(p, looking);
    }
    if (select) arranging = { id: await selectPiece(p) };
    const at = await steady(p, TEAM, name);
    const cam = await cameraOf(p);
    const { zone } = cam;
    if (arranging) arranging.marks = marksSent(await furnished.marksOf(arranging.id), cam.eye);
    note(name, measuredValues(at.frame, at.gpu), { badges: await badgesOn(p, placed),
      ...(small ? { small: at.frame.small } : {}),
      ...(looking ? { looking: { ...looking, zone, ...await withAndWithout(p, name, looking, await furnished.placeOf(looking.id), `office3d-worst-L${level}-${shot}`) } } : {}),
      ...(arranging ? { arranging: { ...arranging, added: at.frame.mainTriangles - before.frame.mainTriangles } } : {}) });
    await picture(p, `office3d-worst-L${level}-${shot}.png`);
    await comeCloser(p, `${name}, coming closer`, { party: true, placed, small, looking, arranging });
    await picture(p, `office3d-worst-L${level}-${shot}-close.png`);
    if (small) {
      if (looking && level === 6) await everyFrameOf(p, PATHS.filter(w => w.tried), looking.id);
      donePage(`L${level} ${shot}`, p);
      await cdp.send('Target.closeTarget', { targetId: p.targetId });
      return;
    }
    // One person clicked: their ring is drawn on top of all that, and must not need a program of its own. The usual view is
    // asked for after them: the camera is with whoever asked last, and close to one person not all the others are in the picture.
    await p.evaluate(`(() => {
      document.querySelector('[data-testid=desk-tag][data-member=${TEAM_IDS[0]}]').click();
      document.querySelector('[data-testid=office3d-reset-view]').click();
    })()`);
    await cameraAt(p, 'home');
    await waitFor('the card of the person clicked', () => p.evaluate(`!!document.querySelector('[data-testid=office3d-card]') && !!document.querySelector('[data-testid=desk-tag][data-member=${TEAM_IDS[0]}][data-selected]')`), 30000);
    const one = await steady(p, TEAM, `${name}, one person selected`);
    note(`${name}, one person selected`, measuredValues(one.frame, one.gpu), { badges: await badgesOn(p, placed) });
    await picture(p, `office3d-worst-L${level}-${shot}-selected.png`);
    donePage(`L${level} ${shot}`, p);
    await cdp.send('Target.closeTarget', { targetId: p.targetId });
  };
  for (const level of [0, 3, 5, 6]) await furnishedCase(level);
  // ── And with a badge on every chest, each of the most pieces ──
  for (const level of [0, 3, 5, 6]) await furnishedCase(level, { placed: everybodyPlaced(), more: ', all with badges', shot: 'badges' });
  // ── And in the two largest with every small thing that can hang on people at once: a drop of sweat on as many as can
  // have one, and every folder that can be on its way. The office's clock stands still, so they are there in every frame ──
  for (const level of [5, 6]) await furnishedCase(level, { placed: everybodyPlaced(), more: `, all with badges${SMALL_THINGS}`, shot: 'small things', small: true });
  // ── And the same with the shop open and its heaviest piece looked at where it would stand ──
  const toLookAt = await heaviestToLookAt();
  for (const level of [5, 6]) await furnishedCase(level, { placed: everybodyPlaced(), more: `, all with badges${SMALL_THINGS}${LOOKING}`, shot: 'looking', small: true, looking: toLookAt });
  // ── And the same with 「布置办公室」 open and one of the pieces selected ──
  for (const level of [5, 6]) await furnishedCase(level, { placed: everybodyPlaced(), more: `, all with badges${SMALL_THINGS}${ARRANGING}`, shot: 'arranging', small: true, select: true });

  // ── The office at its fullest: level 6, every facility and three of them in use, 80 pieces of furniture,
  // everybody's own desk, as many pets as can be out and a badge on every chest ──
  // By its name judgeReport gives it the triangles of `crowded` in the budget file; everything else is under the usual caps.
  {
    const placed = everybodyPlaced();
    const crowded = await furnishedWorld(6, allIn({ ...worst.heaviest.near, ...HEAVY_GEAR }), {
      pieces: 80, facilities: new Set(FACILITY_IDS), pets: HEAVY_PETS.map(p => p.key.replace(/\.default$/, '')),
    });
    const p = await openPage(cdp, kernel, `${CELEBRATE}${PROGRAM_PROBE}window.__AO_OFFICE3D_TEAM__=${TEAM};window.__AO_OFFICE3D_CLOCK__=${CLOCK};window.__AO_OFFICE3D_BENCH__=true;`
      + `window.__AO_OFFICE3D_LEVEL__=6;window.__AO_OFFICE3D_FACILITIES__=true;window.__AO_OFFICE3D_IDLE_CLOCK__=${CROWDED_AT};`, { world: crowded, org: placed.org });
    await clickTab(p, '3d');
    const at = await steady(p, TEAM, 'L6 at its fullest');
    // Named by the pets in the picture: with one missing it is another scene than the one in the list.
    const petsShown = await p.evaluate(`document.querySelectorAll('[data-testid=office3d-pet-key]').length`);
    const name = `L6 at its fullest, ${crowded.pieces} pieces, ${petsShown} pets, everybody's own desk`;
    note(name, measuredValues(at.frame, at.gpu), { badges: await badgesOn(p, placed) });
    await picture(p, 'office3d-worst-L6-fullest.png');
    await comeCloser(p, `${name}, coming closer`, { party: true, placed });
    await picture(p, 'office3d-worst-L6-fullest-close.png');
    donePage('fullest', p);
    await cdp.send('Target.closeTarget', { targetId: p.targetId });
  }

  // ── The same office left open while the day goes by and the picture gets simpler and better again ──
  {
    const crowded = await furnishedWorld(6, allIn({ ...worst.heaviest.near, ...HEAVY_GEAR }), {
      pieces: 80, facilities: new Set(FACILITY_IDS), pets: HEAVY_PETS.map(p => p.key.replace(/\.default$/, '')),
    });
    const p = await openPage(cdp, kernel, `${PROGRAM_PROBE}window.__AO_OFFICE3D_TEAM__=${TEAM};window.__AO_OFFICE3D_CLOCK__=${CLOCK};window.__AO_OFFICE3D_QUALITY__=0;window.__AO_OFFICE3D_BENCH__=true;`
      + `window.__AO_OFFICE3D_LEVEL__=6;window.__AO_OFFICE3D_FACILITIES__=true;window.__AO_OFFICE3D_IDLE_CLOCK__=${CROWDED_AT};`, { world: crowded, org: everybodyPlaced().org });
    await clickTab(p, '3d');
    await steady(p, TEAM, 'the office that stays open');
    /** Another time of day or another picture for the open view; resolves after two drawn frames. */
    const turn = ({ clock = CLOCK, quality = 0 }) => p.evaluate(`new Promise(done => {
      window.__AO_OFFICE3D_CLOCK__ = ${clock}; window.__AO_OFFICE3D_QUALITY__ = ${quality};
      window.dispatchEvent(new Event(${JSON.stringify(BENCH_CHANGE_EVENT)}));
      requestAnimationFrame(() => requestAnimationFrame(() => done(true)));
    })`);
    const NIGHT = { clock: 1380 }, SIMPLEST = { quality: 3 }, FIRST = {};
    worst.switching = [];
    const look = async (state, to) => {
      await turn(to);
      const at = await steady(p, TEAM, `switching: ${state}`);
      worst.switching.push({ state, values: measuredValues(at.frame, at.gpu), counts: await resources(p, at.frame) });
    };
    await look('noon', FIRST);
    await look('night', NIGHT);
    await picture(p, 'office3d-switched-night.png');
    await look('noon again', FIRST);
    await look('simplest picture', SIMPLEST);
    await look('best picture again', FIRST);
    await scene(`${SWITCH_ROUNDS} times round`, async () => { for (let i = 0; i < SWITCH_ROUNDS; i++) for (const to of [NIGHT, FIRST, SIMPLEST, FIRST]) await turn(to); });
    await look(`after ${SWITCH_ROUNDS} times round`, FIRST);
    donePage('switching', p);
    await cdp.send('Target.closeTarget', { targetId: p.targetId });
  }

  // ── Every single frame on the way from one view to another ──
  // The largest office with every piece of furniture, badges and a pet, seen on the ways of PATHS in office3d-perf-lib.mjs
  // (`worst.paths` in the report). Here the script says how long a frame takes (stepClock), 16 to 250 ms, so a fast machine
  // draws the very frames of a slow one: which people and things are drawn in full has to fit the camera of the same
  // frame, not of the one before.
  {
    const pet = heaviestOf(petsOf(true), e => petGeometry(e.kind, 'near').geometry, 1)[0].key.replace(/\.default$/, '');
    const placed = everybodyPlaced();
    const furnished = await furnishedWorld(6, allIn(worst.heaviest.near), { facilities: new Set(['facility.pet-corner']), pets: [pet] });
    const p = await openPage(cdp, kernel, `(${stepClock})(window);${PROGRAM_PROBE}window.__AO_OFFICE3D_TEAM__=${TEAM};window.__AO_OFFICE3D_CLOCK__=${CLOCK};window.__AO_OFFICE3D_QUALITY__=0;window.__AO_OFFICE3D_BENCH__=true;`
      + `window.__AO_OFFICE3D_LEVEL__=6;${EVERY_SMALL_THING}`, { world: furnished, org: placed.org });
    await clickTab(p, '3d');
    await steady(p, TEAM, 'every frame: before');
    await picture(p, 'office3d-every-frame.png');
    await everyFrameOf(p, PATHS.filter(w => !w.tried), pet);
    donePage('every frame', p);
    await cdp.send('Target.closeTarget', { targetId: p.targetId });
  }

  // ── Resource baseline 3: 30 new outfits for everybody, 30 new decors, then back to the first ──
  await put(allMixed(0), HEAVY_DECOR);
  await openLevel(0);
  for (const [what, change] of [['outfits', turn => put(allMixed(turn), HEAVY_DECOR)], ['decors', turn => put(allMixed(0), decorOf(turn))]]) {
    const held = async when => ({
      ...await resources(third, (await steady(third, TEAM, when)).frame),
      textureBytes: await third.evaluate('window.__AO_OFFICE3D_STATS__.gpuBytesEstimate.textures'),
    });
    const before = await held(`steady before changing ${what}`);
    let turns = 0;
    await scene(`30 ${what}`, async () => { while (turns < 30) await change(++turns); });
    await put(allMixed(0), HEAVY_DECOR);
    const after = await held(`steady after 30 ${what}`);
    worst.changes.push({ what, turns, before, after });
  }
  // ── Left alone: what the office costs while it is only open ──
  // Twelve people, three pets and rain, and the office at its fullest, both at the low rate whatever a picture costs here
  // (__AO_OFFICE3D_QUIET__): their pictures and draw calls are the same on every machine, only fewer on a slow one. Then
  // twelve people again as the machine would have it: without a graphics card the office has to come to rest.
  const alone = { people: 12, renderer: frame.renderer, seen: null, hidden: null, fullest: null, fullestSmall: null, fullestSmallLooking: null, machine: null, mainThreadShare: null };
  {
    const PETS_AND_RAIN = `window.__AO_OFFICE3D_TEAM__=${alone.people};window.__AO_OFFICE3D_PETS__=['orange-cat','corgi','shiba'];window.__AO_OFFICE3D_DECOR__={window:'decor.window-view.rain'};`;
    const open = async (name, init, more) => {
      const p = await openPage(cdp, kernel, `(${countPictures})(window);window.__AO_OFFICE3D_CLOCK__=${CLOCK};${init}`, more);
      await clickTab(p, '3d');
      const watch = (modes, ms, never = []) => p.evaluate(`(${watchAlone})(window, ${JSON.stringify(modes)}, ${ms}, ${JSON.stringify(never)})`);
      const close = async () => {
        donePage(name, p);
        await cdp.send('Target.closeTarget', { targetId: p.targetId });
      };
      return { p, watch, close };
    };
    const FORCED = 'window.__AO_OFFICE3D_QUIET__=true;';
    {
      const { p, watch, close } = await open('left alone', FORCED + PETS_AND_RAIN, { world: false });
      await p.page('Performance.enable');
      const busy = async () => Object.fromEntries((await p.page('Performance.getMetrics')).metrics.map(m => [m.name, m.value]));
      await scene('left alone, until the low rate', () => watch(['quiet'], 500, ['rest']));
      const before = await busy();
      alone.seen = await scene('left alone', () => watch(['quiet'], 10000, ['rest']));
      const after = await busy();
      alone.mainThreadShare = Number(((after.TaskDuration - before.TaskDuration) / (after.Timestamp - before.Timestamp)).toFixed(3));
      await picture(p, 'office3d-left-alone.png');
      await p.evaluate(`Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'hidden' }); document.dispatchEvent(new Event('visibilitychange')); true`);
      alone.hidden = await scene('left alone, hidden', () => watch(['hidden'], 3000));
      await close();
    }
    {
      const crowded = await furnishedWorld(6, allIn({ ...worst.heaviest.near, ...HEAVY_GEAR }), {
        pieces: 80, facilities: new Set(FACILITY_IDS), pets: HEAVY_PETS.map(p => p.key.replace(/\.default$/, '')),
      });
      const { watch, close } = await open('left alone at its fullest', `${FORCED}window.__AO_OFFICE3D_TEAM__=${TEAM};window.__AO_OFFICE3D_LEVEL__=6;window.__AO_OFFICE3D_FACILITIES__=true;window.__AO_OFFICE3D_IDLE_CLOCK__=${CROWDED_AT};`,
        { world: crowded, org: everybodyPlaced().org });
      alone.fullest = await scene('left alone at its fullest', () => watch(['quiet'], 10000, ['rest']));
      await close();
    }
    {
      const crowded = await furnishedWorld(6, allIn({ ...worst.heaviest.near, ...HEAVY_GEAR }), {
        pieces: 80, facilities: new Set(FACILITY_IDS), pets: HEAVY_PETS.map(p => p.key.replace(/\.default$/, '')),
      });
      const { p, close } = await open('left alone at its fullest, with every small thing', `${FORCED}window.__AO_OFFICE3D_TEAM__=${TEAM};window.__AO_OFFICE3D_LEVEL__=6;window.__AO_OFFICE3D_FACILITIES__=true;${EVERY_SMALL_THING}`,
        { world: crowded, org: everybodyPlaced().org });
      alone.fullestSmall = await scene('left alone at its fullest, with every small thing', () => p.evaluate(`(${watchPictureCalls})(window, 10000)`));
      await close();
    }
    {
      const crowded = await furnishedWorld(6, allIn({ ...worst.heaviest.near, ...HEAVY_GEAR }), {
        pieces: 80, facilities: new Set(FACILITY_IDS), pets: HEAVY_PETS.map(p => p.key.replace(/\.default$/, '')),
      });
      const cellName = `left alone at its fullest, with every small thing${LOOKING}`;
      const { p, close } = await open(cellName, `${FORCED}${CELEBRATE}window.__AO_OFFICE3D_TEAM__=${TEAM};window.__AO_OFFICE3D_LEVEL__=6;window.__AO_OFFICE3D_FACILITIES__=true;${EVERY_SMALL_THING}`,
        { world: crowded, org: everybodyPlaced().org });
      await waitFor('the shop button', () => p.evaluate('!!document.querySelector("[data-testid=office3d-shop-btn]")'), 30000);
      await openShopAt(p, toLookAt);
      await lookAt(p, toLookAt);
      await p.evaluate('window.__AO_PERF_CELEBRATE__()');
      alone.fullestSmallLooking = await scene(cellName, () => p.evaluate(`(${watchPictureCalls})(window, 10000)`));
      await close();
    }
    {
      const { p, watch, close } = await open('left alone on this machine', PETS_AND_RAIN, { world: false });
      await scene('left alone on this machine, until it is quiet', () => watch(['quiet', 'rest'], 500));
      alone.machine = { ...await scene('left alone on this machine', () => watch(['quiet', 'rest'], 5000)), pictureMs: await p.evaluate('window.__AO_OFFICE3D_STATS__.pictureMs ?? null') };
      await close();
    }
  }
  donePage('worst cases', third);
  donePage('stand-in team', first);

  const report = { team: TEAM, clock: CLOCK, viewport: VIEW, renderer: frame.renderer, settledAfterSeconds: Number(seconds), frame, gpuBytesEstimate: gpu, rows, baseline, worst, alone, pages };
  const failures = judgeReport(report, budget);
  writeFileSync(path.join(out, 'office3d-perf.json'), JSON.stringify({ ...report, failures }, null, 2) + '\n');

  const wrong = new Set(reportScenes(report, budget).filter(s => s.problems.length).map(s => s.name));
  const mark = (name, text) => (wrong.has(name) ? '  ' + text : '');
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
    console.log(`    unmount ${c.cycle}: after unmount ${fmt(c.afterUnmount)}; mounted again: ${fmt(c.remounted)}${mark(`baseline after unmount and mount (cycle ${c.cycle})`, 'DIFFERS')}`);
  }
  console.log(`  resource baseline (tolerance 0), 20 members (CROWD): ${fmt(baseline.people.base)}`);
  for (const s of baseline.people.steps) {
    console.log(`    cycle ${s.cycle}, ${String(s.people).padStart(2)} people: ${fmt(s.counts)}${mark(`baseline after 20 -> 5 -> 20 people (cycle ${s.cycle}, ${s.people} people)`, 'DIFFERS')}`);
  }
  console.log(`  worst cases (main draw calls, main triangles, geometries, textures, programs, texture bytes)`);
  for (const c of worst.cases) {
    const v = c.values;
    console.log(`    ${c.name.padEnd(56)}${pad(v.mainCalls, 5)}${pad(v.mainTriangles, 8)}${pad(v.geometries, 5)}${pad(v.textures, 4)}${pad(v.programs, 4)}${pad(v.textureBytes, 10)}${c.at ? '  most triangles: ' + c.at.mainTriangles : ''}${mark(c.name, 'WRONG')}`);
  }
  console.log(`  every frame (the most triangles / main draw calls on the way, by the length of a frame: ${FRAME_MS.join(', ')} ms)`);
  for (const { path: way } of PATHS) {
    const of = worst.paths.filter(w => w.path === way);
    console.log(`    ${way.padEnd(28)}${of.map(w => pad(`${w.values.mainTriangles} / ${w.values.mainCalls}`, 14)).join('')}${of.map(w => mark(`every frame, ${way}, ${w.frameMs} ms`, 'WRONG')).join('')}`);
  }
  for (const s of worst.switching) console.log(`  switching, ${s.state}: ${fmt(s.counts)}${mark(`switching: ${s.state}`, 'WRONG')}`);
  for (const c of worst.changes) console.log(`  resource baseline (tolerance 0), ${c.turns} ${c.what}: ${fmt(c.before)}; after: ${fmt(c.after)}${mark(`baseline after ${c.turns} ${c.what}`, 'DIFFERS')}`);
  const rate = ({ mode, ms, pictures, calls }) => `${mode}, ${(pictures * 1000 / ms).toFixed(2)} pictures and ${Math.round(calls * 1000 / ms)} draw calls a second, ${pictures ? (calls / pictures).toFixed(1) : 0} in a picture, over ${(ms / 1000).toFixed(1)} s`;
  const { idle } = budget;
  console.log(`  left alone (caps: ${idle.picturesPerSecond} pictures and ${idle.drawCallsPerSecond} draw calls a second, ${idle.drawCallsPerPicture} in a picture):`);
  console.log(`    ${alone.people} people, 3 pets and rain: ${rate(alone.seen)}; main thread busy ${(alone.mainThreadShare * 100).toFixed(1)} % of the time${mark('left alone', 'WRONG')}`);
  console.log(`    at its fullest: ${rate(alone.fullest)}${mark('left alone at its fullest', 'WRONG')}`);
  console.log(`    at its fullest, with every small thing: ${alone.fullestSmall.pictures} pictures, max ${alone.fullestSmall.maxCalls} draw calls in a picture, over ${(alone.fullestSmall.ms / 1000).toFixed(1)} s${mark('left alone at its fullest, with every small thing', 'WRONG')}`);
  if (alone.fullestSmallLooking) {
    console.log(`    at its fullest, with every small thing, looking where the heaviest piece would stand: ${alone.fullestSmallLooking.pictures} pictures, max ${alone.fullestSmallLooking.maxCalls} draw calls in a picture, over ${(alone.fullestSmallLooking.ms / 1000).toFixed(1)} s${mark('left alone at its fullest, with every small thing, looking where the heaviest piece would stand', 'WRONG')}`);
  }
  console.log(`    hidden: ${rate(alone.hidden)}${mark('left alone, hidden', 'WRONG')}`);
  console.log(`    on this machine: ${rate(alone.machine)}; the last picture took ${alone.machine.pictureMs ?? '?'} ms${mark('left alone on this machine', 'WRONG')}`);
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
