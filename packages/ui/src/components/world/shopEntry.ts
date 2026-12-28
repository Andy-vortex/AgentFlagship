// Where the shop and the wardrobe are opened from (block B15). The shop is a side panel of the 3D
// office (ruling 14); the wallet popover in the top bar opens the 3D view and asks for the shop through
// this small store, and the 3D view (which hosts both panels) reads it.
import { useEffect } from 'react';
import { create } from 'zustand';
import { useOfficeStore } from '../../store/useOfficeStore';
import type { ShopTab } from './shopModel.ts';

interface ShopEntryState {
  shopOpen: boolean;
  tab: ShopTab;
  /** Who to buy clothes for when the shop opens; null: the panel picks. */
  memberId: string | null;
  /** Who tries something on right now: the 3D view moves in on them (block U3b). */
  tryMember: string | null;
  /** The shop is spread out to 720 (ext-rulings 6); kept while the app runs, so it opens again as it was left. */
  wide: boolean;
  /** 「现在换上」 did not work, and what it was pressed in no longer shows it: said by the office until it is read. */
  equipFailure: string;
  /** Bumped on every request, so a request for the shop that is already open still takes the new tab. */
  seq: number;
}

export const useShopEntry = create<ShopEntryState>(() => ({ shopOpen: false, tab: 'apparel', memberId: null, tryMember: null, wide: false, equipFailure: '', seq: 0 }));

export function openShop(options: { tab?: ShopTab; memberId?: string | null } = {}): void {
  useShopEntry.setState((s) => ({
    shopOpen: true,
    tab: options.tab ?? s.tab,
    memberId: options.memberId === undefined ? s.memberId : options.memberId,
    seq: s.seq + 1,
  }));
}

export function closeShop(): void {
  useShopEntry.setState({ shopOpen: false, tryMember: null });
}

export function tellEquipFailure(text: string): void {
  useShopEntry.setState({ equipFailure: text });
}

/** From outside the 3D view (the wallet popover, a member's profile): show the office in 3D with the shop open. */
export function goToShop(tab?: ShopTab, memberId?: string): void {
  openShop({ ...(tab ? { tab } : {}), ...(memberId ? { memberId } : {}) });
  useOfficeStore.getState().openStageFloat('3d');
}

let hosts = 0;

/**
 * Called by the view that shows the shop (the 3D office): when the last such view goes away the shop
 * closes, so it does not pop up again the next time the office opens. A remount in the same tick
 * (React's development double mount) keeps it open.
 */
export function useShopHost(): void {
  useEffect(() => {
    hosts += 1;
    return () => {
      hosts -= 1;
      setTimeout(() => { if (hosts === 0) closeShop(); }, 0);
    };
  }, []);
}
