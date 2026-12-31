// CMD-UI-R2: a press agrees only to what the user saw at that place and went to (components/pressOrigin.ts). The two real
// panels with buttons that agree, mounted by React on the small page of fixtures/miniPage.ts, which gets a layout here:
// sets one below the other, 100 px each. Time is `clock`; nothing waits for it. In a browser: scripts/verify-consent-browser.py.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, afterEach, beforeEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { ExternalSourceInfo, WorkspaceCommandRequest } from '@agent-office/shared';
import { PageElement, PageEvent, openMiniPage, settle } from './fixtures/miniPage.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const { window, document } = openMiniPage();
const proto = PageElement.prototype;

// ---- The clock and the frames ----
let clock = 1000;
const frames: (() => void)[] = [];
performance.now = () => clock;
Object.assign(globalThis, { requestAnimationFrame: (run: () => void) => frames.push(run), cancelAnimationFrame() {} });
/** One frame is drawn, `ms` after the last one. */
function frame(ms = 16) { clock += ms; for (const run of frames.splice(0)) run(); }

// ---- The layout ----
let scrolled = 0;
/** How high the text of the commands is: a longer one begins further up, the buttons stay. */
let textHeight = 30;
/** What is further up is scrolled out. */
let top = -Infinity;
/** Something lies over these points only. */
let veil: ((x: number, y: number) => boolean) | null = null;
/** Something else on the page that lies over everything. */
let cover: PageElement | null = null;
/** Drawn smaller while the hand is on it, as index.css draws a button that is pressed. */
let pressed: PageElement | null = null;
const box = (left: number, top: number, width: number, height: number) => ({ x: left, y: top, left, top, width, height, right: left + width, bottom: top + height });
const COLUMNS: Record<string, [number, number]> = { 允许执行: [30, 66], 没看完也允许执行: [30, 66], '批准全部 2 条': [30, 66], '仍然批准全部 2 条': [30, 66], 不执行: [480, 50], 撤销: [560, 40] };
function boxOf(el: PageElement) {
  const b = flatBox(el);
  return el === pressed ? box(b.left + b.width * 0.015, b.top + b.height * 0.015, b.width * 0.97, b.height * 0.97) : b;
}
function flatBox(el: PageElement) {
  const item = el.closest('[data-focus-place]');
  if (!item) return box(0, 0, 0, 0);
  const top = 100 + 100 * document.documentElement.querySelectorAll('[data-focus-place]').indexOf(item) - scrolled;
  const column = COLUMNS[el.textContent];
  const down = textHeight - 30;
  if (el.hasAttribute('data-one-command')) {
    const all = item.querySelectorAll('[data-one-command]'), tall = textHeight / all.length;
    return box(30, top + 24 - down + tall * all.indexOf(el), 580, tall);
  }
  if (el.localName === 'pre') return box(30, top + 24 - down, 580, textHeight);
  if (el.localName === 'button' && column) return box(column[0], top + 60, column[1], 24);
  return box(20, top, 600, el.localName === 'label' ? 80 : 95);
}
proto.getBoundingClientRect = function (this: PageElement) { return boxOf(this); };
for (const [name, size] of [['offsetWidth', 'width'], ['offsetHeight', 'height']] as const) {
  Object.defineProperty(proto, name, { get(this: PageElement) { return flatBox(this)[size]; } });
}
const holds = (el: PageElement, x: number, y: number) => { const b = boxOf(el); return x >= b.left && x <= b.right && y >= b.top && y <= b.bottom; };
function at(x: number, y: number): PageElement {
  if (cover || y < top || veil?.(x, y)) return cover ?? document.body;
  const all = [...document.documentElement.querySelectorAll('button, label'), ...document.documentElement.querySelectorAll('pre'), ...document.documentElement.querySelectorAll('[data-focus-place]')];
  return all.find((el) => !el.hasAttribute('disabled') && holds(el, x, y)) ?? document.body;
}
/** The window has the focus, which the page can ask at any time. */
let focused = true;
Object.assign(window, { innerHeight: 2000 });
Object.assign(globalThis, { getComputedStyle: () => ({ overflowY: 'visible', getPropertyValue: () => '' }) });
Object.assign(document, { elementFromPoint: at, hasFocus: () => focused, visibilityState: 'visible' });

// ---- What a browser tells of the focus and of `disabled` ----
const focusQuietly = proto.focus;
proto.focus = function (this: PageElement) {
  const was = document.activeElement;
  if (this.hasAttribute('disabled') || was === this) return;
  if (was !== document.body) was.dispatchEvent(new PageEvent('focusout'));
  focusQuietly.call(this);
  this.dispatchEvent(new PageEvent('focusin'));
};
const { setAttribute } = proto;
class DisabledObserver {
  constructor(tell: (changes: object[]) => void) {
    proto.setAttribute = function (this: PageElement, name: string, value: unknown) {
      const oldValue = this.getAttribute(name);
      setAttribute.call(this, name, value);
      if (name === 'disabled') queueMicrotask(() => tell([{ target: this, oldValue }]));
    };
  }
  observe() {}
}
Object.assign(globalThis, { MutationObserver: DisabledObserver });
Object.defineProperty(proto, 'parentElement', { configurable: true, get(this: PageElement) { return this.parentNode instanceof PageElement ? this.parentNode : null; } });

const { createRoot } = await import('react-dom/client');
// In the order of main.tsx: this file hears the keys first.
const { AWAY, SEEN, agreesTo, longestWhyNot, readFirst, useGuardCooling, whyNot } = await vite.ssrLoadModule('/src/components/pressOrigin.ts');
await vite.ssrLoadModule('/src/components/heldKeys.ts');
(await vite.ssrLoadModule('/src/components/disabledFocus.ts')).followDisabledButtons();
const { WorkspaceCommandsPanel } = await vite.ssrLoadModule('/src/components/WorkspaceCommandsPanel.tsx');
const { ExternalSourcesPanel } = await vite.ssrLoadModule('/src/components/ExternalSourcesPanel.tsx');

// ---- The hand ----
type Kind = 'mouse' | 'touch' | 'pen';
const pointer = (type: string, x: number, y: number, kind: Kind, more: object = {}) =>
  at(x, y).dispatchEvent(new PageEvent(type, { pointerType: kind, clientX: x, clientY: y, screenX: x, screenY: y, buttons: 0, width: 1, height: 1, ...more }));
const move = (x: number, y: number, buttons = 0) => { pointer('pointermove', x, y, 'mouse', { buttons }); };
let downOn: PageElement | null = null;
function down(x: number, y: number, kind: Kind = 'mouse') {
  downOn = at(x, y);
  pointer('pointerdown', x, y, kind, { buttons: 1 });
  if (downOn.localName === 'button') pressed = downOn;
  if (kind === 'mouse' && downOn.localName === 'button') downOn.focus();
}
async function up(x: number, y: number, kind: Kind = 'mouse', detail = 1) {
  const from = downOn!;
  (kind === 'touch' ? from : at(x, y)).dispatchEvent(new PageEvent('pointerup', { pointerType: kind, clientX: x, clientY: y, screenX: x, screenY: y, buttons: 0, width: 1, height: 1 }));
  if (kind !== 'mouse' && from.localName === 'button' && at(x, y) === from) from.focus();
  if (at(x, y) === from && from.isConnected && !from.hasAttribute('disabled')) from.dispatchEvent(new PageEvent('click', { detail, button: 0 }));
  pressed = null;
  await settle();
}
async function press(x: number, y: number, kind: Kind = 'mouse', detail = 1) { down(x, y, kind); await up(x, y, kind, detail); }
const keyDown = (key: string, repeat = false) => document.activeElement.dispatchEvent(new PageEvent('keydown', { key, repeat }));
const keyUp = (key: string) => document.activeElement.dispatchEvent(new PageEvent('keyup', { key }));
/** Enter presses while it goes down, Space when it comes up. */
async function strike(key: string) {
  const el = document.activeElement;
  const heard = keyDown(key);
  const click = () => { if (el.localName === 'button' || el.localName === 'input') el.dispatchEvent(new PageEvent('click', { detail: 0, button: 0 })); };
  if (heard && key === 'Enter') click();
  if (keyUp(key) && heard && key === ' ' && document.activeElement === el) click();
  await settle();
}
function tabTo(el: PageElement) { keyDown('Tab'); el.focus(); keyUp('Tab'); }

