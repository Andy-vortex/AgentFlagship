// Block SW-D-R4: a key that is held saves a member's profile once, whatever the kernel answers and however long it takes.
// The two places a little habit is changed, the card in the 3D office and the profile form, mounted by React on the small
// page of fixtures/miniPage.ts with the page's real keys (components/heldKeys.ts) and the real world store; the kernel is
// the fake one. The same in a browser: scripts/ui-screenshots.py (member-habit-held).
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, afterEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import { User, openMiniPage, settle, type PageElement } from './fixtures/miniPage.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
const { window, document } = openMiniPage();
Object.assign(window, { setInterval, clearInterval, setTimeout, clearTimeout });
Object.assign(document.documentElement, { dataset: {}, classList: { toggle() {} } });
class Observer { observe() {} unobserve() {} disconnect() {} }
Object.assign(globalThis, { ResizeObserver: Observer, MutationObserver: Observer });
const { createRoot } = await import('react-dom/client');
const load = (path: string) => vite.ssrLoadModule(path);
const { useWorldStore } = await load('/src/world/store.ts');
const { createHttpWorldAdapter, setWorldAdapter } = await load('/src/world/api.ts');
const { createFixtureWorld } = await load('/src/world/fixture.ts');
const { HabitEditor } = await load('/src/office3d/ui/HabitEditor.tsx');
const { MemberProfilePanel } = await load('/src/components/world/MemberProfilePanel.tsx');

const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
const user = new User();
after(async () => { app.unmount(); await settle(); await vite.close(); });
afterEach(async () => {
  for (const key of ['Enter', ' ']) await user.up(key);
  app.render(null);
  await settle();
});

type Answer = 'saved' | 'refused' | 'slow';
let answer: Answer = 'saved';
let opened = 0;
/** Changes the kernel was asked for, and what lets a slow one go on. */
let sent: unknown[] = [];
let waiting: (() => void)[] = [];

/** `node` on a page whose kernel answers a change so. */
async function open(node: React.ReactElement, how: Answer) {
  answer = how;
  sent = [];
  waiting = [];
  const fake = createFixtureWorld({ seed: false, agents: ['a'], now: () => 1000 });
  const fetch = async (path: string, init: RequestInit = {}) => {
    if (init.method !== 'PATCH') return fake.fetch(path, init);
    sent.push(JSON.parse(String(init.body)));
    if (answer === 'refused') return new Response('{"error":"boom"}', { status: 500, headers: { 'Content-Type': 'application/json' } });
    if (answer === 'slow') await new Promise<void>((done) => waiting.push(done));
    return fake.fetch(path, init);
  };
  useWorldStore.getState().reset();
  setWorldAdapter({ ...createHttpWorldAdapter(fetch), subscribe: fake.subscribe });
  await useWorldStore.getState().load();
  app.render(React.createElement(React.Fragment, { key: opened++ }, node));
  await settle();
}
const get = (selector: string): PageElement => {
  // In a dialog, or in the container: anywhere on the page.
  const el = document.querySelector(selector);
  assert.equal(!!el, true, selector);
  return el!;
};
const button = (words: string) => {
  const el = document.body.querySelectorAll('button').find((b) => b.textContent === words);
  assert.equal(!!el, true, words);
  return el!;
};

const card = () => React.createElement(HabitEditor as React.FC<{ memberId: string }>, { memberId: 'a' });
const form = () => React.createElement(MemberProfilePanel as React.FC<{ agentId: string; onClose(): void }>, { agentId: 'a', onClose() {} });
const WORDS = '一到下午就想喝茶';
/** Where a key saves, and how to get there with something to save. */
const PLACES: { name: string; page: () => React.ReactElement; keys: string[]; ready: () => Promise<PageElement> }[] = [
  { name: 'own words on the card', page: card, keys: ['Enter'], ready: async () => {
    await user.mouse(get('[data-testid="habit-edit"]'));
    await user.write(get('[data-testid="habit-text"]'), WORDS);
    return get('[data-testid="habit-text"]');
  } },
  { name: '保存 on the card', page: card, keys: ['Enter', ' '], ready: async () => {
    await user.mouse(get('[data-testid="habit-edit"]'));
    await user.write(get('[data-testid="habit-text"]'), WORDS);
    return button('保存');
  } },
  { name: 'one of the eight on the card', page: card, keys: ['Enter', ' '], ready: async () => {
    await user.mouse(get('[data-testid="habit-edit"]'));
    return button('绿植控');
  } },
  { name: 'a field of the form', page: form, keys: ['Enter'], ready: async () => {
    await user.write(get('[data-testid="profile-catchphrase"]'), '稳了');
    return get('[data-testid="profile-catchphrase"]');
  } },
  { name: '保存 of the form', page: form, keys: ['Enter', ' '], ready: async () => {
    await user.write(get('[data-testid="profile-catchphrase"]'), '稳了');
    return get('[data-testid="member-profile-save"]');
  } },
];

for (const { name, page, keys, ready } of PLACES) for (const key of keys) for (const how of ['saved', 'refused', 'slow'] as const) {
  test(`${key === ' ' ? 'Space' : key} held on ${name} asks the kernel once: ${how}`, async () => {
    for (const says of [true, false]) {
      await open(page(), how);
      const at = await ready();
      at.focus();
      await user.down(key);
      await user.keep(key, says);
      if (how === 'slow') {
        assert.equal(sent.length, key === ' ' ? 0 : 1, 'asked, not answered yet');
        waiting.forEach((go) => go());
        await settle();
        await user.keep(key, says);
      }
      await user.up(key);
      assert.equal(sent.length, 1, says ? 'repeats that say so' : 'repeats that do not say so');
      waiting.forEach((go) => go());
      await settle();
      if (how !== 'refused') continue;
      // Let go and pressed again, it counts.
      at.focus();
      await user.tap(key);
      assert.equal(sent.length, 2, 'pressed again');
    }
  });
}
