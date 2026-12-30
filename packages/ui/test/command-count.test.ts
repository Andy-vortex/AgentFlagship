// How many commands of a set have not been in sight (components/CommandCount.tsx), mounted by React on the small page of
// fixtures/miniPage.ts with a layout: 200 commands of 20 px each, in a place 100 px high that scrolls. Frames are drawn by hand.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import { PageElement, openMiniPage, settle } from './fixtures/miniPage.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const { window, document } = openMiniPage();
let frames: (() => void)[] = [];
let scrolled = 0, height = 20, covered = false, focused = true;
/** From where to where, on the screen, nothing lies over it. */
let under = [0, 1000];
const lines = () => document.documentElement.querySelectorAll('[data-one-command]');
PageElement.prototype.getBoundingClientRect = function (this: PageElement) {
  const at = lines().indexOf(this);
  const [top, tall] = this.hasAttribute('data-scrolls') ? [50, 100] : at < 0 ? [50 - scrolled, height * lines().length] : [50 - scrolled + at * height, height];
  return { x: 0, y: top, left: 0, right: 500, width: 500, top, bottom: top + tall, height: tall };
};
Object.assign(document, { hasFocus: () => focused, elementFromPoint: (_: number, y: number) => (covered || y < under[0] || y > under[1] ? document.body : document.documentElement.querySelector('pre')) });
Object.assign(window, { innerHeight: 1000 });
Object.defineProperty(PageElement.prototype, 'parentElement', { configurable: true, get(this: PageElement) { return this.parentNode instanceof PageElement ? this.parentNode : null; } });
Object.assign(globalThis, {
  requestAnimationFrame: (run: () => void) => frames.push(run), cancelAnimationFrame: () => { frames = []; },
  getComputedStyle: (el: PageElement) => ({ overflowY: el.hasAttribute('data-scrolls') ? 'auto' : 'visible' }),
});
const { createRoot } = await import('react-dom/client');
let clock = 1000;
performance.now = () => clock;
const { SEEN } = await vite.ssrLoadModule('/src/components/pressOrigin.ts');
const { CommandCount, oneCommand, withStretch } = await vite.ssrLoadModule('/src/components/CommandCount.tsx');

const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
async function show(words: string[]) {
  app.render(React.createElement('div', { 'data-scrolls': '' }, React.createElement('div', { 'data-focus-place': '' },
    React.createElement('pre', { 'data-agreed-text': '' }, words.map((word, i) => React.createElement('span', { key: i, ...oneCommand }, word))),
    React.createElement(CommandCount, { count: words.length, words: words.join('\n'), asked: false, button: () => null }))));
  await settle();
}
/** Scrolled there and drawn, and drawn again `ms` later. */
async function to(y: number, ms = SEEN) {
  scrolled = y;
  for (const wait of [16, ms]) { clock += wait; for (const run of frames.splice(0)) run(); }
  await settle();
}
const line = () => document.documentElement.querySelector('[data-testid="workspace-command-count"]')!;
const says = () => line().textContent;
const commands = (name = 's') => Array.from({ length: 200 }, (_, i) => `${name}${i}: echo ${i}`);
const many = commands();

test('what was jumped over has not been in sight, and each one counts only when all of it has', async () => {
  await show(many);
  assert.equal(says(), '共 200 条，其中 200 条还没看过');
  await to(0);
  assert.equal(says(), '共 200 条，其中 195 条还没看过', 'five are in sight');
  await to(3900);
  assert.equal(says(), '共 200 条，其中 190 条还没看过', 'the end; what is between was never shown');
  await to(1010);
  assert.equal(says(), '共 200 条，其中 186 条还没看过', 'half a command at the top and at the bottom does not count');
  await to(1000);
  assert.equal(says(), '共 200 条，其中 185 条还没看过', 'its other half has been in sight too');
  covered = true; await to(2000);
  assert.equal(says(), '共 200 条，其中 185 条还没看过', 'under something else');
  covered = false; Object.assign(document, { visibilityState: 'hidden' }); await to(2000);
  assert.equal(says(), '共 200 条，其中 185 条还没看过', 'behind');
  Object.assign(document, { visibilityState: 'visible' });
  for (let y = 0; y <= 3900; y += 100) await to(y);
  assert.equal(says(), '共 200 条，都看过了');
  assert.equal(frames.length, 0, 'nothing is looked at any more');
});