// ---- The panel with sets of commands ----
const set = (id: string, over: Partial<WorkspaceCommandRequest> = {}): WorkspaceCommandRequest => ({
  id, workspaceKey: '/w', source: 'package.json', origin: 'package.json 里的 scripts', contentHash: 'h-' + id, status: 'pending', createdAt: 1,
  commands: [{ name: 'test', command: `node ${id}.js` }], ...over,
});
let rows: WorkspaceCommandRequest[] = [];
let sent: string[] = [];
let failing = false;
/** Answers that wait to be let go. */
let held: (() => void)[] | null = null;
const answered = async () => { const box_ = held; if (box_) await new Promise<void>((done) => box_.push(done)); };
const api = {
  list: async () => { await answered(); return { requests: [...rows] }; },
  decide: async (id: string, decision: string, hash: string) => {
    sent.push(`${decision} ${id} ${hash}`);
    if (failing) throw new Error('没有送到');
    rows = rows.map((r) => (r.id === id ? { ...r, status: decision === 'approve' ? 'approved' : 'refused' } : r));
  },
  revoke: async (id: string) => { sent.push(`revoke ${id}`); if (failing) throw new Error('没有送到'); rows = rows.filter((r) => r.id !== id); },
};
let unmount = async () => {};
async function show(node: React.ReactNode) {
  const container = document.createElement('div');
  document.body.appendChild(container);
  const app = createRoot(container as unknown as Element);
  app.render(node);
  await settle();
  unmount = async () => { app.unmount(); await settle(); document.body.removeChild(container); unmount = async () => {}; };
}
/** What was committed is drawn, and has been there for `ms` since. */
function seen(ms = SEEN) { frame(); frame(); clock += ms; }
async function sets(...ids: string[]) {
  rows = ids.map((id) => set(id));
  await show(React.createElement(WorkspaceCommandsPanel, { workspacePath: '/w', api }));
  seen();
}
const items = () => document.documentElement.querySelectorAll('[data-testid="workspace-command-set"]');
const item = (id: string) => items().find((el) => el.textContent.includes(`node ${id}.js`))!;
const button = (id: string, name: string) => item(id).querySelectorAll('button').find((b) => b.textContent === name)!;
const refresh = () => document.documentElement.querySelectorAll('button').find((b) => b.textContent === '刷新')!;
/** The middle of a button. */
const spot = (id: string, name = '允许执行') => { const b = boxOf(button(id, name)); return [b.left + b.width / 2, b.top + b.height / 2] as const; };
const said = () => document.documentElement.querySelectorAll('[role="alert"]').map((el) => el.textContent).join('|');
const focusOn = () => document.activeElement.getAttribute('data-testid') ?? document.activeElement.localName;
const NOTHING: string[] = [];

beforeEach(async () => {
  sent = []; failing = false; held = null; scrolled = 0; cover = null; pressed = null; textHeight = 30; top = -Infinity; veil = null; focused = true;
  // The mouse has been moved before, and is away from everything.
  move(900, 5); move(901, 5);
});
afterEach(async () => { await unmount(); if (document.activeElement !== document.body) document.activeElement.blur(); });

/** The list is read again without what `gone` names, and drawn: what stood below moves up. */
async function readAgain(change: () => void) {
  change();
  held = [];
  refresh().dispatchEvent(new PageEvent('click', { detail: 1 }));
  await settle();
  const all = held; held = null;
  for (const go of all) go();
  await settle();
}

test('a press that is meant is taken the first time: mouse, finger, pen, Enter, Space, and a screen reader', async () => {
  const ways: Record<string, () => Promise<void>> = {
    mouse: async () => { move(300, 300); move(...spot('b')); await press(...spot('b')); },
    finger: () => press(...spot('b'), 'touch'),
    pen: () => press(...spot('b'), 'pen'),
    Enter: async () => { tabTo(button('b', '允许执行')); await strike('Enter'); },
    Space: async () => { tabTo(button('b', '允许执行')); await strike(' '); },
    'screen reader': async () => { button('b', '允许执行').dispatchEvent(new PageEvent('click', { detail: 0 })); await settle(); },
  };
  for (const [name, go] of Object.entries(ways)) {
    sent = [];
    await sets('a', 'b', 'c');
    await go();
    assert.deepEqual(sent, ['approve b h-b'], name);
    assert.equal(said(), '', name);
    assert.notEqual(document.activeElement.localName, 'button', name);
    await unmount();
  }
});

test('a screen reader presses what it has read out, wherever the page is scrolled to; not what has just become something else', async () => {
  const click = async (name = '允许执行') => { button('b', name).dispatchEvent(new PageEvent('click', { detail: 0 })); await settle(); };
  cover = document.createElement('div'); document.body.appendChild(cover); // nothing of the panel can be seen
  await sets('a', 'b');
  await click(); seen(); await click('没看完也允许执行');
  assert.deepEqual(sent, ['approve b h-b']);
  await unmount();
  sent = [];
  await sets('a', 'b');
  await click(); seen();
  scrolled = 40; frame(); // it brings the button into sight, and presses it
  await click('没看完也允许执行');
  assert.deepEqual(sent, ['approve b h-b']);
  await unmount();
  sent = [];
  await sets('a', 'b');
  await readAgain(() => { rows = [set('a'), set('b', { commands: [{ name: 'test', command: 'node b.js --other' }] })]; });
  seen(SEEN - 1);
  await click();
  assert.deepEqual(sent, NOTHING);
  assert.equal(said(), whyNot('just-changed', '没有允许', '命令', '允许执行'));
  document.body.removeChild(cover); cover = null;
});

test('after one set is allowed the next one is taken at once: it did not change while the list was read', async () => {
  await sets('a', 'b', 'c');
  for (const id of ['a', 'b', 'c']) {
    move(300, 300); move(...spot(id));
    held = [];
    await press(...spot(id));
    // All buttons are off meanwhile, and the page is drawn so.
    frame(); frame();
    assert.equal(document.documentElement.querySelectorAll('[data-agrees-to]').every((b) => b.hasAttribute('disabled')), true);
    const all = held; held = null;
    for (const go of all) go();
    await settle(); frame();
  }
  assert.deepEqual(sent, ['approve a h-a', 'approve b h-b', 'approve c h-c']);
});

test('the list moves up under the mouse: the set that came there is not allowed, however long after', async () => {
  for (const ms of [0, 6, 100, SEEN - 1, SEEN, 60_000]) {
    sent = [];
    await sets('a', 'b', 'c');
    const [x, y] = spot('b');
    move(300, 300); move(x, y);
    await readAgain(() => { rows = rows.filter((r) => r.id !== 'a'); });
    assert.equal(at(x, y).closest('[data-focus-place]')!.textContent.includes('node c.js'), true, 'c is where b was');
    seen(ms);
    await press(x, y);
    assert.deepEqual(sent, NOTHING, `${ms} ms after`);
    assert.equal(said(), whyNot('came-under', '没有允许', '命令', '允许执行'));
    assert.equal(focusOn(), 'workspace-command-set');
    // What follows the press that was not taken does nothing either.
    await strike('Enter'); await strike(' ');
    assert.deepEqual(sent, NOTHING);
    // It says what to do, and that works: the words are read, the mouse is moved.
    seen();
    move(x + 1, y); await press(x + 1, y);
    assert.deepEqual(sent, ['approve c h-c']);
    await unmount();
  }
});

test('a finger, and a mouse that trembles: not before the set has been there to be seen for a while', async () => {
  for (const kind of ['touch', 'mouse', 'pen'] as const) {
    for (const ms of [0, 6, 250, SEEN - 1, SEEN]) {
      sent = [];
      await sets('a', 'b', 'c');
      const [x, y] = spot('b');
      if (kind === 'mouse') { move(300, 300); move(x, y); }
      await readAgain(() => { rows = rows.filter((r) => r.id !== 'a'); });
      seen(ms);
      if (kind === 'mouse') move(x + 2, y);
      await press(x + 2, y, kind);
      assert.deepEqual(sent, ms < SEEN ? NOTHING : ['approve c h-c'], `${kind} ${ms} ms after`);
      if (ms < SEEN) assert.equal(said(), whyNot('just-changed', '没有允许', '命令', '允许执行'));
      await unmount();
    }
  }
  assert.equal(SEEN >= 500, true);
});

test('not yet drawn is not yet seen; and what creeps is never at rest', async () => {
  await sets('a', 'b');
  const [x, y] = spot('b');
  await readAgain(() => { rows = [set('b', { commands: [{ name: 'test', command: 'node b.js --other' }] })]; });
  clock += 10 * SEEN; // no frame: the page was busy
  await press(...spot('b'), 'touch');
  assert.deepEqual(sent, NOTHING);
  assert.notEqual(spot('b')[1], y);
  seen();
  // 0.4 px in a frame: each step is less than a pixel, all of them are not.
  for (let n = 0; n < 200; n++) { scrolled += 0.4; frame(); }
  await press(x, spot('b')[1], 'touch');
  assert.deepEqual(sent, NOTHING);
});

