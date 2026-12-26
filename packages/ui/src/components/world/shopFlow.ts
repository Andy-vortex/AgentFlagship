// The steps of buying one item and what may happen in each (blocks B15, SW-G-R). Pure: ShopPanel.tsx keeps the state,
// ShopItemRow.tsx draws it, test/shop-steps.test.ts holds the rules.
import type { PurchaseFailureText } from './shopModel.ts';

export type PurchaseFlow =
  | { itemId: string; stage: 'confirm'; text: string }
  | { itemId: string; stage: 'busy'; text: string }
  | {
      itemId: string; stage: 'done'; ownedId: string; duplicate: boolean; balanceText: string | null; equip: 'idle' | 'busy' | 'done' | { failed: string };
      /** Set when the answer was lost and the reread world shows the item owned. */
      note?: string;
    }
  | {
      itemId: string; stage: 'failed'; failure: PurchaseFailureText; retryable: boolean; text: string;
      /** Nobody knows yet whether it was charged (no clear answer): 「再试一次」 sends the same request again. */
      unknown?: boolean;
    };

/** Enter on the item itself asks to buy it, when it can be bought now; on one of its buttons it is that button's. */
export function enterAsksToBuy(key: string, onItself: boolean, startable: boolean): boolean {
  return key === 'Enter' && onItself && startable;
}

/** Whether 「确认购买」 (or 「再试一次」) of this item may send a purchase: asked about it, not on its way, not bought. */
export function mayConfirm(flow: PurchaseFlow | null, itemId: string): flow is Extract<PurchaseFlow, { stage: 'confirm' | 'failed' }> {
  return !!flow && flow.itemId === itemId && (flow.stage === 'confirm' || flow.stage === 'failed');
}

/**
 * Whether the shop may turn to something else (another filter, tab, set or member). Not while a purchase is on its way;
 * else yes, and the open question is closed with it: a 「确认购买」 must never stand under a member, a price or a list
 * other than the one it was asked for.
 */
export function mayMove(flow: PurchaseFlow | null): boolean {
  return flow?.stage !== 'busy';
}

/** The item to go on to when `gone` has left the list: the next one that is still there, else the one before, else none. */
export function neighbourOf(before: readonly string[], now: readonly string[], gone: string): string | null {
  const at = before.indexOf(gone);
  if (at < 0) return now[0] ?? null;
  const here = new Set(now);
  return before.slice(at + 1).find((id) => here.has(id)) ?? before.slice(0, at).reverse().find((id) => here.has(id)) ?? null;
}

/** Said to a screen reader when the result is closed: what was bought, and why it is not in the list any more. */
export function boughtText(name: string, stillListed: boolean): string {
  return `已买到「${name}」。${stillListed ? '' : '按现在的筛选，它不在这个列表里了。'}`;
}
