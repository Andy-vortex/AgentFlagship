// The recovery area before the kernel has answered for the first time: that is not「没有」. Drawn for real on
// fixtures/miniPage.ts; what the area does with an answer is in scripts/verify-recovery-ui.mjs.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import { openMiniPage, settle } from './fixtures/miniPage.ts';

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
const { RecoveryPanel } = await vite.ssrLoadModule('/src/components/RecoveryPanel.tsx');
const { apiClient } = await vite.ssrLoadModule('/src/api/client.ts');

const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
after(async () => { app.unmount(); await settle(); await vite.close(); });

const CHECKING = '正在核对有没有没做完的任务和交付回执…';
const preview = {
  sessionId: 's', workspace: '/work', runId: 'r1', goal: '设置页', phase: 'INTERRUPTED', revision: 1, reason: '上次执行中断', tasks: [], actions: [],
};

test('the first check says that it is going on; a failure says so; only an answer means that there is nothing', async () => {
  const state = useOfficeStore.getState;
  useOfficeStore.setState({ wsStatus: 'connected', workspacePath: '/work', activeSession: { id: 's', workspacePath: '/work' } });
  let answer!: PromiseWithResolvers<unknown>;
  apiClient.listRecoveries = () => (answer = Promise.withResolvers<unknown>()).promise;
  const shown = async () => { await settle(); return container.textContent; };
  const status = () => container.querySelector('[role="status"]')?.textContent;
  app.render(React.createElement(RecoveryPanel));

  assert.equal(await shown(), '', 'nothing asked: nothing claimed');
  void state().refreshRecoveries();
  assert.equal(await shown(), CHECKING);
  assert.equal(status(), CHECKING, 'read out, not only seen');

  answer.reject(new Error('内核没有回答'));
  assert.match(await shown(), /^恢复核对提示 · 内核没有回答 重新核对$/);
  assert.equal(state().recoveriesKnown, false);
  void state().refreshRecoveries();
  assert.equal(await shown(), CHECKING, 'asked again after the failure');
  answer.resolve([]);
  assert.equal(await shown(), '', 'the kernel said that there is nothing');

  void state().refreshRecoveries();
  assert.equal(await shown(), '', 'a later check does not flash');
  assert.equal(state().recoveryLoading, true);
  answer.resolve([preview]);
  assert.match(await shown(), /设置页/);

  // What is known of one session says nothing about the next; nor after a check that failed.
  state().resetRecoveries();
  void state().refreshRecoveries();
  assert.equal(await shown(), CHECKING);
  answer.resolve([]);
  assert.equal(await shown(), '');
  void state().refreshRecoveries();
  answer.reject(new Error('断开'));
  await settle();
  void state().refreshRecoveries();
  assert.equal(await shown(), CHECKING);

  app.render(React.createElement(RecoveryPanel, { flow: true, runId: 'r1' }));
  await settle();
  const summary = () => container.querySelector('summary')?.textContent;
  assert.equal(summary(), '交付回执 · 正在核对');
  answer.reject(new Error('断开'));
  await settle();
  assert.equal(summary(), '交付回执 · 异常');
});