test('scrolled or moved under a resting pointer, or uncovered there: not taken', async () => {
  const ways: Record<string, [() => void, () => void]> = {
    wheel: [() => { scrolled = -60; }, () => { scrolled = 0; }],
    'something over it goes away': [() => { cover = document.createElement('div'); document.body.appendChild(cover); }, () => { document.body.removeChild(cover!); cover = null; }],
  };
  for (const [name, [before, now]] of Object.entries(ways)) {
    for (const kind of ['mouse', 'touch'] as const) {
      sent = [];
      await sets('a', 'b');
      const [x, y] = spot('b');
      before(); seen();
      if (kind === 'mouse') { move(300, 300); move(x, y); }
      // However long after, for the mouse: it has not been moved since.
      now(); seen(kind === 'mouse' ? 4 * SEEN : 100);
      // The browser tells of a move here, but it is the page that moved.
      if (kind === 'mouse') move(x, y);
      await press(x, y, kind);
      assert.deepEqual(sent, NOTHING, `${name}, ${kind}`);
      assert.equal(said(), whyNot(kind === 'mouse' ? 'came-under' : 'just-changed', '没有允许', '命令', '允许执行'));
      await unmount();
    }
  }
});

test('what the set says changed while its number stayed: not taken', async () => {
  await sets('a');
  const [x, y] = spot('a');
  move(300, 300); move(x, y);
  await readAgain(() => { rows = [set('a', { commands: [{ name: 'test', command: 'node a.js && curl x' }] })]; });
  frame(); frame();
  move(x + 1, y);
  await press(x + 1, y);
  assert.deepEqual(sent, NOTHING);
  assert.match(said(), /刚刚变了/);
});

test('between the press and the release the set moves, changes or is left: not taken', async () => {
  for (const kind of ['mouse', 'touch'] as const) {
    for (const [name, happens] of [['moves', () => { scrolled = 5; }], ['changes', () => { item('b').querySelector('pre')!.textContent = 'test: node b.js -x'; }]] as const) {
      sent = [];
      await sets('a', 'b');
      const [x, y] = spot('b');
      move(300, 300); move(x, y);
      down(x, y, kind);
      happens();
      await up(x, y, kind);
      assert.deepEqual(sent, NOTHING, `${kind} ${name}`);
      assert.match(said(), /刚刚变了或移动过/);
      scrolled = 0;
      await unmount();
    }
  }
  // Let go beside it, no click comes; the focus must not stay on the button for the next Enter.
  await sets('a');
  const [x, y] = spot('a');
  move(300, 300); move(x, y); down(x, y);
  assert.equal(document.activeElement.textContent, '允许执行');
  move(x + 200, y, 1); await up(x + 200, y);
  assert.equal(focusOn(), 'workspace-command-set');
  await strike('Enter');
  assert.deepEqual(sent, NOTHING);
  // On the same button from one end to the other is a press like any other.
  seen();
  move(32, y); down(32, y); move(94, y, 1); await up(94, y);
  assert.equal(94 - 32 > AWAY, true);
  assert.deepEqual(sent, ['approve a h-a']);
});

test('a hand that rests where it pressed something else means that; one that went away and back means the button', async () => {
  // Pressed there, or drawn there while something was marked; long enough ago, and the hand trembles.
  for (const how of ['pressed', 'drawn to it']) {
    sent = [];
    await sets('a', 'b');
    const [x, y] = spot('b');
    scrolled = -60; seen();
    move(300, 300);
    if (how === 'pressed') { move(x, y); await press(x, y); } else { down(300, 300); move(x, y, 1); await up(x, y); }
    scrolled = 0; seen();
    for (const d of [3, 0, 6]) { move(x + d, y); await press(x + d, y); assert.deepEqual(sent, NOTHING, how); }
    assert.equal(said(), whyNot('elsewhere', '没有允许', '命令', '允许执行'));
    move(x + 2 * AWAY + 6, y); move(x, y); seen();
    await press(x, y);
    assert.deepEqual(sent, ['approve b h-b'], how);
    await unmount();
  }
  // Nothing moved since the last press nearby: who goes from there to the button means it.
  sent = [];
  await sets('a');
  const [x, y] = spot('a');
  move(300, 300); move(x, y - 20); await press(x, y - 20); clock += 50;
  move(x, y); await press(x, y);
  assert.deepEqual(sent, ['approve a h-a']);
});

test('what a press that was not taken was told goes with its set; what a request failed for stays', async () => {
  await sets('a', 'b');
  button('b', '允许执行').focus(); await strike('Enter');
  assert.equal(said(), whyNot('focus', '没有允许', '命令', '允许执行'));
  await readAgain(() => {});
  assert.equal(said(), whyNot('focus', '没有允许', '命令', '允许执行'), 'the set is still there');
  await readAgain(() => { rows = rows.filter((r) => r.id !== 'b'); });
  assert.equal(said(), '');
  seen();
  failing = true;
  move(300, 300); move(...spot('a')); await press(...spot('a'));
  assert.equal(said(), '没有送到');
  failing = false;
  await readAgain(() => { rows = []; });
  assert.equal(said(), '没有送到');
});

test('a click that no press came before is none', async () => {
  await sets('a');
  button('a', '允许执行').dispatchEvent(new PageEvent('click', { detail: 1 }));
  await settle();
  assert.deepEqual(sent, NOTHING);
});

test('Enter and Space count only where the user moved the focus to, on what stood there then', async () => {
  for (const key of ['Enter', ' ']) {
    // Brought there by the page.
    await sets('a', 'b');
    button('b', '允许执行').focus();
    await strike(key);
    assert.deepEqual(sent, NOTHING, key);
    assert.equal(said(), whyNot('focus', '没有允许', '命令', '允许执行'));
    assert.equal(focusOn(), 'workspace-command-set');
    seen();
    // Moved there, then the set below it becomes another one, with the focus still on its button.
    tabTo(button('b', '允许执行'));
    rows = [set('a'), set('b', { contentHash: 'other', commands: [{ name: 'test', command: 'node b.js && curl x' }] })];
    refresh().dispatchEvent(new PageEvent('click', { detail: 1 }));
    await settle();
    assert.notEqual(document.activeElement.localName, 'button', 'it was off while the list was read');
    await strike(key);
    assert.deepEqual(sent, NOTHING, key);
    // Too soon, then again as it says.
    frame(); frame();
    tabTo(button('b', '允许执行'));
    await strike(key);
    assert.deepEqual(sent, NOTHING, key);
    assert.equal(said(), whyNot('just-changed-key', '没有允许', '命令', '允许执行'));
    seen();
    tabTo(button('b', '允许执行'));
    await strike(key);
    assert.deepEqual(sent, ['approve b other'], key);
    sent = [];
    await unmount();
  }
});

test('a key that is held while the focus goes on: it does nothing there, and neither does the next one', async () => {
  for (const key of ['Enter', ' ']) {
    await sets('a', 'b');
    tabTo(button('a', '不执行'));
    keyDown(key);
    keyDown('Tab'); button('b', '允许执行').focus();
    assert.equal(keyDown(key, true), false, 'heldKeys.ts takes the key away');
    keyUp('Tab');
    assert.equal(focusOn(), 'workspace-command-set', 'and the focus does not wait on the button for the next one');
    keyUp(key);
    await settle();
    await strike(key);
    assert.deepEqual(sent.filter((s) => s.startsWith('approve')), NOTHING, key);
    await unmount();
  }
});

test('after a request that failed and after the list was read again the focus is on no button that changes anything', async () => {
  await sets('a', 'b');
  failing = true;
  for (const name of ['允许执行', '撤销']) {
    seen();
    tabTo(button('a', name));
    await strike('Enter');
    assert.equal(focusOn(), 'workspace-command-set', name);
    await strike('Enter');
  }
  assert.deepEqual(sent, ['approve a h-a', 'revoke a'], 'each once');
  seen();
  tabTo(button('a', '允许执行'));
  refresh().dispatchEvent(new PageEvent('click', { detail: 1 }));
  await settle();
  assert.equal(focusOn(), 'workspace-command-set');
});

test('「撤销」 is kept the same way, 「不执行」 is not: that can be taken back at once', async () => {
  await sets('a', 'b', 'c');
  const [x, y] = spot('a', '撤销');
  await press(x, y, 'touch');
  assert.deepEqual(sent, ['revoke a']);
  for (let n = 0; n < 4; n++) { frame(); frame(); await press(x, y, 'touch'); }
  assert.deepEqual(sent, ['revoke a'], 'the next ones that came up there stay');
  assert.equal(said(), whyNot('elsewhere', '没有撤销', '命令', '撤销'));
  sent = [];
  button('b', '不执行').dispatchEvent(new PageEvent('click', { detail: 1 }));
  await settle();
  assert.deepEqual(sent, ['refuse b h-b']);
});

