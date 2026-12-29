// The question 「续做」 opens, mounted by React on the small page of fixtures/miniPage.ts: where the focus is, and what a
// key that is down, or held, does there. It starts members and costs money, so only a press of its own says yes.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import { User, openMiniPage, settle } from './fixtures/miniPage.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true, writable: true, value: { getItem: () => null, setItem() {}, removeItem() {}, clear() {} },
});
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
const { useOfficeStore } = await vite.ssrLoadModule('/src/store/useOfficeStore.ts');
const { document } = openMiniPage();
Object.assign(globalThis, { MutationObserver: class { observe() {} disconnect() {} } });
Object.defineProperty(Element.prototype, 'parentElement', { configurable: true, get(this: Element) { return this.parentNode instanceof Element ? this.parentNode : null; } });
const { createRoot } = await import('react-dom/client');
await vite.ssrLoadModule('/src/components/heldKeys.ts');
const { RecoveryCard } = await vite.ssrLoadModule('/src/components/RecoveryPanel.tsx');
const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
after(async () => { app.unmount(); await settle(); await vite.close(); });

const preview = { sessionId: 's', workspace: '/w', runId: 'r', goal: 'g', phase: 'REVIEWED', revision: 1, expectedSha: 'a', reason: '',
  actions: ['publish', 'resume', 'end'], shown: 'outer', continues: { tasks: ['a'], shown: 'inner' },
  tasks: [{ id: 'a', title: 'a', status: 'reuse', reason: '', agentId: 'claude', attempts: 1, remaining: 5, files: [] }] };
const focused = () => document.activeElement.localName === 'button' ? document.activeElement.textContent : document.activeElement.localName;
const button = (name: string) => {
  const found = document.body.querySelectorAll('button').find(b => b.textContent === name);
  assert.equal(!!found, true, name);
  return found!;
};

test('the question has the focus on what changes nothing, and only a press of its own says yes', async () => {
  const yes: string[] = [];
  const { version } = useOfficeStore.getState();
  useOfficeStore.setState({ wsStatus: 'connected', recoveryLoading: false, recoveryPending: null, version,
    confirmRecovery: async (_preview: object, action: string) => { yes.push(action); } });
  app.render(React.createElement(RecoveryCard, { preview }));
  await settle();
  const user = new User();
  for (const key of ['Enter', ' ']) {
    button('续做').focus();
    await user.tap(key);
    assert.equal(focused(), '取消', 'the focus is on what changes nothing');
    await user.tap(key);
    assert.equal(focused(), '续做', 'back where it was opened');
  }
  // The key that opened it stays down: it neither says yes nor closes it.
  await user.down('Enter');
  await user.keep('Enter', true);
  await user.keep('Enter', false);
  await user.up('Enter');
  assert.deepEqual([focused(), yes], ['取消', []]);
  // Who goes to the yes and holds the key says it once.
  button('确认续做').focus();
  await user.down('Enter');
  await user.keep('Enter', true);
  await user.up('Enter');
  assert.deepEqual(yes, ['resume']);
});
