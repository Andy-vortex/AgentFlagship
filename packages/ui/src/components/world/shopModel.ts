// The shop (block B15, design 6.7): which items each tab lists and in what order, who pays, what state
// an item is in for the chosen member, and the words around a purchase. Pure: no React, no network.
// Money is never decided here: prices and balances come from the kernel (the world store), the state is
// only a hint for the button, and whether a purchase goes through is the kernel's answer
// (data draft 4.6 item 7, ruling 24). "还差 N" subtracts the kernel's price and balance, for display only.
import { EQUIPMENT_SLOTS, isApparelSlot, type CatalogCategory, type EquipmentSlot, type OwnedItem, type PurchaseResponse, type WorldCatalog, type WorldCatalogItem, type WorldMemberProfile } from '@agent-office/shared/world';
import type { UiError } from '../../api/errors.ts';
import { describeWorldFailure, worldErrorCode, type WorldApiError } from '../../world/api.ts';
import { memberNameText, selectMemberName, selectPurchaseHint, shortfall, type WorldData } from '../../world/model.ts';
import type { PurchasePayer } from '../../world/store.ts';
import { joinWithName } from '../uiNames.ts';
import { formatCoinAmount, formatCoins } from './walletFormat.ts';

export type ShopTab = CatalogCategory;

/** Tabs in order. One per catalog category; headwear, glasses and desk ornaments are clothes (apparel). */
export const SHOP_TABS: ReadonlyArray<{ id: ShopTab; label: string; note: string }> = [
  { id: 'character', label: '人物', note: '人物都是免费的，在换装里直接选用。' },
  { id: 'apparel', label: '服装', note: '服装、头饰、眼镜和工位摆件由成员自己的钱包付，买了只归这个成员。' },
  { id: 'furniture', label: '家具', note: '家具由公司金库付，买后进仓库，可在「布置办公室」里摆放。' },
  { id: 'decor', label: '装修', note: '装修由公司金库付。' },
  { id: 'room', label: '扩建', note: '扩建由公司金库付，要按顺序一档一档解锁。' },
];

const SLOT_ORDER: readonly EquipmentSlot[] = EQUIPMENT_SLOTS;
const SLOT_LABEL: Record<EquipmentSlot, string> = {
  top: '上衣', bottom: '下装', head: '头饰', face: '眼镜', desk: '工位摆件',
  hand: '手持', chair: '椅子', monitor: '显示器', deskset: '桌面',
};

export function slotLabel(slot: EquipmentSlot | undefined): string {
  return slot ? SLOT_LABEL[slot] : '';
}

/** How many items stand before this one in its unlock chain (room expansions unlock in order). */
function chainDepth(item: WorldCatalogItem, byId: ReadonlyMap<string, WorldCatalogItem>, seen = new Set<string>()): number {
  if (seen.has(item.id)) return 0;
  seen.add(item.id);
  let depth = 0;
  for (const id of item.requires ?? []) {
    const before = byId.get(id);
    depth = Math.max(depth, 1 + (before ? chainDepth(before, byId, seen) : 0));
  }
  return depth;
}

/**
 * Items of one tab, in shop order: clothes by slot (top, bottom, headwear, glasses, desk), expansions by
 * unlock order, then by price, then by name and id. Retired items only show when somebody owns a copy
 * (they can still be worn); nobody can buy them again.
 */
export function itemsForTab(catalog: Pick<WorldCatalog, 'items'> | null, tab: ShopTab, inventory: readonly Pick<OwnedItem, 'itemId'>[] = []): WorldCatalogItem[] {
  const items = catalog?.items ?? [];
  const byId = new Map(items.map(i => [i.id, i]));
  const owned = new Set(inventory.map(o => o.itemId));
  return items
    .filter(i => i.category === tab && (!i.retired || owned.has(i.id)))
    .map(item => ({ item, slot: item.slot ? SLOT_ORDER.indexOf(item.slot) : 0, depth: chainDepth(item, byId) }))
    .sort((a, b) => a.slot - b.slot || a.depth - b.depth || a.item.price - b.item.price
      || (a.item.name < b.item.name ? -1 : a.item.name > b.item.name ? 1 : 0)
      || (a.item.id < b.item.id ? -1 : a.item.id > b.item.id ? 1 : 0))
    .map(x => x.item);
}

/** Who pays, by the catalog: the member's wallet, the treasury, or nobody (free). */
export function payerFor(item: Pick<WorldCatalogItem, 'payer'>, memberId: string | null): PurchasePayer | null {
  if (item.payer === 'treasury') return { kind: 'treasury' };
  if (item.payer === 'member') return memberId ? { kind: 'member', agentId: memberId } : null;
  return null;
}