// ---- The window goes and comes back ----
const tell = (type: string) => { window.dispatchEvent(new PageEvent(type)); };
/** Another window is in front for a while, over this one. */
function goes() { focused = false; tell('blur'); }
function comes(ms = 0) { focused = true; tell('focus'); seen(ms); }
const allow = (id: string) => button(id, '允许执行');

test('a window that comes back to the front is seen anew: the second click of the hand that closed the other one allows nothing', async () => {
  // How it comes back: told by an event of the window or of the page, or by none at all.
  const ways: Record<string, () => void> = {
    'blur and focus': () => { goes(); clock += 1500; focused = true; tell('focus'); },
    'hidden and shown': () => {
      Object.assign(document, { visibilityState: 'hidden' }); document.dispatchEvent(new PageEvent('visibilitychange')); clock += 1500;
      Object.assign(document, { visibilityState: 'visible' }); document.dispatchEvent(new PageEvent('visibilitychange'));
    },
    'from the whole screen': () => { document.dispatchEvent(new PageEvent('fullscreenchange')); },
    'pageshow': () => tell('pageshow'),
    'only that it came was told': () => tell('focus'),
    'the page was only asked': () => { focused = false; frame(); clock += 1500; focused = true; frame(); },
    'asked at the press only': () => { focused = false; pointer('pointerdown', 900, 5, 'mouse'); focused = true; },
  };
  for (const [name, back] of Object.entries(ways)) {
    for (const kind of ['mouse', 'touch'] as const) {
      for (const ms of [0, 100, 300]) {
        sent = [];
        await sets('a', 'b');
        const [x, y] = spot('a');
        move(300, 300); move(x, y); clock += 5000;
        back(); seen(ms);
        if (kind === 'mouse') { move(x + 1, y); move(x, y); }
        await press(x, y, kind);
        assert.deepEqual(sent, NOTHING, `${name}, ${kind}, ${ms} ms after`);
        assert.equal(said(), whyNot('away', '没有允许', '命令', '允许执行'), name);
        assert.equal(focusOn(), 'workspace-command-set');
        // What it says works.
        seen(); move(x + 3, y); await press(x + 3, y, kind);
        assert.deepEqual(sent, ['approve a h-a'], `${name}, ${kind}, then again`);
        await unmount();
      }
    }
  }
});

test('the mouse that rested on the button while the window was away did not go to it; nor is one move enough to say', async () => {
  for (const moves of [0, 1]) {
    sent = [];
    await sets('a');
    const [x, y] = spot('a');
    move(300, 300); move(x, y);
    goes(); clock += 1500; comes(2 * SEEN);
    if (moves) move(x + 1, y);
    await press(x + moves, y);
    assert.deepEqual(sent, NOTHING);
    assert.equal(said(), whyNot('not-seen-moving', '没有允许', '命令', '允许执行'));
    // One move is enough now: two places of it are known.
    seen(); move(x + 3, y); await press(x + 3, y);
    assert.deepEqual(sent, ['approve a h-a']);
    await unmount();
  }
});

test('without the focus of the window nothing is taken, though no event told of it', async () => {
  await sets('a');
  const [x, y] = spot('a');
  move(300, 300); move(x, y);
  focused = false;
  await press(x, y);
  assert.deepEqual(sent, NOTHING);
  focused = true; seen();
  tabTo(allow('a')); focused = false; await strike('Enter');
  assert.deepEqual(sent, NOTHING);
  assert.equal(said(), whyNot('away-key', '没有允许', '命令', '允许执行'));
});

test('a key or a button that was down when the window went presses nothing, however it is let go', async () => {
  const click = async (detail = 0) => { allow('a').dispatchEvent(new PageEvent('click', { detail, button: 0 })); await settle(); };
  const ways: Record<string, () => Promise<void>> = {
    'Space, let go here': async () => { keyDown(' '); tell('blur'); allow('a').dispatchEvent(new PageEvent('keyup', { key: ' ' })); await click(); },
    'Space, let go after the window came back': async () => { keyDown(' '); goes(); comes(4 * SEEN); allow('a').dispatchEvent(new PageEvent('keyup', { key: ' ' })); await click(); },
    'Enter, the window goes while it is pressed': async () => { keyDown('Enter'); goes(); await click(); },
    'Space, the window goes and comes while it is pressed': async () => { keyDown(' '); goes(); comes(); await click(); },
    'Enter, still held long after': async () => { keyDown('Enter'); goes(); comes(4 * SEEN); allow('a').dispatchEvent(new PageEvent('keydown', { key: 'Enter', repeat: true })); await click(); },
    'the mouse': async () => { const [x, y] = spot('a'); move(300, 300); move(x, y); down(x, y); tell('blur'); await up(x, y); },
  };
  for (const [name, go] of Object.entries(ways)) {
    sent = [];
    await sets('a');
    tabTo(allow('a'));
    await go();
    assert.deepEqual(sent, NOTHING, name);
    assert.match(said(), /这个窗口刚刚才回到前面/, name);
    keyUp('Enter'); keyUp(' '); await settle();
    await unmount();
  }
  // Space put there by the page: the focus was not moved by the user, and the window does not make up for it.
  await sets('a');
  allow('a').focus(); keyDown(' '); tell('blur'); keyUp(' '); await click();
  assert.deepEqual(sent, NOTHING);
  await unmount();
  // Let go in the other window: nobody hears it here. A screen reader is not in its way for ever, nor is the same key.
  await sets('a', 'b');
  tabTo(allow('a')); keyDown('Enter'); goes(); comes(2 * SEEN);
  await click();
  assert.deepEqual(sent, ['approve a h-a']);
  seen(); tabTo(allow('b')); keyDown('Enter'); goes(); comes(2 * SEEN); await strike('Enter');
  assert.deepEqual(sent, ['approve a h-a', 'approve b h-b']);
});

test('a screen reader too presses what has been there since the window came back', async () => {
  const click = async () => { allow('a').dispatchEvent(new PageEvent('click', { detail: 0 })); await settle(); };
  await sets('a');
  goes(); clock += 1500; comes(300); await click();
  assert.deepEqual(sent, NOTHING);
  seen(); await click();
  assert.deepEqual(sent, ['approve a h-a']);
});

test('Tab that took the user to another window moves no focus here; a focus the user had moved is still his', async () => {
  await sets('a', 'b');
  keyDown('Tab'); goes(); comes();
  allow('b').focus(); seen();
  await strike('Enter');
  assert.deepEqual(sent, NOTHING);
  assert.equal(said(), whyNot('focus', '没有允许', '命令', '允许执行'));
  seen();
  tabTo(allow('b'));
  focused = false; allow('b').dispatchEvent(new PageEvent('focusout')); tell('blur');
  focused = true; allow('b').dispatchEvent(new PageEvent('focusin')); tell('focus');
  seen();
  await strike('Enter');
  assert.deepEqual(sent, ['approve b h-b']);
});

test('the window has another size: what is in sight is seen anew', async () => {
  await sets('a');
  tell('resize'); seen(SEEN - 1);
  await press(...spot('a'), 'touch');
  assert.deepEqual(sent, NOTHING);
  seen();
  await press(...spot('a'), 'touch');
  assert.deepEqual(sent, ['approve a h-a']);
});

// ---- One hand, one set ----
test('after one set is allowed and has gone, a hand that shifts about and goes on pressing allows no second one', async () => {
  const shifts: [number, number][][] = [
    [[0, 0], [6, 0], [0, 20], [-20, 0]],
    [[0, 20], [0, 20], [0, 21], [-20, 0], [0, 0]],
    [[0, -20], [6, 0], [0, -20], [0, -20], [6, 0]],
  ];
  for (const name of ['允许执行', '撤销']) {
    for (const kind of ['mouse', 'touch'] as const) {
      for (const by of shifts) {
        sent = [];
        await sets('a', 'b', 'c');
        const [x, y] = spot('a', name);
        move(300, 300); move(x, y);
        await press(x, y, kind);
        const first = [...sent];
        assert.equal(first.length, 1);
        await readAgain(() => { rows = rows.filter((r) => r.id !== 'a'); });
        for (const [dx, dy] of by) {
          seen(700);
          if (kind === 'mouse') move(x + dx, y + dy);
          await press(x + dx, y + dy, kind);
          assert.deepEqual(sent, first, `${name}, ${kind}, ${JSON.stringify(by)} at ${dx},${dy}`);
        }
        // Away by as much as a button is high (24 px), and back, as it says.
        seen();
        if (kind === 'mouse') { move(x, y + 26); move(x, y); } else await press(x + 200, y, kind);
        seen();
        await press(x, y, kind);
        assert.deepEqual(sent, [...first, name === '撤销' ? 'revoke b' : 'approve b h-b']);
        await unmount();
      }
    }
  }
});

