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
let scrolled = 0, height = 20, covered = false;
const lines = () => document.documentElement.querySelectorAll('[data-one-command]');
PageElement.prototype.getBoundingClientRect = function (this: PageElement) {
  const at = lines().indexOf(this);
  const [top, tall] = this.hasAttribute('data-scrolls') ? [50, 100] : at < 0 ? [50 - scrolled, height * lines().length] : [50 - scrolled + at * height, height];
  return { x: 0, y: top, left: 0, right: 500, width: 500, top, bottom: top + tall, height: tall };
};
Object.assign(document, { elementFromPoint: () => (covered ? document.body : document.documentElement.querySelector('pre')) });
Object.assign(window, { innerHeight: 1000 });
Object.defineProperty(PageElement.prototype, 'parentElement', { configurable: true, get(this: PageElement) { return this.parentNode instanceof PageElement ? this.parentNode : null; } });
Object.assign(globalThis, {
  requestAnimationFrame: (run: () => void) => frames.push(run), cancelAnimationFrame: () => { frames = []; },
  getComputedStyle: (el: PageElement) => ({ overflowY: el.hasAttribute('data-scrolls') ? 'auto' : 'visible' }),
});
const { createRoot } = await import('react-dom/client');
const { CommandCount, oneCommand, withStretch } = await vite.ssrLoadModule('/src/components/CommandCount.tsx');

const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
async function show(words: string[]) {
  app.render(React.createElement('div', { 'data-scrolls': '' }, React.createElement('div', { 'data-focus-place': '' },
    React.createElement('pre', { 'data-agreed-text': '' }, words.map((word, i) => React.createElement('span', { key: i, ...oneCommand }, word))),
    React.createElement(CommandCount, { count: words.length, words: words.join('\n') }))));
  await settle();
}
/** Scrolled there, and drawn. */
async function to(y: number) {
  scrolled = y;
  for (const run of frames.splice(0)) run();
  await settle();
}
const says = () => document.documentElement.querySelector('[data-testid="workspace-command-count"]')!.textContent;
const many = Array.from({ length: 200 }, (_, i) => `s${i}: echo ${i}`);

test('what was jumped over has not been in sight, and each one counts only when all of it has', async () => {
  await show(many);
  assert.equal(says(), '共 200 条命令，还有 200 条没完整滚到过。');
  await to(0);
  assert.equal(says(), '共 200 条命令，还有 195 条没完整滚到过。', 'five are in sight');
  await to(3900);
  assert.equal(says(), '共 200 条命令，还有 190 条没完整滚到过。', 'the end; what is between was never shown');
  await to(1010);
  assert.equal(says(), '共 200 条命令，还有 186 条没完整滚到过。', 'half a command at the top and at the bottom does not count');
  await to(1000);
  assert.equal(says(), '共 200 条命令，还有 185 条没完整滚到过。', 'its other half has been in sight too');
  covered = true; await to(2000);
  assert.equal(says(), '共 200 条命令，还有 185 条没完整滚到过。', 'under something else');
  covered = false; Object.assign(document, { visibilityState: 'hidden' }); await to(2000);
  assert.equal(says(), '共 200 条命令，还有 185 条没完整滚到过。', 'behind');
  Object.assign(document, { visibilityState: 'visible' });
  for (let y = 0; y <= 3900; y += 100) await to(y);
  assert.equal(says(), '共 200 条命令，都完整露出过了。');
  assert.equal(frames.length, 0, 'nothing is looked at any more');
});

test('other commands have not been in sight', async () => {
  await show([...many.slice(0, 5)]); await to(0);
  assert.equal(says(), '共 5 条命令，都完整露出过了。');
  await show(['s0: rm -rf .', ...many.slice(1, 5)]);
  assert.equal(says(), '共 5 条命令，还有 5 条没完整滚到过。');
});

test('one long command counts when every part of it has been in sight', async () => {
  height = 1000;
  await show(['test: ' + 'x'.repeat(9000)]);
  await to(0); await to(900);
  assert.equal(says(), '共 1 条命令，还有 1 条没完整滚到过。', 'its beginning and its end only');
  for (let y = 100; y < 900; y += 100) await to(y);
  assert.equal(says(), '共 1 条命令，都完整露出过了。');
  app.unmount(); await settle();
});

test('stretches that touch become one', () => {
  assert.deepEqual(withStretch(withStretch([], 0, 0.2), 0.5, 1), [[0, 0.2], [0.5, 1]]);
  assert.deepEqual(withStretch([[0, 0.2], [0.5, 1]], 0.2, 0.6), [[0, 1]]);
});
