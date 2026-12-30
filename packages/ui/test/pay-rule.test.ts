// What pay is for is said where people look for it: in the wallet, over the ledger, and in the words of an empty ledger.
// The real wallet and ledger on the small page of fixtures/miniPage.ts.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import { PageEvent, openMiniPage, settle } from './fixtures/miniPage.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true, writable: true, value: { getItem: () => null, setItem() {}, removeItem() {}, clear() {} },
});
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
await vite.ssrLoadModule('/src/store/useOfficeStore.ts');
const { window, document } = openMiniPage();
Object.assign(window, { innerWidth: 1200, setInterval, clearInterval });
class Observer { observe() {} unobserve() {} disconnect() {} }
Object.assign(globalThis, { MutationObserver: Observer, ResizeObserver: Observer });
Object.defineProperty(Element.prototype, 'parentElement', { configurable: true, get(this: Element) { return this.parentNode instanceof Element ? this.parentNode : null; } });
const { createRoot } = await import('react-dom/client');
const container = document.createElement('div');
document.body.appendChild(container);
const app = createRoot(container as unknown as Element);
after(async () => { app.unmount(); await settle(); await vite.close(); });

test('what pay is for stands in the wallet and over the ledger, and in the words of an empty ledger instead', async () => {
  const { WalletChip } = await vite.ssrLoadModule('/src/components/world/WalletChip.tsx');
  const { LedgerDrawer } = await vite.ssrLoadModule('/src/components/world/LedgerDrawer.tsx');
  const { useWorldStore } = await vite.ssrLoadModule('/src/world/store.ts');
  const rule = '任务验收通过并合入（本地文件夹是写回）后才发薪水，每个任务一笔；直接问答和没有改动的不发。';
  const said = (id: string) => document.body.querySelectorAll(`[data-testid="${id}"]`).map((n) => n.textContent);
  const times = () => document.body.textContent.split(rule).length - 1;
  const entry = { id: 1, kind: 'purchase', agentId: null, gross: 5, memberDelta: 0, treasuryDelta: -5, createdAt: 1 };
  const feed = (entries: unknown[]) => ({ query: {}, entries, nextBefore: null, status: 'ready', error: null });
  const before = useWorldStore.getState();
  useWorldStore.setState({ status: 'ready', error: null, catalogStatus: 'ready', ledgers: { all: feed([]) } });
  try {
    app.render(React.createElement(WalletChip as React.FC));
    await settle();
    document.querySelector('[data-testid="wallet-chip"]')!.dispatchEvent(new PageEvent('click'));
    await settle();
    assert.deepEqual([said('wallet-pay-rule'), times()], [[rule], 1]);
    app.render(null);
    await settle();
    const drawer = React.createElement(LedgerDrawer as React.FC<Record<string, unknown>>, { initialFilter: { kind: 'all' }, returnTo: { current: null }, onClose() {} });
    app.render(drawer);
    await settle();
    assert.deepEqual([said('ledger-empty'), said('ledger-pay-rule'), times()], [['还没有入账。' + rule], [], 1], 'said once');
    useWorldStore.setState({ ledgers: { all: feed([entry]) } });
    await settle();
    assert.deepEqual([said('ledger-empty'), said('ledger-pay-rule'), times()], [[], [rule], 1]);
  } finally {
    useWorldStore.setState(before, true);
  }
});