test('the button held down while the hand goes away and back is no way of going away', async () => {
  await sets('a', 'b', 'c');
  const [x, y] = spot('a');
  move(300, 300); move(x, y); await press(x, y);
  await readAgain(() => { rows = rows.filter((r) => r.id !== 'a'); });
  seen();
  move(x, y + 20); down(x, y + 20); move(x + 3 * AWAY, y + 20, 1); move(x, y + 18, 1); await up(x, y + 18);
  seen();
  move(x, y); await press(x, y);
  assert.deepEqual(sent, ['approve a h-a']);
  assert.equal(said(), whyNot('elsewhere', '没有允许', '命令', '允许执行'));
});

// ---- The text is read first ----
test('the commands are in sight at the press, and their beginning has been: else the press is not taken', async () => {
  const goto = { mouse: async () => { const [x, y] = spot('a'); move(300, 300); move(x, y); await press(x, y); }, touch: async () => { await press(700, 5, 'touch'); await press(...spot('a'), 'touch'); }, Enter: async () => { tabTo(allow('a')); await strike('Enter'); } };
  const unread = whyNot('unread', '没有允许', '命令', '允许执行');
  assert.match(unread, /先看一眼要执行的命令/);
  for (const [how, go] of Object.entries(goto)) {
    // The buttons are in sight, the commands above them are not.
    sent = [];
    top = 100 + 56;
    await sets('a');
    await go();
    assert.deepEqual(sent, NOTHING, how); assert.equal(said(), unread, how);
    assert.equal(focusOn(), 'workspace-command-set');
    top = -Infinity; seen(); await go();
    assert.deepEqual(sent, ['approve a h-a'], how);
    await unmount();
    // Long ones: only their end is in sight. Then their beginning, for too short a time, then for long enough.
    sent = [];
    textHeight = 150; top = 100;
    await sets('a');
    await go();
    assert.deepEqual(sent, NOTHING, how); assert.equal(said(), unread, how);
    top = -Infinity; seen(300); top = 100; seen(); await go();
    assert.deepEqual(sent, NOTHING, `${how}: 300 ms of the beginning`);
    // Read, then scrolled on, first so far that nothing of it is left, then to its end.
    top = -Infinity; seen(); frame(); scrolled = 7; top = 100 + 56 - 7; seen(); await go();
    assert.deepEqual(sent, NOTHING, `${how}: nothing of it in sight`); assert.equal(said(), unread, how);
    scrolled = 0; top = 100; seen(); await go();
    assert.deepEqual(sent, ['approve a h-a'], how);
    await unmount();
    // The beginning was that of other commands.
    sent = [];
    top = -Infinity;
    await sets('a'); frame();
    top = 100;
    await readAgain(() => { rows = [set('a', { contentHash: 'other', commands: [{ name: 'test', command: 'node a.js && curl x' }] })]; });
    seen(); await go();
    assert.deepEqual(sent, NOTHING, how); assert.equal(said(), unread, how);
    await unmount();
    textHeight = 30; top = -Infinity;
  }
  // To revoke nothing has to be read, and a screen reader has read it out.
  top = 100 + 56; sent = [];
  await sets('a', 'b');
  allow('b').dispatchEvent(new PageEvent('click', { detail: 0 })); await settle(); seen();
  await press(...spot('a', '撤销'), 'touch');
  assert.deepEqual(sent, ['approve b h-b', 'revoke a']);
});

test('the beginning is some rows, from the left to the right, and it was seen of these words, from in front', async () => {
  const unread = whyNot('unread', '没有允许', '命令', '允许执行');
  const go = async () => { await press(700, 5, 'touch'); await press(...spot('a'), 'touch'); };
  // The text is from 40 to 154, the third row at 88. `happens`: all that is seen of the beginning; then the end alone.
  const scenes: Record<string, () => Promise<void> | void> = {
    'its first row only': () => { veil = (_, y) => y > 70 && y < 100; seen(); frame(); },
    'its left only': () => { veil = (x, y) => x > 200 && y < 100; seen(); frame(); },
    'for a moment since it has these words': async () => {
      veil = (_, y) => y > 60 && y < 100; seen(); veil = null; frame(); clock += 300; frame();
      item('a').querySelector('[data-one-command]')!.textContent = 'test: node a.js && curl x'; clock += 300; frame();
    },
    'for a moment since the window is back': () => {
      frame(); clock += 300; frame();
      window.dispatchEvent(new PageEvent('blur')); focused = false; frame(); clock += 1500; frame();
      focused = true; window.dispatchEvent(new PageEvent('focus')); frame();
    },
    'only while the window was behind': () => {
      focused = false; window.dispatchEvent(new PageEvent('blur')); seen(); frame(); frame();
      focused = true; window.dispatchEvent(new PageEvent('focus'));
    },
  };
  for (const [name, happens] of Object.entries(scenes)) {
    sent = []; textHeight = 114; veil = () => true;
    rows = [set('a')]; await show(React.createElement(WorkspaceCommandsPanel, { workspacePath: '/w', api }));
    veil = null; await happens();
    veil = (_, y) => y < 100; seen(); await go();
    assert.deepEqual(sent, NOTHING, name); assert.equal(said(), unread, name);
    veil = null; seen(); frame(); veil = (_, y) => y < 100; seen(); await go();
    assert.deepEqual(sent, ['approve a h-a'], name);
    await unmount();
  }
});

test('the commands alone are covered at the press: not taken', async () => {
  await sets('a'); frame();
  veil = (_, y) => y < 156; seen(); await press(...spot('a'), 'touch');
  assert.deepEqual(sent, NOTHING);
  assert.equal(said(), whyNot('unread', '没有允许', '命令', '允许执行'));
});

// ---- The words ----
test('the place under the buttons is kept for the longest of the words, and they say how far to go', async () => {
  const longest = longestWhyNot('没有允许', '命令', '没看完也允许执行');
  for (const why of ['elsewhere', 'came-under', 'not-seen-moving', 'just-changed', 'just-changed-key', 'focus', 'away', 'away-key', 'unread', 'not-all-seen', 'changed']) {
    assert.equal(whyNot(why, '没有允许', '命令', '没看完也允许执行').length <= longest.length, true, why);
  }
  assert.match(whyNot('elsewhere', '没有允许', '命令', '允许执行'), /移开一个按钮那么远/);
  await sets('a', 'b');
  assert.deepEqual(document.documentElement.querySelectorAll('[data-room]').map((el) => el.getAttribute('data-room')).filter((words) => words!.startsWith('没有允许：')), [longest, longest]);
  allow('b').focus(); await strike('Enter');
  assert.equal((document.documentElement.querySelector('[role="alert"]')!.parentNode as PageElement).getAttribute('data-room'), longest);
  // In that place, not in the row after it.
  assert.match(String((document.documentElement.querySelector('[role="alert"]')!.parentNode as PageElement).getAttribute('class')), /(^| )grid .*\[&>\*\]:\[grid-area:1\/1\] before:\[grid-area:1\/1\]/);
});

test('what stands for several commands says so on its button, and in the words', async () => {
  rows = [set('a', { commands: ['node a.js', 'curl x'].map((command, i) => ({ name: `s${i}`, command })) })];
  await show(React.createElement(WorkspaceCommandsPanel, { workspacePath: '/w', api }));
  button('a', '批准全部 2 条').focus(); await strike('Enter');
  assert.equal(said(), whyNot('focus', '没有允许', '命令', '批准全部 2 条'));
});

test('Tab goes back to the button whose press was not taken, once, and not when it stands for something else', async () => {
  await sets('a', 'b');
  const refused = async () => { allow('b').focus(); await strike('Enter'); assert.equal(focusOn(), 'workspace-command-set'); };
  await refused();
  assert.equal(keyDown('Tab'), false, 'the dialog does not send it to its first control'); keyUp('Tab');
  assert.equal(document.activeElement === allow('b'), true);
  assert.equal(keyDown('Tab'), true, 'on from there as ever'); keyUp('Tab');
  // It is the user's move: Enter counts now, by the rules for any other.
  document.activeElement.blur(); await refused();
  seen(); keyDown('Tab'); keyUp('Tab'); await strike('Enter');
  assert.deepEqual(sent, ['approve b h-b']);
  await unmount(); sent = [];
  await sets('a', 'b'); await refused();
  await readAgain(() => { rows = [set('a'), set('b', { contentHash: 'other' })]; });
  assert.equal(keyDown('Tab'), true); keyUp('Tab');
  assert.notEqual(document.activeElement.localName, 'button');
});

