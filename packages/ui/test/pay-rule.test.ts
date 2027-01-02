// What pay is for is said where people look for it: in the wallet, over the ledger, and in the words of an empty ledger.
// The real wallet and ledger on the small page of fixtures/miniPage.ts.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import React from 'react';
import { PageEvent, settle } from './fixtures/miniPage.ts';
import { createDomHarness } from './fixtures/domHarness.ts';

const { vite, window, document, app } = await createDomHarness({ withStore: true, resizeObserver: true });
Object.assign(window, { innerWidth: 1200, setInterval, clearInterval });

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
