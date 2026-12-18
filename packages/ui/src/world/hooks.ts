// React hooks over the world store, for the world UI blocks (profile panel, world name, wallet,
// ledger, shop, payroll). The logic lives in model.ts and store.ts; these only pick and combine.
import { useEffect, useMemo } from 'react';
import type { ApparelSlot } from '@agent-office/shared';
import { useOfficeStore } from '../store/useOfficeStore';
import {
  ledgerFeedKey,
  selectEquipped,
  selectIsOwned,
  selectMemberBalance,
  selectMemberDisplayName,
  selectMemberProfile,
  selectOwnersOf,
  selectPurchaseHint,
  selectTreasuryBalance,
  selectWorldDisplayName,
  type OwnerKey,
} from './model.ts';
import { purchaseIntentKey, subscribeLedgerAppended, useWorldStore, type LedgerAnnouncement, type PurchasePayer } from './store.ts';

/**
 * Mount once, high in the tree (the office view or App): loads the snapshot and the catalog,
 * and refetches the snapshot after every WebSocket reconnect. Harmless when mounted twice.
 */
export function useWorldSync(): void {
  useEffect(() => {
    const world = useWorldStore.getState();
    world.connectionChanged(useOfficeStore.getState().wsStatus);
    void world.load().then(() => {
      if (useWorldStore.getState().status === 'ready') void useWorldStore.getState().loadCatalog();
    });
    return useOfficeStore.subscribe((state, previous) => {
      if (state.wsStatus !== previous.wsStatus) useWorldStore.getState().connectionChanged(state.wsStatus);
    });
  }, []);
}

/** 'ready' | 'loading' | 'idle' | 'error' | 'unavailable'. Hide world UI when 'unavailable'. */
export function useWorldStatus() {
  return useWorldStore((s) => s.status);
}

/** True when the world UI should show at all (the kernel has world routes). */
export function useWorldAvailable(): boolean {
  return useWorldStore((s) => s.status !== 'unavailable');
}

export function useWorldDisplayName(fallback: string): string {
  return useWorldStore((s) => selectWorldDisplayName(s, fallback));
}

export function useMemberProfile(agentId: string) {
  return useWorldStore((s) => selectMemberProfile(s, agentId));
}

/** Profile name, else AgentInfo.displayName, else the id. */
export function useMemberDisplayName(agentId: string): string {
  const agents = useOfficeStore((s) => s.agents);
  return useWorldStore((s) => selectMemberDisplayName(s, agentId, agents));
}

export function useMemberBalance(agentId: string): number {
  return useWorldStore((s) => selectMemberBalance(s, agentId));
}

export function useTreasuryBalance(): number {
  return useWorldStore(selectTreasuryBalance);
}

export function useEquipped(agentId: string, slot: ApparelSlot) {
  return useWorldStore((s) => selectEquipped(s, agentId, slot));
}

export function useIsOwned(itemId: string, owner?: OwnerKey): boolean {
  return useWorldStore((s) => selectIsOwned(s, itemId, owner));
}

/** Owner keys of an item's copies; compare with memberOwner(id) or 'treasury'. */
export function useOwnersOf(itemId: string): OwnerKey[] {
  const inventory = useWorldStore((s) => s.inventory);
  return useMemo(() => selectOwnersOf({ inventory }, itemId), [inventory, itemId]);
}

export function usePurchaseHint(itemId: string, payer: PurchasePayer) {
  return useWorldStore((s) => selectPurchaseHint(s, itemId, payer));
}

/** The purchase the user started for this item and payer (in flight, or waiting for a retry). */
export function usePurchaseIntent(itemId: string, payer: PurchasePayer) {
  return useWorldStore((s) => s.purchases[purchaseIntentKey(itemId, payer)] ?? null);
}

export function useLedgerFeed(query: Parameters<typeof ledgerFeedKey>[0] = {}) {
  const key = ledgerFeedKey(query);
  return useWorldStore((s) => s.ledgers[key] ?? null);
}

/** Live ledger news (each entry once). The listener may change between renders. */
export function useLedgerAnnouncements(listener: (a: LedgerAnnouncement) => void): void {
  useEffect(() => subscribeLedgerAppended(listener), [listener]);
}