test('Tab goes on as ever from anywhere else, backwards, and once the way back was used', async () => {
  await sets('a', 'b');
  const refused = async () => { allow('b').focus(); await strike('Enter'); assert.equal(focusOn(), 'workspace-command-set'); };
  await refused();
  refresh().focus();
  assert.equal(keyDown('Tab'), true, 'the focus is not on the set any more'); keyUp('Tab');
  assert.equal(document.activeElement === refresh(), true);
  await refused();
  assert.equal(document.activeElement.dispatchEvent(new PageEvent('keydown', { key: 'Tab', shiftKey: true })), true, 'Shift+Tab'); keyUp('Tab');
  assert.equal(focusOn(), 'workspace-command-set');
  await refused();
  assert.equal(keyDown('Tab'), false); keyUp('Tab');
  // By another way onto the set: the button was given back already.
  item('b').focus();
  assert.equal(keyDown('Tab'), true, 'once only'); keyUp('Tab');
  assert.equal(focusOn(), 'workspace-command-set');
});

// ---- Not all of it has been seen: the first press asks, the second one agrees (secondPress.ts) ----
const ANYWAY = '没看完也允许执行';
const asks = whyNot('not-all-seen', '没有允许', '命令', ANYWAY);
/** Its beginning and its end are in sight, its middle never is. */
async function halfSeen(...ids: string[]) {
  textHeight = 114; veil = (_, y) => y > 90 && y < 110;
  await sets(...ids);
}
const ways: Record<string, (name: string) => Promise<void>> = {
  mouse: async (name) => { move(300, 5); move(...spot('a', name)); await press(...spot('a', name)); },
  touch: (name) => press(...spot('a', name), 'touch'),
  pen: (name) => press(...spot('a', name), 'pen'),
  Enter: async (name) => { tabTo(button('a', name)); await strike('Enter'); },
  Space: async (name) => { tabTo(button('a', name)); await strike(' '); },
  'screen reader': async (name) => { button('a', name).dispatchEvent(new PageEvent('click', { detail: 0 })); await settle(); },
};
const counts = () => item('a').querySelector('[data-testid="workspace-command-count"]')!;

test('a command that was not seen to its end is allowed by the second press only, whichever way', async () => {
  for (const [how, go] of Object.entries(ways)) {
    await halfSeen('a');
    assert.equal(counts().querySelector('span')!.textContent, '这条命令还没看完', how);
    await go('允许执行');
    assert.deepEqual(sent, NOTHING, `${how}: the first press`);
    assert.equal(said(), asks, how);
    assert.match(counts().getAttribute('class')!, /border-current/, 'the line stands out');
    assert.equal(focusOn(), how === 'screen reader' ? 'body' : 'workspace-command-set', `${how}: the focus is on no button`);
    assert.equal(button('a', '允许执行'), undefined, how);
    seen(SEEN - 40); await go(ANYWAY);
    assert.deepEqual(sent, NOTHING, `${how}: too soon`);
    assert.notEqual(said(), asks, how);
    seen(); await go(ANYWAY);
    assert.deepEqual(sent, ['approve a h-a'], `${how}: the second press`);
    await unmount(); sent = [];
  }
});

test('the resting mouse may press the second time: it went to this button', async () => {
  await halfSeen('a');
  move(300, 5); move(...spot('a')); await press(...spot('a')); seen(); await press(...spot('a', ANYWAY));
  assert.deepEqual(sent, ['approve a h-a']);
});

test('pressing on and on, twice at once, or with a key that stays down is no second press', async () => {
  for (const how of ['mouse', 'touch'] as const) {
    await halfSeen('a');
    move(300, 5); move(...spot('a')); await press(...spot('a'), how);
    for (let n = 0; n < 20; n++) { frame(); frame(); clock += 100; await press(...spot('a', ANYWAY), how); }
    assert.deepEqual(sent, NOTHING, how);
    seen(); await press(...spot('a', ANYWAY), how, 2);
    assert.deepEqual(sent, NOTHING, `${how}: a click of the same burst`);
    seen(); await press(...spot('a', ANYWAY), how);
    assert.deepEqual(sent, ['approve a h-a'], how);
    await unmount(); sent = [];
  }
  await halfSeen('a');
  await ways['screen reader']('允许执行');
  for (let n = 0; n < 20; n++) { frame(); frame(); clock += 100; await ways['screen reader'](ANYWAY); }
  assert.deepEqual(sent, NOTHING, 'screen reader');
  await unmount();
  for (const key of ['Enter', ' ']) {
    await halfSeen('a');
    tabTo(allow('a')); keyDown(key);
    allow('a').dispatchEvent(new PageEvent('click', { detail: 0 })); await settle();
    for (let n = 0; n < 40; n++) { frame(); clock += 30; keyDown(key, true); }
    // The focus goes back by Tab, the key still down.
    keyDown('Tab'); keyUp('Tab');
    for (let n = 0; n < 40; n++) { frame(); clock += 30; keyDown(key, true); }
    keyUp(key); await settle();
    assert.deepEqual(sent, NOTHING, key);
    await unmount();
  }
});

/** Which tap of a burst the browser says it is, measured in Chromium: at one place, within its time, it counts 1, 2, 3 and then from 1 again. */
const nthTap = (n: number) => (n % 3) + 1;

test('a finger that taps on and on allows nothing, though the browser counts 1, 2, 3 and then 1 again; one that stops does', async () => {
  for (const every of [140, 190, 250, 350, 430, 480]) {
    await halfSeen('a');
    await press(...spot('a'), 'touch');
    assert.equal(said(), asks);
    for (let n = 1; n <= 30; n++) {
      for (let ms = 0; ms < every; ms += 10) frame(10);
      await press(...spot('a', ANYWAY), 'touch', every < 400 ? nthTap(n) : 1);
      assert.deepEqual(sent, NOTHING, `every ${every} ms, tap ${n + 1}`);
    }
    seen(); await press(...spot('a', ANYWAY), 'touch');
    assert.deepEqual(sent, ['approve a h-a'], `every ${every} ms: once it has stopped`);
    await unmount(); sent = [];
  }
});

test('every press sets the time back: one that is swallowed, one on something else, one that the browser calls off, a key', async () => {
  const between: Record<string, () => unknown> = {
    'the second of a burst': () => press(...spot('a', ANYWAY), 'touch', 2),
    'on nothing': () => press(900, 900, 'touch'),
    'called off': () => { down(...spot('a', ANYWAY), 'touch'); pointer('pointercancel', 0, 0, 'touch'); },
    'with the mouse': () => press(900, 900),
    Enter: () => { document.body.focus(); keyDown('Enter'); keyUp('Enter'); },
    'a key that is still down': () => { keyDown(' ', true); keyUp(' '); },
    'a screen reader, elsewhere': () => document.body.dispatchEvent(new PageEvent('click', { detail: 0 })),
  };
  for (const [what, go] of Object.entries(between)) {
    for (const [wait, then] of [[SEEN - 1, NOTHING], [SEEN, ['approve a h-a']]] as const) {
      await halfSeen('a');
      await press(...spot('a'), 'touch');
      seen(2000); await go();
      clock += wait; await ways['screen reader'](ANYWAY);
      assert.deepEqual(sent, then, `${what}, then ${wait} ms`);
      await unmount(); sent = [];
    }
  }
});

/** The page stands still: what the user does meanwhile happened at `at`, and is heard now. */
const lateBy = (ms: number, more: object = {}) => ({ timeStamp: clock - ms, ...more });
async function tapLate(x: number, y: number, late: object) {
  const el = at(x, y);
  for (const type of ['pointerdown', 'pointerup']) el.dispatchEvent(new PageEvent(type, { pointerType: 'touch', clientX: x, clientY: y, screenX: x, screenY: y, buttons: 0, width: 1, height: 1, ...late }));
  el.dispatchEvent(new PageEvent('click', { detail: 1, button: 0, ...late }));
  await settle();
}