export function payerKindText(item: Pick<WorldCatalogItem, 'payer'>): string {
  return item.payer === 'treasury' ? '公司金库付' : item.payer === 'member' ? '成员钱包付' : '免费';
}

export type ShopItemStatus =
  | { kind: 'free' }
  | { kind: 'needMember' }
  | { kind: 'retired' }
  | { kind: 'owned' }
  | { kind: 'equipped' }
  | { kind: 'locked'; requires: string[] }
  | { kind: 'insufficient'; short: number }
  | { kind: 'buyable' };

type StatusData = Pick<WorldData, 'members' | 'inventory' | 'balances' | 'catalog'>;

function balanceOf(data: Pick<WorldData, 'balances'>, payer: PurchasePayer): number {
  return payer.kind === 'member' ? data.balances.members[payer.agentId] ?? 0 : data.balances.treasury;
}

/** Names of the items an item waits for that the treasury does not own yet. */
export function missingRequirements(data: Pick<WorldData, 'inventory' | 'catalog'>, item: Pick<WorldCatalogItem, 'requires'>): string[] {
  const items = data.catalog?.items ?? [];
  return (item.requires ?? [])
    .filter(id => !data.inventory.some(o => o.owner === 'treasury' && o.itemId === id))
    .map(id => items.find(i => i.id === id)?.name ?? id);
}

/**
 * The state of an item for the chosen member (or the treasury): a hint from what the store holds,
 * used to label the row and to grey out the button where buying cannot work (free, retired, owned).
 * A purchase the hint thinks will fail (not enough coins, locked) can still be tried: the kernel decides.
 */
export function shopItemStatus(data: StatusData, item: WorldCatalogItem, memberId: string | null): ShopItemStatus {
  if (item.payer === 'free') return { kind: 'free' };
  const payer = payerFor(item, memberId);
  if (!payer) return { kind: 'needMember' };
  // selectPurchaseHint reads only the catalog, the inventory and the balances.
  const hint = selectPurchaseHint(data as WorldData, item.id, payer);
  if (hint === 'retired') return { kind: 'retired' };
  if (hint === 'owned') {
    const worn = payer.kind === 'member' && isApparelSlot(item.slot)
      ? data.members[payer.agentId]?.equipment[item.slot]?.itemId === item.id : false;
    return { kind: worn ? 'equipped' : 'owned' };
  }
  if (hint === 'locked') return { kind: 'locked', requires: missingRequirements(data, item) };
  if (hint === 'insufficient') return { kind: 'insufficient', short: shortfall(item.price, balanceOf(data, payer)) };
  return { kind: 'buyable' };
}

/** Whether 「买」 opens the confirmation: not for free, retired or already owned items, nor without a member. */
export function canStartPurchase(status: ShopItemStatus): boolean {
  return status.kind === 'buyable' || status.kind === 'insufficient' || status.kind === 'locked';
}

/** How many copies of an item the relevant owner (treasury or chosen member) currently owns. */
export function ownedCountForItem(
  data: Pick<WorldData, 'inventory'>,
  item: Pick<WorldCatalogItem, 'id' | 'payer'>,
  memberId: string | null,
): number {
  if (item.payer === 'treasury') {
    return data.inventory.filter((o) => o.owner === 'treasury' && o.itemId === item.id).length;
  }
  if (item.payer === 'member' && memberId) {
    const owner = `member:${memberId}`;
    return data.inventory.filter((o) => o.owner === owner && o.itemId === item.id).length;
  }
  return 0;
}

/** Owned-quantity label on a shop card: 「已有 N 件」, or null when 0. */
export function ownedCountText(count: number): string | null {
  return count > 0 ? `已有 ${count} 件` : null;
}

/** The state as words (never only a colour). */
export function statusText(status: ShopItemStatus, currency: string): string {
  switch (status.kind) {
    case 'free': return '免费，在换装里选用';
    case 'needMember': return '先选给谁买';
    case 'retired': return '已下架，不能再买';
    case 'owned': return '已拥有';
    case 'equipped': return '已拥有 · 正穿着';
    case 'locked': return status.requires.length ? `未解锁：先买「${status.requires.join('」「')}」` : '未解锁';
    case 'insufficient': return `余额不够，还差 ${formatCoinAmount(status.short, currency)}`;
    case 'buyable': return '可以买';
  }
}

