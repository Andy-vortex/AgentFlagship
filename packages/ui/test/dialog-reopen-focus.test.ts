// WERR2: reopening a shared Dialog before the previous close's return-focus animation frame runs
// must cancel that stale frame so focus stays inside the reopened dialog instead of jumping back to
// the opener. Closing without reopening must still return focus to the opener on that frame.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import { openMiniPage } from './fixtures/miniPage.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root,
  configFile: false,
  logLevel: 'error',
  esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null },
  optimizeDeps: { noDiscovery: true, include: [] },
});

const { window, document } = openMiniPage();

// Manual animation-frame queue so tests can reopen a Dialog strictly before the close frame fires.
let nextFrameId = 1;
const pendingFrames = new Map<number, (now: number) => void>();
const manualRaf = (cb: (now: number) => void) => {
  const id = nextFrameId++;
  pendingFrames.set(id, cb);
  return id;
};
const manualCancelRaf = (id: number) => {
  pendingFrames.delete(id);
};
Object.assign(window, {
  requestAnimationFrame: manualRaf,
  cancelAnimationFrame: manualCancelRaf,
  matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {} }),
});
Object.assign(globalThis, { requestAnimationFrame: manualRaf, cancelAnimationFrame: manualCancelRaf });

function flushFrames() {
  const batch = [...pendingFrames.entries()];
  pendingFrames.clear();
  for (const [, cb] of batch) cb(performance.now());
}

/** Lets React commit without running any queued requestAnimationFrame callbacks. */
async function flushReact() {
  for (let n = 0; n < 3; n++) await new Promise((done) => setTimeout(done, 2));
}

const { createRoot } = await import('react-dom/client');
const { Dialog } = await vite.ssrLoadModule('/src/components/Dialog.tsx');

const h = React.createElement;
const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);

function renderHarness(open: boolean) {
  app.render(
    h(
      'div',
      null,
      h('button', { id: 'opener', type: 'button' }, '打开'),
      h(
        Dialog,
        { open, onClose: () => {}, title: '测试弹层', testId: 'test-dialog' },
        h('button', { id: 'inside-btn', type: 'button' }, '弹层内按钮'),
      ),
    ),
  );
}

const focusedId = () => document.activeElement.getAttribute('id');

after(async () => {
  app.unmount();
  await flushReact();
  pendingFrames.clear();
  await vite.close();
});

test('reopening Dialog before its close rAF runs keeps focus inside instead of returning it to the opener', async () => {
  renderHarness(false);
  await flushReact();
  const opener = document.getElementById('opener');
  assert.ok(opener);

  // 1. Open from opener -> focus moves inside the dialog.
  opener.focus();
  assert.equal(focusedId(), 'opener');
  renderHarness(true);
  await flushReact();
  assert.equal(focusedId(), 'inside-btn');

  // 2. Close -> schedules the return-focus frame, not flushed yet.
  pendingFrames.clear();
  renderHarness(false);
  await flushReact();
  assert.ok(pendingFrames.size >= 1, 'closing Dialog should schedule a return-focus animation frame');

  // 3. Reopen before that frame runs -> focus moves back inside the dialog.
  renderHarness(true);
  await flushReact();
  assert.equal(focusedId(), 'inside-btn');

  // 4. Flush the frame(s) -> stale close frame must NOT steal focus back to opener.
  flushFrames();
  assert.equal(focusedId(), 'inside-btn');

  // Clean up for next test.
  renderHarness(false);
  await flushReact();
  flushFrames();
});

test('control: closing Dialog without reopening returns focus to the opener on the next frame', async () => {
  renderHarness(false);
  await flushReact();
  const opener = document.getElementById('opener');
  assert.ok(opener);

  opener.focus();
  assert.equal(focusedId(), 'opener');
  renderHarness(true);
  await flushReact();
  assert.equal(focusedId(), 'inside-btn');

  pendingFrames.clear();
  renderHarness(false);
  await flushReact();
  assert.ok(pendingFrames.size >= 1, 'closing Dialog should schedule a return-focus animation frame');
  flushFrames();
  assert.equal(focusedId(), 'opener');
});