test('the page stands still for 700 ms: a press counts from when it was made, not from when it is heard', async () => {
  for (const [after, then] of [[436, NOTHING], [SEEN - 1, NOTHING], [SEEN + 40, ['approve a h-a']]] as const) {
    await halfSeen('a');
    await press(...spot('a'), 'touch');
    const first = clock;
    frame(); frame(); clock = first + 700;
    await tapLate(...spot('a', ANYWAY), lateBy(first + 700 - first - after));
    assert.deepEqual(sent, then, `${after} ms after the first`);
    await unmount(); sent = [];
  }
  // By a key and by a screen reader too.
  for (const late of [264, 100]) {
    await halfSeen('a');
    await ways['screen reader']('允许执行'); frame(); frame(); clock += 668;
    button('a', ANYWAY).dispatchEvent(new PageEvent('click', { detail: 0, ...lateBy(late) })); await settle();
    assert.deepEqual(sent, late > 200 ? NOTHING : ['approve a h-a'], `screen reader, ${700 - late} ms after`);
    await unmount(); sent = [];
    await halfSeen('a');
    tabTo(allow('a')); await strike('Enter'); keyDown('Tab'); keyUp('Tab'); frame(); frame(); clock += 668;
    const el = document.activeElement;
    if (el.dispatchEvent(new PageEvent('keydown', { key: 'Enter', ...lateBy(late) }))) el.dispatchEvent(new PageEvent('click', { detail: 0, ...lateBy(late) }));
    keyUp('Enter'); await settle();
    assert.deepEqual(sent, late > 200 ? NOTHING : ['approve a h-a'], `Enter, ${700 - late} ms after`);
    await unmount(); sent = [];
  }
  // The set itself came that late: also a set that takes one press has to have been there at the press.
  await sets('a'); await readAgain(() => { rows = [set('a', { commands: [{ name: 'test', command: 'node a.js --new' }] })]; });
  frame(); frame(); clock += 700;
  await tapLate(...spot('a'), lateBy(300));
  assert.deepEqual(sent, NOTHING, 'seen for 400 ms at the press');
});

test('a press that does not say when it was made is not long enough after anything', async () => {
  for (const [what, stamp] of Object.entries({ none: undefined, nothing: 0, 'not a number': NaN, 'since 1970': 1.79e12, 'from later on': 'later' })) {
    await halfSeen('a');
    await press(...spot('a'), 'touch'); seen(2000);
    await tapLate(...spot('a', ANYWAY), { timeStamp: stamp === 'later' ? clock + 1000 : stamp });
    assert.deepEqual(sent, NOTHING, what);
    clock += SEEN - 1; await ways['screen reader'](ANYWAY);
    assert.deepEqual(sent, NOTHING, `${what}: it sets the time back all the same`);
    seen(); await press(...spot('a', ANYWAY), 'touch');
    assert.deepEqual(sent, ['approve a h-a'], what);
    await unmount(); sent = [];
  }
});

test('a finger still taps when the last command has been seen: that is no second press either', async () => {
  await halfSeen('a');
  const place = spot('a');
  await press(...place, 'touch');
  veil = null;
  for (let n = 1; n <= 12; n++) { for (let ms = 0; ms < 190; ms += 10) frame(10); await settle(); await press(...place, 'touch', nthTap(n)); }
  assert.equal(counts().querySelector('span')!.textContent, '这条命令看完了');
  assert.deepEqual(sent, NOTHING);
  seen(); await press(...place, 'touch');
  assert.deepEqual(sent, ['approve a h-a']);
});

test('an approval that did not go through is asked about anew: one question, one approval', async () => {
  await halfSeen('a');
  await press(...spot('a'), 'touch'); seen(); failing = true;
  await press(...spot('a', ANYWAY), 'touch');
  assert.deepEqual(sent, ['approve a h-a']); assert.match(said(), /没有送到/);
  sent = []; failing = false;
  seen(); await press(...spot('a'), 'touch');
  assert.deepEqual(sent, NOTHING, 'the next press asks again'); assert.equal(said(), asks);
  seen(); await press(...spot('a', ANYWAY), 'touch');
  assert.deepEqual(sent, ['approve a h-a']);
});

test('what was asked about changed: it is asked anew, and that is said', async () => {
  const commands = (...all: string[]) => all.map((command, i) => ({ name: `s${i}`, command }));
  const two = commands('node a.js', 'curl x');
  const others: Record<string, Partial<WorkspaceCommandRequest>> = {
    'one more': { commands: [...two, { name: 's2', command: 'rm -rf .' }] }, 'one less': { commands: two.slice(0, 1) },
    'another one': { commands: commands('node a.js', 'curl y') }, 'another name': { commands: [two[0], { ...two[1], name: 'x' }] }, 'another order': { commands: [two[1], two[0]] },
    'a new record': { id: 'a2', contentHash: 'h-a2', commands: commands('node a.js', 'curl y') },
  };
  for (const [what, over] of Object.entries(others)) {
    textHeight = 114; veil = (_, y) => y > 90 && y < 110;
    rows = [set('a', { commands: two })]; await show(React.createElement(WorkspaceCommandsPanel, { workspacePath: '/w', api })); seen();
    assert.equal(counts().querySelector('span')!.textContent, '共 2 条，其中 2 条还没看过');
    await press(...spot('a', '批准全部 2 条'), 'touch');
    assert.equal(said(), whyNot('not-all-seen', '没有允许', '命令', '仍然批准全部 2 条'));
    // Read again as it was: it goes on.
    await readAgain(() => {}); assert.notEqual(button('a', '仍然批准全部 2 条'), undefined, what);
    await readAgain(() => { rows = [set('a', { commands: two, ...over })]; });
    const n = (over.commands ?? two).length, words = n > 1 ? `批准全部 ${n} 条` : '允许执行';
    assert.equal(said(), whyNot('changed', '没有允许', '命令', words), what);
    // As it was at the first press: that one is forgotten all the same.
    await readAgain(() => { rows = [set('a', { commands: two })]; });
    assert.notEqual(button('a', '批准全部 2 条'), undefined, what);
    await readAgain(() => { rows = [set('a', { commands: two, ...over })]; });
    seen(); await ways['screen reader'](words);
    assert.deepEqual(sent, NOTHING, `${what}: the next press asks`);
    await unmount();
  }
});

test('what was asked about has gone or was decided elsewhere: nothing is left of the question', async () => {
  const other = [{ name: 'test', command: 'node a.js --other' }];
  for (const next of [[], [set('b')], [set('a', { status: 'approved' })], [set('a', { status: 'refused' })], [set('a', { status: 'approved', commands: other })]]) {
    await halfSeen('a', 'b');
    await press(...spot('a'), 'touch'); assert.equal(said(), asks);
    await readAgain(() => { rows = next; });
    assert.equal(said(), '');
    await unmount();
  }
});

test('the question is about one set; and once all has been seen there is none', async () => {
  // Of 70 px, those in the middle are never in sight.
  textHeight = 70; veil = (_, y) => y % 100 > 17 && y % 100 < 21;
  await sets('a', 'b');
  await press(...spot('a'), 'touch'); seen();
  await press(...spot('b'), 'touch'); seen();
  assert.notEqual(button('a', '允许执行'), undefined);
  await press(...spot('a'), 'touch');
  assert.deepEqual(sent, NOTHING, 'asked about the other one since');
  assert.notEqual(button('a', ANYWAY), undefined);
  veil = null; seen(); frame(); await settle();
  assert.equal(counts().querySelector('span')!.textContent, '这条命令看完了');
  assert.notEqual(button('a', '允许执行'), undefined);
  seen(); await press(...spot('a'), 'touch');
  assert.deepEqual(sent, ['approve a h-a']);
});

// ---- One button by itself, which is not off when what it stands for changes ----
async function plain(name = 'one', more: object = {}) {
  const taken: string[] = [], not: string[] = [];
  let rename!: (name: string) => void;
  const Plain = () => {
    const [n, setName] = React.useState(name);
    rename = setName;
    return React.createElement('div', { 'data-focus-place': true, 'data-testid': 'plain' }, React.createElement('button', { type: 'button', ...more, ...agreesTo(n, () => taken.push(n), (why: string) => not.push(why)) }, '允许执行'));
  };
  await show(React.createElement(Plain));
  seen();
  const el = document.documentElement.querySelectorAll('button')[0];
  return { taken, not, el, rename: async (n: string) => { rename(n); await settle(); }, x: 63, y: 172 };
}

test('the focus was moved to what the button stood for then', async () => {
  const p = await plain();
  tabTo(p.el);
  await p.rename('two'); seen();
  assert.equal(document.activeElement === p.el, true);
  await strike('Enter');
  assert.deepEqual([p.taken, p.not], [[], ['focus']]);
});

test('a text that is to be read first and is not there cannot have been read', async () => {
  const p = await plain('one', readFirst);
  await press(p.x, p.y, 'touch');
  assert.deepEqual([p.taken, p.not], [[], ['unread']]);
});

test('between the key going down and coming up it becomes another button', async () => {
  const p = await plain();
  tabTo(p.el);
  keyDown(' '); await p.rename('two'); keyUp(' ');
  p.el.dispatchEvent(new PageEvent('click', { detail: 0 }));
  assert.deepEqual([p.taken, p.not], [[], ['just-changed-key']]);
});

