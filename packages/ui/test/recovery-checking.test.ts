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

test('a task goes by its title; its number is in the details, and beside the title only where two have the same one', async () => {
  const { RecoveryCard, RecoveryConfirmation, taskNamer } = await vite.ssrLoadModule('/src/components/RecoveryPanel.tsx');
  const task = (id: string, title: string) => ({ id, title, agentId: 'codex', attempts: 1, remaining: 2, status: 'retry', reason: '已停止', files: [] });
  const tasks = [task('t-7f3a', '登录页'), task('t-91bc', '改说明'), task('t-02dd', '改说明'), task('t-55ee', ' ')];
  assert.deepEqual([...tasks.map((t) => t.id), 't-gone'].map(taskNamer(tasks)), ['登录页', '改说明（t-91bc）', '改说明（t-02dd）', 't-55ee', 't-gone']);

  const suggestion = { kind: 'exit', reason: '额度用完', taskId: 't-7f3a', affected: ['t-7f3a'], preserved: ['t-91bc'], alternatives: [{ id: 'gemini', name: 'gemini', routes: [] }] };
  const shown = { ...preview, tasks, suggestion, actions: ['resume', 'reassign'] };
  app.render(React.createElement(RecoveryCard, { preview: shown }));
  await settle();
  const items = container.querySelectorAll('li');
  assert.deepEqual(items.map((li) => li.querySelector('span')!.textContent), ['登录页', '改说明（t-91bc）', '改说明（t-02dd）', 't-55ee']);
  assert.deepEqual(items.map((li) => li.querySelector('details')!.textContent), tasks.map((t) => `查看编号任务编号 ${t.id}`), 'the number can still be found and copied');
  assert.match(container.textContent, /本次可改派：登录页/);
  assert.match(container.textContent, /受影响任务 登录页 · 保留成果 改说明（t-91bc）/);

  for (const action of ['resume', 'reassign']) {
    app.render(React.createElement(RecoveryConfirmation, { key: action, preview: shown, action, agentId: 'gemini', onCancel() {}, disabled: false }));
    await settle();
    assert.match(container.textContent, /登录页/, action);
    assert.doesNotMatch(container.textContent, /t-7f3a/, `${action}: no bare number`);
  }

  // The one to be handed over has the title of another: each place that names it before the user agrees tells the two apart.
  const twin = { ...shown, suggestion: { ...suggestion, taskId: 't-02dd', affected: ['t-02dd'] } };
  app.render(React.createElement(RecoveryCard, { key: 'twin', preview: twin }));
  await settle();
  assert.match(container.textContent, /本次可改派：改说明（t-02dd）/);
  assert.match(container.textContent, /受影响任务 改说明（t-02dd） · 保留成果 改说明（t-91bc）/);
  app.render(React.createElement(RecoveryConfirmation, { key: 'twin-reassign', preview: twin, action: 'reassign', agentId: 'gemini', onCancel() {}, disabled: false }));
  await settle();
  assert.match(container.textContent, /「改说明（t-02dd）」将从/);
  app.render(React.createElement(RecoveryConfirmation, { key: 'twin-resume', preview: twin, action: 'resume', onCancel() {}, disabled: false }));
  await settle();
  assert.deepEqual(container.querySelectorAll('li').map((li) => li.textContent.split(' · ')[1]), ['登录页', '改说明（t-91bc）', '改说明（t-02dd）', 't-55ee']);
});
