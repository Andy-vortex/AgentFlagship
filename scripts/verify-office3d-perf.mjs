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
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { checkBudget, measuredValues, settled } from '../packages/ui/src/office3d/logic/frameStats.ts';

const root = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const TEAM = 20;
/** Noon: daylight, evening lamps off, so the lights (and the programs they compile) are the same on every run. */
const CLOCK = 720;
const VIEW = { width: 1440, height: 900 };
const SETTLE_SAMPLES = 6;
const SAMPLE_MS = 500;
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
// The fixture insists on a home folder named af-browser-*; it splits on '/', so give it forward slashes.
const homeArg = home.split(path.sep).join('/');
const port = await freePort();
const url = `http://127.0.0.1:${port}/`;
const env = process.platform === 'win32'
  ? { SystemRoot: process.env.SystemRoot, PATH: process.env.PATH, HOME: homeArg, USERPROFILE: homeArg, TEMP: home, TMP: home, LANG: 'en_US.UTF-8', GIT_CONFIG_NOSYSTEM: '1' }
  : { HOME: home, TMPDIR: home, LANG: 'en_US.UTF-8', PATH: '/usr/bin:/bin', GIT_CONFIG_NOSYSTEM: '1' };
const kernel = spawn(process.execPath, ['--import', './packages/kernel/node_modules/tsx/dist/loader.mjs',
  'scripts/delivery-fixture.mts', String(port), 'EMPTY'], { cwd: root, env, stdio: ['ignore', 'pipe', 'inherit'], windowsHide: true });
const ready = new Promise((resolve, reject) => {
  const lines = createInterface({ input: kernel.stdout });
  lines.on('line', line => { if (line.startsWith('AF_READY')) resolve(); });
  kernel.once('exit', code => reject(new Error('fixture kernel exited with ' + code)));
});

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
let chrome;
let cdp;
let failed = true;
try {
  await ready;
  chrome = spawn(findChrome(), chromeArgs, { stdio: 'ignore', windowsHide: true });
  const portFile = path.join(profile, 'DevToolsActivePort');
  const [devPort, devPath] = await waitFor('Chrome DevTools port', () =>
    existsSync(portFile) && readFileSync(portFile, 'utf8').trim().split('\n').length === 2 ? readFileSync(portFile, 'utf8').trim().split('\n') : null, 30000);
  cdp = new Cdp(`ws://127.0.0.1:${devPort}${devPath}`);
  await cdp.open();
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
      if (request.url.startsWith(url)) void page('Fetch.continueRequest', { requestId }).catch(() => {});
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
  await page('Page.addScriptToEvaluateOnNewDocument', {
    source: `window.__AO_OFFICE3D_TEAM__=${TEAM};window.__AO_OFFICE3D_CLOCK__=${CLOCK};window.__AO_OFFICE3D_BENCH__=true;`,
  });
  const evaluate = async expression => {
    const r = await page('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
    if (r.exceptionDetails) throw new Error('page: ' + (r.exceptionDetails.exception?.description ?? r.exceptionDetails.text));
    return r.result.value;
  };

  await page('Page.navigate', { url });
  await waitFor('the credential form', () => evaluate(`!!document.querySelector('[aria-label="本机开发会话凭据"]')`), 30000);
  const token = readFileSync(path.join(home, 'fixture-session'), 'utf8');
  await evaluate(`(() => { const i = document.querySelector('[aria-label="本机开发会话凭据"]'); i.value = ${JSON.stringify(token)}; i.form.requestSubmit(); })()`);
  await waitFor('the kernel connection', () => evaluate(`!!document.querySelector('[data-kernel-status=connected]')`), 30000);
  await waitFor('the 3D tab', () => evaluate(`(() => { const t = document.querySelector('[data-testid=view-tab-3d]'); if (t) t.click(); return !!t; })()`), 30000);

  const samples = [];
  let last = null;
  const start = Date.now();
  await waitFor(`${TEAM} people and steady numbers`, async () => {
    last = await evaluate(`(() => { const s = window.__AO_OFFICE3D_STATS__ || {}; return s.frame ? { frame: s.frame, gpu: s.gpuBytesEstimate } : null; })()`);
    const frame = last && last.frame.people === TEAM ? last.frame : null;
    samples.push(frame);
    await sleep(SAMPLE_MS);
    return settled(samples, SETTLE_SAMPLES);
  });
  const seconds = ((Date.now() - start) / 1000).toFixed(1);
  const shot = await page('Page.captureScreenshot', { format: 'png' });
  writeFileSync(path.join(out, 'office3d-20.png'), Buffer.from(shot.data, 'base64'));

  const { frame, gpu } = last;
  const { rows, failures } = checkBudget(measuredValues(frame, gpu), budget);
  if (errors.length) failures.push('page errors: ' + errors.join(' | '));
  if (blocked.length) failures.push('requests outside 127.0.0.1: ' + blocked.join(' '));
  const report = { team: TEAM, clock: CLOCK, viewport: VIEW, renderer: frame.renderer, settledAfterSeconds: Number(seconds), frame, gpuBytesEstimate: gpu, rows, failures };
  writeFileSync(path.join(out, 'office3d-perf.json'), JSON.stringify(report, null, 2) + '\n');

  const pad = (v, n) => String(v).padStart(n);
  console.log(`office3d perf: ${TEAM} people, ${VIEW.width}x${VIEW.height}, renderer ${frame.renderer || '(unknown)'}, steady after ${seconds} s`);
  console.log(`  all passes: ${frame.calls} draw calls, ${frame.triangles} triangles (shadow pass ${frame.shadowTriangles}), points ${frame.points}, lines ${frame.lines}`);
  console.log(`  GPU estimate: geometries ${gpu.geometries} B, textures ${gpu.textures} B, shadow maps ${gpu.renderTargets} B, total ${gpu.total} B`);
  console.log(`  ${'key'.padEnd(14)}${pad('actual', 10)}${pad('limit', 10)}${pad('target', 10)}`);
  for (const r of rows) console.log(`  ${r.key.padEnd(14)}${pad(r.actual, 10)}${pad(r.limit ?? '-', 10)}${pad(r.target ?? '-', 10)}${r.over ? '  OVER' : ''}`);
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
  if (kernel.exitCode === null) kernel.kill('SIGTERM');
  await Promise.all([chrome, kernel].map(p => exited(p, 30000)));
  // The fixture's home and Chrome's profile are scratch; only the report and the screenshot stay.
  await removeScratch(home);
}
process.exitCode = failed ? 1 : 0;
