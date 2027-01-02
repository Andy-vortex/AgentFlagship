// The card of a run whose review Git did not answer: it says so, in sight and not by a colour, and keeps the way to start
// the round again. The real card on the small page of fixtures/miniPage.ts.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { DeliveryReason } from '@agent-office/shared';
import { deskSignals } from '../src/utils/deskSignals.ts';
import { User, openMiniPage, settle } from './fixtures/miniPage.ts';
import { installFakeClock } from './fixtures/fakeClock.ts';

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
const { window, document } = openMiniPage();
const { createRoot } = await import('react-dom/client');
const { DeliveryCard } = await vite.ssrLoadModule('/src/components/DeliveryBoard.tsx');
const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
after(async () => { app.unmount(); await settle(); await vite.close(); });

const receipt = (reason: string) => ({
  sessionId: 's', runId: 'r', revision: 1, reason: reason as DeliveryReason, execution: 'returned' as const, review: 'blocked' as const,
  integration: 'none' as const, completed: 1, total: 1, authorized: ['test'], verified: [], canCheck: false, attention: true,
});
let opened = 0;
async function card(reason: string) {
  app.render(React.createElement(DeliveryCard, { key: opened++, item: receipt(reason) }));
  await settle();
  return document.querySelector('[data-testid="delivery-card"]')!;
}
const AGAIN = '带回原指令 · 不发送';

test('a review Git did not answer is told as that, with a sign and a way to start again; it is not merged', async () => {
  for (const [reason, title] of [['REVIEW_GIT_SILENT', '复核时 Git 没有回应'], ['REVIEW_GIT_FAILED', '复核时 Git 没能给出结果']]) {
    const shown = await card(reason);
    assert.ok(shown.querySelector('header')!.textContent.startsWith(title), shown.textContent);
    assert.match(shown.textContent, /这一轮没有验完，也没有合入/);
    assert.match(shown.textContent, /验收受阻.*合入未合入/);
    assert.doesNotMatch(shown.textContent, /证据不足|差异超限|上限/);
    // A shape of its own beside the words, and the reason is text in sight, not a tooltip.
    const why = shown.querySelector('[data-testid="delivery-git"]')!;
    assert.equal(why.querySelectorAll('svg').length, 1);
    assert.match(why.textContent, /重新发起/);
    assert.equal(why.getAttribute('title'), null);
    assert.ok(shown.querySelectorAll('button').some(b => b.textContent === AGAIN), `${reason}: no way out but the export`);
    const [action] = deskSignals('s', [], [], [receipt(reason)], true).actions;
    assert.match(action?.label ?? '', /^Git/, 'the desk names Git too');
  }
});

test('every review that ended without a result keeps the way to start again; other reasons have no sign of Git', async () => {
  const shown = await card('INSUFFICIENT_EVIDENCE');
  assert.ok(shown.querySelector('header')!.textContent.startsWith('验收证据不足'), shown.textContent);
  assert.ok(shown.querySelectorAll('button').some(b => b.textContent === AGAIN));
  assert.equal(shown.querySelector('[data-testid="delivery-git"]') === null, true);
  assert.ok(!(await card('MERGED')).querySelectorAll('button').some(b => b.textContent === AGAIN), 'nothing to do again');
});

test('the way back puts the instruction into the message box and sends nothing', async () => {
  const clock = installFakeClock();
  const { dispatchEvent } = window as unknown as Window;
  try {
    useOfficeStore.setState({
      activeSession: { id: 's' }, history: null,
      messages: [{ id: 'm1', sessionId: 's', type: 'USER_TEXT', content: '改一下说明' }, { id: 'm2', sessionId: 's', type: 'PLAN_APPROVAL_CARD', content: '', planPayload: { runId: 'r', originMessageId: 'm1' } }],
    });
    const texts: string[] = [];
    const take = (event: Event) => { texts.push((event as CustomEvent).detail.text); };
    Object.assign(window, { dispatchEvent: (event: Event) => (event.type === 'ao:insert-composer-text' ? (take(event), true) : dispatchEvent.call(window, event)) });
    app.render(React.createElement(DeliveryCard, { key: opened++, item: receipt('REVIEW_GIT_SILENT') }));
    await clock.flush();
    const shown = document.querySelector('[data-testid="delivery-card"]')!;
    await new User(clock.flush).mouse(shown.querySelectorAll('button').find(b => b.textContent === AGAIN)!);
    await clock.flush();
    assert.deepEqual(texts, ['改一下说明']);
  } finally {
    Object.assign(window, { dispatchEvent });
    clock.restore();
  }
});

test('a passed result without a plan: nothing merged it, and no button offers to or asks for it again', async () => {
  const shown = await card('PASSED_NOT_MERGED');
  assert.ok(shown.querySelector('header')!.textContent.startsWith('复核通过，没有自动合入'), shown.textContent);
  assert.match(shown.textContent, /没有经过方案批准.*成果还在.*收尾消息和恢复核对/);
  assert.match(shown.textContent, /合入未合入/);
  assert.deepEqual([...shown.querySelectorAll('button')].map(b => b.textContent), ['导出接班单']);
});