/** 「用小林的钱包买『蓝色棒球帽』，120 金币。买后大约剩 110（以内核的结果为准）。」（拉丁名如「用 Claude Code 的钱包」） An estimate, for display only. */
export function confirmText(item: Pick<WorldCatalogItem, 'name' | 'price'>, payer: PurchasePayer, payerName: string, balance: number, currency: string): string {
  const who = payer.kind === 'treasury' ? '用公司金库' : joinWithName(['用', payerName, '的钱包']);
  const head = `${who}买「${item.name}」，${formatCoinAmount(item.price, currency)}。`;
  if (balance < item.price) return head + `现在余额 ${formatCoins(balance)}，按这个数还差 ${formatCoins(shortfall(item.price, balance))}；确认后以实际结算为准。`;
  return head + `买后大约剩 ${formatCoins(balance - item.price)}（以实际结算为准）。`;
}

/**
 * After a purchase: the balance the kernel answered with, never one computed here. null for a duplicate
 * answer (its balances are those of the first purchase, PurchaseResponse.duplicate).
 */
export function balanceAfterText(response: Pick<PurchaseResponse, 'balances' | 'duplicate'>, payer: PurchasePayer, payerName: string, currency: string): string | null {
  if (response.duplicate) return null;
  const value = payer.kind === 'member' ? response.balances.members[payer.agentId] ?? 0 : response.balances.treasury;
  return `${payer.kind === 'member' ? joinWithName([payerName, '的钱包']) : '公司金库'}现在 ${formatCoinAmount(value, currency)}。`;
}

export interface PurchaseFailureText extends UiError {
  /** One more line for the cases the design spells out: how much is missing, what to unlock first. */
  detail: string | null;
  /** The failure says the shop shows something out of date: the catalog is read again. */
  refreshCatalog: boolean;
}

/** Copy for a failed purchase: the shared world copy (describeWorldFailure) plus the design's extra line. */
export function purchaseFailure(
  error: WorldApiError,
  context: {
    item: WorldCatalogItem; data: Pick<WorldData, 'inventory' | 'catalog' | 'balances'>; payer: PurchasePayer; currency: string;
    /** The purchase may have gone through (PurchaseOutcome.unknown): never called a failure. */
    unknown?: boolean;
  },
): PurchaseFailureText {
  if (context.unknown) {
    const why = describeWorldFailure('purchaseItem', error);
    return {
      headline: `不确定「${context.item.name}」有没有买成`,
      hint: '刚才没收到本地服务明确的回答，正在重新读取办公室和账本；账本里一出现这一笔，就说明买成了，这里会马上告诉你。',
      raw: why.raw,
      known: why.known,
      detail: '点「再试一次」会沿用这一笔请求，不会重复扣钱。',
      refreshCatalog: false,
    };
  }
  const base = describeWorldFailure('purchaseItem', error);
  const code = worldErrorCode(error);
  let detail: string | null = null;
  if (code === 'INSUFFICIENT_FUNDS') {
    const short = shortfall(context.item.price, balanceOf(context.data, context.payer));
    detail = short > 0 ? `余额不够，还差 ${formatCoinAmount(short, context.currency)}。` : '余额刚刚变了，刷新后再看。';
  } else if (code === 'ITEM_LOCKED') {
    const names = missingRequirements(context.data, context.item);
    detail = names.length ? `这件还没解锁：先买「${names.join('」「')}」。` : null;
  } else if (error.kind === 'network') {
    detail = '再点一次「确认购买」会沿用这一笔请求，不会重复扣钱。';
  }
  const refreshCatalog = code === 'ITEM_NOT_FOUND' || code === 'ITEM_RETIRED' || code === 'PAYER_MISMATCH' || code === 'INVALID_PURCHASE';
  return { ...base, detail, refreshCatalog };
}

/** The snapshot names a catalog version other than the one on screen: a newer catalog is being read. */
export function catalogOutdated(data: Pick<WorldData, 'catalogVersion' | 'catalog'>): boolean {
  return !!data.catalog && !!data.catalogVersion && data.catalog.version !== data.catalogVersion;
}

export const CATALOG_OUTDATED_TEXT = '商店目录刚更新了，正在读取新目录；价格和商品以新目录为准。';

/**
 * Members the shop can buy for: members the world knows as current, and tools installed on this computer
 * (uninstalled members and tools that are not installed are left out), named the way the office names
 * them everywhere (world/model.ts selectMemberName + memberNameText: 「小林（Claude Code）」), sorted by that.
 */
export function shopMembers(
  members: Record<string, WorldMemberProfile>,
  agents: readonly { id: string; displayName?: string; installed?: boolean }[],
): Array<{ agentId: string; name: string }> {
  const ids = new Set<string>(agents.filter(a => a.installed !== false).map(a => a.id));
  for (const m of Object.values(members)) if (m.known) ids.add(m.agentId);
  const named = agents.map(a => ({ id: a.id, displayName: a.displayName ?? '' }));
  return [...ids]
    .map(agentId => ({ agentId, name: memberNameText(selectMemberName({ members }, agentId, named)) }))
    .sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : a.agentId < b.agentId ? -1 : 1));
}
