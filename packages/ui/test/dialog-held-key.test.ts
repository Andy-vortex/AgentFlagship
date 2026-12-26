// Block DM1: a key that is still down when a dialog closes presses nothing where the focus goes back to. The real Dialog,
// and the real keys of the page (components/heldKeys.ts), mounted by React on
// the small page of fixtures/miniPage.ts. The same in a browser, on the real app: scripts/held_key_checks.py.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, beforeEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React, { useState } from 'react';
import { PageElement, PageEvent, User, openMiniPage, settle } from './fixtures/miniPage.ts';
import { createPressGate } from '../src/components/world/pressGate.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
const { window, document } = openMiniPage();
const { createRoot } = await import('react-dom/client');
const { Dialog } = await vite.ssrLoadModule('/src/components/Dialog.tsx');
const { usePressGate } = await vite.ssrLoadModule('/src/components/world/usePressGate.ts');

const h = React.createElement;
let clicks: Record<string, number> = {};
let openDialog: (open: boolean) => void = () => {};
const count = (name: string) => () => { clicks[name] = (clicks[name] ?? 0) + 1; };

/** The plan card's button, the button that opens the dialog, the dialog, and a corner with the shop's own rule. */
function Page() {
  const [open, setOpen] = useState(false);
  openDialog = setOpen;
  const shop = React.useRef<HTMLDivElement>(null);
  usePressGate(shop);
  return h('div', null,
    h('button', { id: 'approve', onClick: count('approve') }, '确认方案，立即派发'),
    h('button', { id: 'opener', onClick: () => { count('opener')(); setOpen(true); } }, '打开'),
    h('div', { ref: shop }, h('button', { id: 'buy', onClick: count('buy') }, '确认购买')),
    h(Dialog, { open, onClose: () => setOpen(false), title: '窗口' }, h('button', { id: 'cancel', onClick: () => { count('cancel')(); setOpen(false); } }, '取消')));
}

const container = document.createElement('div');
document.body.appendChild(container);
const form = document.createElement('form');
const area = document.createElement('textarea');
const line = document.createElement('input');
area.setAttribute('id', 'area');
line.setAttribute('id', 'line');
form.addEventListener('submit', count('submit'));
for (const field of [area, line]) form.appendChild(field);
document.body.appendChild(form);
const app = createRoot(container as unknown as Element);
app.render(h(Page));
await settle();
after(async () => { app.unmount(); await settle(); await vite.close(); });

const user = new User();
const get = (id: string): PageElement => {
  const el = document.querySelector(`[id="${id}"]`);
  assert.ok(el, id);
  return el;
};
/**
 * The id of what has the focus. Never hand an element itself to assert: when it fails, node writes out the whole page and
 * all of React behind it to show the difference, and that takes hundreds of GB.
 */
const focused = () => document.activeElement.getAttribute('id');
const isOpen = () => !!document.querySelector('[role="dialog"]');
/** The dialog comes up (a shortcut, the desktop's menu) while `from` has the focus; the focus goes in to 取消. */
async function openFrom(from: PageElement) {
  from.focus();
  openDialog(true);
  await settle();
  assert.equal(focused(), 'cancel', 'the focus is in the dialog');
}
const SAYS = [true, false];

beforeEach(async () => {
  for (const key of ['Enter', ' ', 'Escape']) await user.up(key);
  openDialog(false);
  await settle();
  clicks = {};
  area.value = '';
});