test('what only passes by has not been seen; every part has to stay', async () => {
  await show(commands('p'));
  for (let y = 0; y <= 3900; y += 20) await to(y, 16);
  assert.equal(says(), '共 200 条，其中 200 条还没看过', 'scrolled through at once');
  await to(0, SEEN - 16);
  assert.equal(says(), '共 200 条，其中 200 条还没看过');
  await to(10, 20);
  assert.equal(says(), '共 200 条，其中 196 条还没看过', 'four stayed all the time, the first one went half');
  await to(500); covered = true; await to(500, 16); covered = false; await to(500, SEEN - 40);
  assert.equal(says(), '共 200 条，其中 191 条还没看过', 'counted before it was covered');
  await to(700, 200); covered = true; await to(700, 16); covered = false; await to(700, SEEN - 40);
  assert.equal(says(), '共 200 条，其中 191 条还没看过', 'covered for a moment: from the beginning again');
  await to(900, 200); focused = false; await to(900); focused = true; await to(900, SEEN - 40);
  assert.equal(says(), '共 200 条，其中 191 条还没看过', 'the window was behind another one');
  await to(900, 40);
  assert.equal(says(), '共 200 条，其中 186 条还没看过');
});

test('what lies over the top or the end of the place hides what is under it', async () => {
  await show(commands('t'));
  under = [82, 118]; await to(0);
  assert.equal(says(), '共 200 条，其中 199 条还没看过', 'from 82 to 118: one whole command of 20 px');
  under = [71, 109]; await to(0);
  assert.equal(says(), '共 200 条，其中 198 条还没看过', 'from 71 to 109: the one before it, to the pixel');
  under = [0, 1000]; await to(0);
  assert.equal(says(), '共 200 条，其中 195 条还没看过');
});

test('the text is drawn anew at another width: what was in sight is measured anew', async () => {
  await show(commands('w'));
  await to(0, 200); height = 40; await to(0, 200); await to(0, 200);
  assert.equal(says(), '共 200 条，其中 200 条还没看过', 'the same place for 600 ms, but other rows');
  await to(0); height = 20;
  assert.equal(says(), '共 200 条，其中 198 条还没看过');
  await to(0);
  assert.equal(says(), '共 200 条，其中 195 条还没看过', 'five smaller ones, from and to the same place as the two before');
});

test('an icon says it too, another one each way', async () => {
  const icon = () => line().querySelectorAll('path').map((p) => p.getAttribute('d')).join();
  await show(commands('i').slice(0, 5));
  const before = icon(); assert.ok(before);
  await to(0);
  assert.ok(icon()); assert.notEqual(icon(), before);
});

test('other commands have not been in sight', async () => {
  await show([...many.slice(0, 5)]); await to(0);
  assert.equal(says(), '共 5 条，都看过了');
  await show(['s0: rm -rf .', ...many.slice(1, 5)]);
  assert.equal(says(), '共 5 条，其中 5 条还没看过');
});

test('one long command counts when every part of it has been in sight', async () => {
  height = 1000;
  await show(['test: ' + 'x'.repeat(9000)]);
  await to(0); await to(900);
  assert.equal(says(), '这条命令还没看完', 'its beginning and its end only');
  for (let y = 100; y < 900; y += 100) await to(y);
  assert.equal(says(), '这条命令看完了');
});

test('while no text is followed, nothing is known to have been seen', async () => {
  height = 20;
  let leftNow: () => number = () => 0;
  const button = (_: number, now: () => number) => { leftNow = now; return null; };
  const count = (key: string, text: boolean) => React.createElement('div', { key, 'data-focus-place': '' },
    text && React.createElement('pre', { 'data-agreed-text': '' }, React.createElement('span', oneCommand, 'a')),
    React.createElement(CommandCount, { count: 1, words: 'a', asked: false, button }));
  app.render(count('no text', false)); await settle(); await to(0);
  assert.ok(leftNow() > 0, 'there is no text');
  app.render(count('a text', true)); await settle(); await to(0);
  assert.equal(leftNow(), 0, 'it has been in sight');
  const before = leftNow;
  app.render(null); await settle();
  assert.ok(before() > 0, 'it has gone');
  app.unmount(); await settle();
});

test('stretches that touch become one', () => {
  assert.deepEqual(withStretch(withStretch([], 0, 0.2), 0.5, 1), [[0, 0.2], [0.5, 1]]);
  assert.deepEqual(withStretch([[0, 0.2], [0.5, 1]], 0.2, 0.6), [[0, 1]]);
});
