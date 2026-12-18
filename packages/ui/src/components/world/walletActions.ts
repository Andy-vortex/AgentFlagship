// The wallet's and the ledger's retry paths (block B14): store actions only, no React, so the tests
// run them against the fake kernel.
import type { LedgerQuery } from '@agent-office/shared';
import { useWorldStore } from '../../world/store.ts';
import { ledgerFeedKey } from '../../world/model.ts';
import { ledgerRetryTarget } from './walletModel.ts';

/**
 * 重试 after the world failed to load. useWorldSync asks for the catalog only after its own first
 * load, so a manual retry that succeeds asks for it here (currency name and item names).
 */
export async function retryWorld(): Promise<void> {
  await useWorldStore.getState().load();
  if (useWorldStore.getState().status === 'ready') await useWorldStore.getState().loadCatalog();
}

/** 重试 in the ledger: the first page or the next older one, whichever failed. */
export async function retryLedger(query: LedgerQuery): Promise<void> {
  const s = useWorldStore.getState();
  if (ledgerRetryTarget(s.ledgers[ledgerFeedKey(query)]) === 'older') await s.loadMoreLedger(query);
  else await s.loadLedger(query);
}
