// Block HK1: held down, a shortcut of the whole app runs once, until its key comes up. The real hook that App mounts
// (components/appShortcuts.ts) on the small page of fixtures/miniPage.ts with the page's real keys (components/heldKeys.ts).
// The same in a browser, with the whole app and Escape as well: scripts/held_form_checks.py.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { after, afterEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import { PageEvent, User, openMiniPage, settle } from './fixtures/miniPage.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true, writable: true, value: { getItem: () => null, setItem() {}, removeItem() {}, clear() {} },
});
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
const load = (path: string) => vite.ssrLoadModule(path);
const { PROTOCOL_VERSION } = await vite.ssrLoadModule('@agent-office/shared');
const { useOfficeStore } = await load('/src/store/useOfficeStore.ts');
const { window, document } = openMiniPage();
const { createRoot } = await import('react-dom/client');
const { useAppShortcuts, shortcutAction } = await load('/src/components/appShortcuts.ts');
const { setKernelSession } = await load('/src/api/session.ts');
setKernelSession('A'.repeat(43));

/** What was done, in order. A new conversation is counted where it is asked for: at the kernel. */
let done: string[] = [];
const session = { id: 's', title: '', workspacePath: '/w', supervisorAgentId: 'claude', requirePlanApproval: true, createdAt: 1, updatedAt: 1, status: 'IDLE' };
Object.assign(globalThis, {
  fetch: async (path: string, init: RequestInit = {}) => {
    if (init.method === 'POST' && path.startsWith('/api/sessions')) done.push('new-session');
    if (path === '/api/health') return Response.json({ ok: true, protocolVersion: PROTOCOL_VERSION });
    return new Response(JSON.stringify({ session, messages: [], threads: [], memories: [], attachments: [] }), { headers: { 'Content-Type': 'application/json' } });
  },
});
const says = (name: string) => () => { done.push(name); };
useOfficeStore.setState({ toggleCommandPalette: says('command-palette'), toggleLeftRail: says('toggle-sidebar'), toggleInspector: says('toggle-inspector'), openSettings: says('open-settings') });

let menu: (action: string) => void = () => {};
const desktop = (on: boolean) => { window.agentOfficeDesktop = on ? { platform: 'win32', onMenuAction: (hear: typeof menu) => { menu = hear; return () => {}; } } : undefined; };
const Shortcuts = () => { useAppShortcuts(says('open-workspace')); return React.createElement('input', { id: 'field' }); };
const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
const turn = async () => { for (let n = 0; n < 8; n++) await new Promise((go) => setImmediate(go)); };
const user = new User(turn);
let mounted = 0;
async function open(on: boolean) {
  desktop(on);
  app.render(React.createElement(Shortcuts, { key: mounted++ }));
  await settle();
  document.querySelector('[id="field"]')!.focus();
  done = [];
}
afterEach(async () => { window.dispatchEvent(new PageEvent('blur')); app.render(null); await settle(); });
after(async () => { app.unmount(); await settle(); await vite.close(); });

type Keys = { key: string; code: string; ctrlKey?: boolean; metaKey?: boolean; shiftKey?: boolean };
const CHORDS: { action: string; desktop: boolean; keys: Keys }[] = [
  { action: 'new-session', desktop: false, keys: { key: 'N', code: 'KeyN', shiftKey: true } },
  { action: 'new-session', desktop: true, keys: { key: 'n', code: 'KeyN' } },
  { action: 'command-palette', desktop: false, keys: { key: 'k', code: 'KeyK' } },
  { action: 'toggle-sidebar', desktop: false, keys: { key: 'b', code: 'KeyB' } },
  { action: 'toggle-inspector', desktop: false, keys: { key: 'j', code: 'KeyJ' } },
  { action: 'open-settings', desktop: false, keys: { key: ',', code: 'Comma' } },
  { action: 'open-workspace', desktop: true, keys: { key: 'o', code: 'KeyO' } },
];