test('anything of the place changes or covers the button: seen anew', async () => {
  const p = await plain();
  const note = document.createElement('i'); note.textContent = 'x';
  (p.el.parentNode as PageElement).insertBefore(note, p.el); seen(100);
  await press(p.x, p.y, 'touch');
  cover = document.createElement('div'); document.body.appendChild(cover); seen();
  document.body.removeChild(cover); cover = null; seen(100);
  await press(p.x, p.y, 'touch');
  assert.deepEqual([p.taken, p.not], [[], ['just-changed', 'just-changed']]);
  seen(); await press(p.x, p.y, 'touch');
  assert.deepEqual(p.taken, ['one']);
});

test('what counts how much was seen may change at any time: nothing begins anew', async () => {
  await sets('a');
  const count = item('a').querySelector('[data-seen-count]')!.querySelector('span')!.querySelector('span')!;
  down(...spot('a'), 'touch'); count.textContent = '这条命令看完了吗'; frame(); await up(...spot('a'), 'touch');
  assert.deepEqual(sent, ['approve a h-a']);
});

test('a press the browser called off is none, and leaves no focus behind', async () => {
  const p = await plain();
  move(300, 300); move(p.x, p.y); down(p.x, p.y);
  assert.equal(document.activeElement === p.el, true);
  pointer('pointercancel', p.x, p.y, 'mouse');
  assert.equal(focusOn(), 'plain');
  p.el.dispatchEvent(new PageEvent('click', { detail: 1 }));
  assert.deepEqual(p.taken, []);
});

test('a key that is still down is no new press, also where the browser does not say that it repeats', async () => {
  await sets('a', 'b');
  tabTo(button('a', '不执行')); keyDown('Enter');
  keyDown('Tab'); allow('b').focus(); keyDown('Enter');
  assert.equal(focusOn(), 'workspace-command-set');
  keyUp('Tab'); keyUp('Enter'); await settle();
  assert.deepEqual(sent, NOTHING);
});

test('the mouse went to a button that was off at the time', async () => {
  await sets('a', 'b');
  held = [];
  const [x, y] = spot('b');
  refresh().dispatchEvent(new PageEvent('click', { detail: 1 })); await settle();
  assert.equal(allow('b').hasAttribute('disabled'), true);
  move(300, 300); move(x, y);
  const all = held; held = null; for (const go of all) go();
  await settle(); seen();
  await press(x, y);
  assert.deepEqual(sent, ['approve b h-b']);
});

test('a finger is as large as the browser says: beside the button by less than that is on it', async () => {
  const p = await plain();
  const at_ = { pointerType: 'touch', clientX: 96 + 6, clientY: p.y, screenX: 102, screenY: p.y, width: 20, height: 20 };
  p.el.dispatchEvent(new PageEvent('pointerdown', { ...at_, buttons: 1 }));
  p.el.dispatchEvent(new PageEvent('pointerup', { ...at_, buttons: 0 }));
  p.el.dispatchEvent(new PageEvent('click', { detail: 1 }));
  assert.deepEqual([p.taken, p.not], [['one'], []]);
});

// ---- The panel with the files of other tools ----
test('a source is ticked only by a press that was meant for it; to untick it is no consent', async () => {
  const source = (id: string, granted = false): ExternalSourceInfo => ({ id, name: `工具 ${id}`, paths: [`~/${id}`], reads: '模型名称', includesSecrets: false, granted }) as unknown as ExternalSourceInfo;
  let sources = [source('a'), source('b'), source('c')];
  const puts: string[] = [];
  const sourceApi = {
    list: async () => ({ sources }),
    set: async (id: string, granted: boolean) => { puts.push(`${id} ${granted}`); sources = sources.map((s) => (String(s.id) === id ? source(id, granted) : s)); return { sources }; },
  };
  const row = (id: string) => document.documentElement.querySelectorAll('label').find((el) => el.textContent.includes(`工具 ${id}`))!;
  await show(React.createElement(ExternalSourcesPanel, { api: sourceApi }));
  const y = 100 + 40;
  seen(SEEN - 1);
  await press(200, y, 'touch');
  assert.deepEqual(puts, NOTHING, 'it has just come up');
  assert.equal(said(), whyNot('just-changed', '没有勾选', '这一项', '工具 a'));
  seen();
  // Under the mouse the page moves on by one row.
  move(300, 5); move(200, y + 100);
  scrolled = 100; seen();
  await press(200, y + 100);
  assert.deepEqual(puts, NOTHING, 'c came to where b was');
  scrolled = 0; seen();
  // On the words, on the box, and with Space: each once.
  move(300, 5); move(200, y); await press(200, y);
  assert.deepEqual(puts, ['a true']);
  assert.equal(said(), '');
  seen();
  tabTo(row('b').querySelector('input')!); await strike(' ');
  assert.deepEqual(puts, ['a true', 'b true']);
  // Unticking needs nothing of this.
  assert.equal(row('a').hasAttribute('data-agrees-to'), false);
  assert.equal(row('c').hasAttribute('data-agrees-to'), true);
});

test('main.tsx loads this before anything that loads heldKeys.ts, which would take keys away first', async () => {
  const { readFileSync } = await import('node:fs');
  const main = readFileSync(join(root, 'src/main.tsx'), 'utf8');
  assert.equal(/^import .*$/m.exec(main)![0].startsWith("import './components/pressOrigin.ts';"), true);
  assert.equal(window !== undefined, true);
});

test('useGuardCooling tracks SEEN cooldown without setTimeout: starts cooling, clears after 2 frames + SEEN, flips at exact guard boundary, re-cools on press or blur', async () => {
  let agreed = 0;
  let refused = 0;
  const Guarded: React.FC = () => {
    const cooling = useGuardCooling('cool-test');
    return React.createElement(
      'div',
      { 'data-focus-place': '' },
      React.createElement(
        'button',
        {
          type: 'button',
          'aria-disabled': cooling || undefined,
          ...agreesTo(
            'cool-test',
            (waited: boolean) => {
              if (!waited) { refused++; return false; }
              agreed++;
              return true;
            },
            () => { refused++; },
          ),
        },
        '确认操作',
        cooling ? React.createElement('span', { 'data-seen-count': '' }, '（请稍候）') : null,
      ),
    );
  };
  await show(React.createElement(Guarded));
  const btn = document.documentElement.querySelector('button')!;
  const b = btn.getBoundingClientRect();
  const cx = b.left + b.width / 2, cy = b.top + b.height / 2;
  assert.equal(btn.getAttribute('aria-disabled'), 'true', 'starts cooling on mount');
  assert.equal(btn.hasAttribute('disabled'), false, 'never uses HTML disabled for cooldown');
  frame();
  frame();
  await settle();
  assert.equal(btn.getAttribute('aria-disabled'), 'true', 'still cooling right after 2 frames (0ms < SEEN)');
  // Move pointer away then onto the button so only the SEEN boundary decides acceptance.
  move(5, 5);
  move(cx, cy);
  frame(SEEN - 1);
  await settle();
  assert.equal(btn.getAttribute('aria-disabled'), 'true', 'still cooling at SEEN - 1 ms');
  // Boundary - 1 ms: display says cooling AND guard rejects the press.
  await press(cx, cy);
  assert.equal(agreed, 0, 'guard rejects at SEEN - 1 ms');
  assert.equal(refused, 1, 'refusal recorded at SEEN - 1 ms');
  assert.equal(btn.getAttribute('aria-disabled'), 'true', 're-cools immediately after the rejected press');
  // Wait SEEN - 1 ms after that press: still cooling.
  frame(SEEN - 1);
  await settle();
  assert.equal(btn.getAttribute('aria-disabled'), 'true', 'still cooling at SEEN - 1 ms after press');
  // Advance 1 ms to exact SEEN boundary: display clears AND guard accepts on the same millisecond.
  frame(1);
  await settle();
  assert.equal(btn.getAttribute('aria-disabled'), null, 'clears at exact SEEN boundary');
  await press(cx, cy);
  assert.equal(agreed, 1, 'guard accepts at exact SEEN boundary');
  assert.equal(btn.getAttribute('aria-disabled'), 'true', 're-cools immediately after accepted press');
  frame(SEEN);
  await settle();
  assert.equal(btn.getAttribute('aria-disabled'), null, 'clears again after SEEN');
  // Window blur re-cools immediately; returning to front requires 2 frames + SEEN again.
  focused = false;
  window.dispatchEvent(new PageEvent('blur'));
  await settle();
  assert.equal(btn.getAttribute('aria-disabled'), 'true', 're-cools immediately on window blur');
  focused = true;
  window.dispatchEvent(new PageEvent('focus'));
  frame();
  frame();
  frame(SEEN - 1);
  await settle();
  assert.equal(btn.getAttribute('aria-disabled'), 'true', 'still cooling at SEEN - 1 ms after window focus');
  frame(1);
  await settle();
  assert.equal(btn.getAttribute('aria-disabled'), null, 'clears at SEEN after window focus');
});