for (const says of SAYS) {
  const how = says ? 'repeats that say so' : 'repeats that do not say so';

  test(`Enter held on 取消 closes the dialog and presses nothing behind it: ${how}`, async () => {
    await openFrom(get('approve'));
    await user.down('Enter');
    assert.equal(isOpen(), false);
    assert.equal(focused(), 'approve', 'the focus went back');
    await user.keep('Enter', says);
    assert.deepEqual(clicks, { cancel: 1 });
    await user.up('Enter');
    await user.tap('Enter');
    assert.deepEqual(clicks, { cancel: 1, approve: 1 }, 'let go and pressed again: once');
  });

  test(`Space down while the dialog is closed otherwise presses nothing behind it, when it comes up neither: ${how}`, async () => {
    await openFrom(get('approve'));
    await user.down(' ');
    openDialog(false);
    await settle();
    assert.equal(focused(), 'approve');
    await user.keep(' ', says);
    await user.up(' ');
    assert.deepEqual(clicks, {});
    await user.tap(' ');
    assert.deepEqual(clicks, { approve: 1 });
  });

  test(`the focus goes back to a field: a held Enter writes no line and sends no form: ${how}`, async () => {
    for (const field of [area, line]) {
      await openFrom(field);
      await user.down('Enter');
      assert.equal(focused(), field.getAttribute('id'));
      await user.keep('Enter', says);
      await user.up('Enter');
      assert.deepEqual([area.value, clicks.submit], ['', undefined]);
    }
    area.focus();
    await user.tap('Enter');
    assert.equal(area.value, '\n', 'pressed again: a line');
    await user.down('Enter');
    await user.keep('Enter', says, 3);
    assert.equal(area.value, '\n'.repeat(5), 'a key held in the field itself keeps its repeats');
    await user.up('Enter');
    line.focus();
    await user.tap('Enter');
    assert.equal(clicks.submit, 1);
  });

  test(`a press that is still down cannot press the same button again after the dialog is gone: ${how}`, async () => {
    get('opener').focus();
    await user.down('Enter');
    assert.equal(isOpen(), true);
    openDialog(false);
    await settle();
    assert.equal(focused(), 'opener', 'back where the key went down');
    await user.keep('Enter', says);
    assert.deepEqual([clicks, isOpen()], [{ opener: 1 }, false]);
    await user.up('Enter');
  });

  test(`held in a field while a dialog comes and goes over it, a key writes nothing more: ${how}`, async () => {
    area.focus();
    await user.down('Enter');
    openDialog(true);
    await settle();
    openDialog(false);
    await settle();
    assert.equal(focused(), 'area', 'back where the key went down');
    await user.keep('Enter', says);
    assert.equal(area.value, '\n');
    await user.up('Enter');
    await user.tap('Enter');
    assert.equal(area.value, '\n\n');
  });

  test(`the key that opens a dialog does not close it, and a button is pressed once by one press: ${how}`, async () => {
    get('opener').focus();
    await user.down('Enter');
    await user.keep('Enter', says);
    assert.deepEqual([clicks, isOpen()], [{ opener: 1 }, true]);
    await user.up('Enter');
    await user.tap('Enter');
    assert.deepEqual([clicks, isOpen()], [{ opener: 1, cancel: 1 }, false]);
    get('approve').focus();
    await user.down('Enter');
    await user.keep('Enter', says);
    assert.equal(clicks.approve, 1);
  });

  test(`Escape held closes the dialog and is not heard behind it: ${how}`, async () => {
    let heard = 0;
    const hear = (e: PageEvent) => { if (e.key === 'Escape') heard++; };
    document.addEventListener('keydown', hear);
    await openFrom(get('approve'));
    await user.down('Escape');
    assert.equal(isOpen(), false);
    heard = 0;
    await user.keep('Escape', says);
    assert.equal(heard, 0);
    await user.up('Escape');
    await user.tap('Escape');
    assert.equal(heard, 1);
    document.removeEventListener('keydown', hear);
  });
}

test('closed with the mouse and no key down: the very next Enter and Space count', async () => {
  for (const key of ['Enter', ' ']) {
    clicks = {};
    await openFrom(get('approve'));
    await user.mouse(get('cancel'));
    assert.equal(focused(), 'approve');
    await user.tap(key);
    assert.deepEqual(clicks, { cancel: 1, approve: 1 });
  }
  await openFrom(area);
  await user.mouse(get('cancel'));
  await user.tap('Enter');
  assert.equal(area.value, '\n');
});

test('a key let go where the page cannot hear it costs no press: another window, or ⌘ on a Mac', async () => {
  await openFrom(get('approve'));
  await user.down('Enter');
  window.dispatchEvent(new PageEvent('blur'));
  await user.keep('Enter', true);
  assert.deepEqual(clicks, { cancel: 1 }, 'still held when the page is back: it says that it repeats');
  window.dispatchEvent(new PageEvent('blur'));
  await user.down('Enter');
  assert.deepEqual(clicks, { cancel: 1, approve: 1 });
  await user.up('Enter');

  await openFrom(get('approve'));
  await user.down('Enter', { metaKey: true });
  await user.up('Meta');
  await user.tap('Enter');
  assert.deepEqual(clicks, { cancel: 2, approve: 2 });
});

test('a key held since before the page heard of it does nothing; keys made by a script are nobody’s', async () => {
  get('approve').focus();
  await user.keep('Enter', true);
  assert.deepEqual(clicks, {});
  await user.up('Enter');
  await user.down('Enter', { isTrusted: false });
  await user.tap('Enter');
  assert.deepEqual(clicks, { approve: 1 });
});

test('the shop asks the same keys: held from outside, or with another key down, nothing is bought', async () => {
  await openFrom(get('buy'));
  await user.down('Enter');
  assert.equal(focused(), 'buy');
  await user.keep('Enter', false);
  await user.down(' ');
  await user.up(' ');
  assert.deepEqual(clicks, { cancel: 1 });
  await user.up('Enter');
  await user.tap('Enter');
  assert.deepEqual(clicks, { cancel: 1, buy: 1 });
});

test('the state of a press: new, still the same, spent when the focus moved on or a dialog closed', () => {
  const gate = createPressGate<string>();
  gate.down('Enter', false, 'a');
  assert.equal(gate.state('Enter'), 'new');
  gate.down('Enter', false, 'a');
  assert.equal(gate.state('Enter'), 'again');
  gate.down('Enter', false, 'b');
  gate.down('Enter', false, 'a');
  assert.equal(gate.state('Enter'), 'spent', 'also when the focus comes back');
  gate.up('Enter', 'a');
  assert.equal(gate.state('Enter'), null);
  gate.spend();
  gate.down('Enter', false, 'a');
  assert.equal(gate.state('Enter'), 'new', 'nothing was down');
  gate.down('Escape', false, 'a');
  assert.equal(gate.down(' ', false, 'a'), false, 'Enter is down');
  gate.up('Enter', 'a');
  gate.up(' ', 'a');
  assert.equal(gate.down(' ', false, 'a'), true, 'Escape is no key that presses');
});