for (const chord of CHORDS) {
  test(`held, ${chord.desktop ? 'desktop ' : ''}Ctrl+${chord.keys.shiftKey ? 'Shift+' : ''}${chord.keys.key.toUpperCase()} does ${chord.action} once, and again when pressed again`, async () => {
    for (const repeat of [true, false]) {
      await open(chord.desktop);
      let left = 0;
      const hear = (e: PageEvent) => { if (!e.defaultPrevented) left += 1; };
      window.addEventListener('keydown', hear);
      const { key, ...more } = { ...chord.keys, ctrlKey: true };
      await user.down(key, more);
      for (let n = 0; n < 14; n++) await user.down(key, { ...more, repeat });
      assert.deepEqual(done, [chord.action], `15 keydowns, repeats that ${repeat ? 'say so' : 'do not say so'}`);
      assert.equal(left, 0, 'none of them is left to the browser or the desktop menu');
      await user.up(key, { code: more.code });
      await user.down(key, more);
      assert.deepEqual(done, [chord.action, chord.action], 'pressed again');
      await user.up(key, { code: more.code });
      window.removeEventListener('keydown', hear);
    }
  });
}

test('one press stays one press: Shift let go under it, a letter that was being typed, a key that came up unheard', async () => {
  await open(true);
  await user.down('N', { code: 'KeyN', ctrlKey: true, shiftKey: true });
  await user.down('n', { code: 'KeyN', ctrlKey: true });
  assert.deepEqual(done, ['new-session'], 'Shift let go');
  await user.up('n', { code: 'KeyN' });

  done = [];
  await user.down('n', { code: 'KeyN' });
  await user.down('n', { code: 'KeyN', ctrlKey: true });
  assert.deepEqual(done, [], 'Ctrl added to a letter that is held');
  await user.up('n', { code: 'KeyN' });

  // The window lost the keyboard: the next press counts, a repeat of the old one does not.
  await user.down('n', { code: 'KeyN', ctrlKey: true });
  window.dispatchEvent(new PageEvent('blur'));
  await user.down('n', { code: 'KeyN', ctrlKey: true, repeat: true });
  assert.deepEqual(done, ['new-session'], 'held on over the loss');
  window.dispatchEvent(new PageEvent('blur'));
  await user.down('n', { code: 'KeyN', ctrlKey: true });
  assert.deepEqual(done, ['new-session', 'new-session'], 'pressed again after it');
  await user.up('n', { code: 'KeyN' });

  // macOS never says that N came up while ⌘ was down.
  done = [];
  for (let n = 0; n < 2; n++) {
    await user.down('n', { code: 'KeyN', metaKey: true });
    await user.down('n', { code: 'KeyN', metaKey: true, repeat: true });
  }
  assert.deepEqual(done, ['new-session', 'new-session'], 'two presses with ⌘ held');
  await user.up('Meta');

  // Enter held somewhere does not stand in the way of a shortcut.
  done = [];
  await user.down('Enter', { code: 'Enter' });
  await user.down('k', { code: 'KeyK', ctrlKey: true });
  assert.deepEqual(done, ['command-palette']);
  await user.up('k', { code: 'KeyK' });
  await user.up('Enter', { code: 'Enter' });
});

test('the desktop menu does the same six things, once a click', async () => {
  await open(true);
  const all = [...new Set(CHORDS.map((c) => c.action))];
  for (const action of all) { menu(action); menu(action); }
  await turn();
  assert.deepEqual(done.sort(), [...all, ...all].sort());
});

test('what is no shortcut of the app stays with the browser; App mounts them, and Escape there takes one layer a press', () => {
  const held = { ctrlKey: true, metaKey: false, altKey: false, shiftKey: false };
  assert.equal(shortcutAction({ ...held, key: 'n' }, false), null, 'Ctrl+N in a browser: a new window');
  assert.equal(shortcutAction({ ...held, key: 'o' }, false), null);
  assert.equal(shortcutAction({ ...held, key: 'k', altKey: true }, true), null);
  assert.equal(shortcutAction({ ...held, key: 'B', shiftKey: true }, true), null);
  assert.equal(shortcutAction({ ...held, key: 'k', ctrlKey: false }, true), null);
  const source = readFileSync(new URL('../src/App.tsx', import.meta.url), 'utf8');
  assert.match(source, /useAppShortcuts\(/);
  assert.match(source, /e\.key !== 'Escape' \|\| !isNewPress\(e\)/);
});
