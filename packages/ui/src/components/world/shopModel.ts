// The shop (block B15, design 6.7): which items each tab lists and in what order, who pays, what state
// an item is in for the chosen member, and the words around a purchase. Pure: no React, no network.
// Money is never decided here: prices and balances come from the kernel (the world store), the state is
// only a hint for the button, and whether a purchase goes through is the kernel's answer
// (data draft 4.6 item 7, ruling 24). "还差 N" subtracts the kernel's price and balance, for display only.
import { DECOR_SLOTS, EQUIPMENT_SLOTS, MILESTONES, isEquipmentSlot, type CatalogCategory, type DecorSlot, type EquipmentSlot, type MemberStats, type OwnedItem, type PurchaseResponse, type WorldCatalog, type WorldCatalogItem, type WorldMemberProfile } from '@agent-office/shared/world';
import type { UiError } from '../../api/errors.ts';
import { describeWorldFailure, worldErrorCode, type WorldApiError } from '../../world/api.ts';
import { memberNameText, selectLayout, selectMemberName, selectPurchaseHint, shortfall, type WorldData } from '../../world/model.ts';
import type { PurchasePayer } from '../../world/store.ts';
import { previewOf, type ItemPreview } from '../../office3d/logic/itemPreview.ts';
import { FURNITURE_ZONES } from '../../office3d/logic/storageFilter.ts';
import { joinWithName } from '../uiNames.ts';
import { itemsOfSet, seasonReturnText, seasonText, setProgress, type LocalDay, type SetProgress } from './shopSeason.ts';
import { formatCoinAmount, formatCoins } from './walletFormat.ts';

export type ShopTab = CatalogCategory;

/**
 * Tabs in order, the order of CatalogCategory (expansions, then facilities, then pets is also the order they
 * unlock in). Headwear, glasses, desk ornaments and hand-held things are clothes (apparel). 个人装备, 设施 and
 * 宠物 show only while the catalog has something in them (shownShopTabs); the other five always show.
 */
export const SHOP_TABS: ReadonlyArray<{ id: ShopTab; label: string; note: string }> = [
  { id: 'character', label: '人物', note: '人物都是免费的，在换装里直接选用。' },
  { id: 'apparel', label: '服装', note: '服装、头饰、脸部饰品和工位摆件由成员自己的钱包付，买了只归这个成员。' },
  { id: 'gear', label: '个人装备', note: '椅子、显示器和桌子由成员自己的钱包付，买了只归这个成员，放在他自己的工位上。' },
  { id: 'furniture', label: '家具', note: '家具由公司金库付，买后进仓库，可在「布置办公室」里摆放。' },
  { id: 'decor', label: '装修', note: '装修由公司金库付，买后可以马上换上，也能在「布置办公室」里换回默认。' },
  { id: 'room', label: '扩建', note: '扩建由公司金库付，要按顺序一档一档解锁。' },
  { id: 'facility', label: '设施', note: '设施由公司金库付，是整个办公室一起用的；买了就出现在房间里，歇着的人会自己去用。' },
  { id: 'pet', label: '宠物', note: '宠物由公司金库付，是整个办公室的。' },
];

/** Tabs that show only while the catalog has something in them (ext-rulings: the shop adds them when stocked). */
export const TABS_WHEN_STOCKED: ReadonlySet<ShopTab> = new Set<ShopTab>(['gear', 'facility', 'pet']);

const SLOT_ORDER: readonly EquipmentSlot[] = EQUIPMENT_SLOTS;
const SLOT_LABEL: Record<EquipmentSlot, string> = {
  top: '上衣', bottom: '下装', head: '头饰', face: '脸部饰品', desk: '工位摆件',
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

const DECOR_LABEL: Record<DecorSlot, string> = { floor: '地板', wall: '墙面', light: '灯光', window: '窗景' };

/** The part of its tab an item belongs to: clothes by slot, furniture by zone, decor by place; null for the rest. */
export function groupOf(item: WorldCatalogItem): { id: string; label: string } | null {
  if (item.slot) return { id: item.slot, label: slotLabel(item.slot) };
  if (item.zone) return { id: item.zone, label: FURNITURE_ZONES.find(z => z.id === item.zone)?.label ?? '' };
  if (item.decorSlot) return { id: item.decorSlot, label: DECOR_LABEL[item.decorSlot] };
  return null;
}

/** 「头饰」, 「休息」, 「墙面」: what the search also finds an item by; empty for the kinds without groups. */
export function itemKindLabel(item: WorldCatalogItem): string {
  return groupOf(item)?.label ?? '';
}

/** Groups a tab can be narrowed to, in the order of the lists above, with how many items each has; none when there is no choice. */
export function shopGroups(items: readonly WorldCatalogItem[]): Array<{ id: string; label: string; count: number }> {
  const order = [...EQUIPMENT_SLOTS, ...FURNITURE_ZONES.map(z => z.id), ...DECOR_SLOTS] as string[];
  const found = new Map<string, { id: string; label: string; count: number }>();
  for (const item of items) {
    const group = groupOf(item);
    if (!group || !group.label) continue;
    const known = found.get(group.id);
    if (known) known.count++;
    else found.set(group.id, { ...group, count: 1 });
  }
  return found.size < 2 ? [] : [...found.values()].sort((a, b) => order.indexOf(a.id) - order.indexOf(b.id));
}

/** The items of one group, or all of them for null (and for a group this tab does not have). */
export function itemsInGroup(items: readonly WorldCatalogItem[], group: string | null): readonly WorldCatalogItem[] {
  return group && shopGroups(items).some(g => g.id === group) ? items.filter(i => groupOf(i)?.id === group) : items;
}

/** The tabs to show, in SHOP_TABS order: the five old ones always, 个人装备 / 设施 / 宠物 only with something to list. */
export function shownShopTabs(catalog: Pick<WorldCatalog, 'items'> | null, inventory: readonly Pick<OwnedItem, 'itemId'>[] = []): ReadonlyArray<{ id: ShopTab; label: string; note: string }> {
  return SHOP_TABS.filter(t => !TABS_WHEN_STOCKED.has(t.id) || itemsForTab(catalog, t.id, inventory).length > 0);
}

/** The tab to show for the one asked for: itself while it is shown, else 服装 (the shop's usual first tab). */
export function shownTab(tab: ShopTab, shown: ReadonlyArray<{ id: ShopTab }>): ShopTab {
  return shown.some(t => t.id === tab) ? tab : 'apparel';
}

/** Tabs whose items a member pays for (the catalog's rule: apparel and gear); the shop asks 「给谁买」 there. */
export function paidByMember(tab: ShopTab): boolean {
  return tab === 'apparel' || tab === 'gear';
}

/**
 * Whether 「现在换上」 can work for an item: 'now' for every slot the equipment routes take (EquipmentSlot, all
 * nine since block K3) and every decor place of the room; 'soon' for a slot this build does not know (a catalog newer than the interface), which
 * the routes would answer with 400 INVALID_EQUIPMENT; null for items that are neither worn nor put up. The shop never
 * pretends: a 'soon' item says so instead of a button that does nothing.
 */
export type EquipRoute = 'now' | 'soon' | null;

export function equipRoute(item: Pick<WorldCatalogItem, 'category' | 'slot' | 'decorSlot'>): EquipRoute {
  if (item.category === 'decor') return (DECOR_SLOTS as readonly unknown[]).includes(item.decorSlot) ? 'now' : null;
  if (item.category !== 'apparel' && item.category !== 'gear') return null;
  if (isEquipmentSlot(item.slot)) return 'now';
  return item.slot ? 'soon' : null;
}

/** What a 'soon' item says after it is bought: 「「手持」的穿戴即将开放：买到的先收着，开放后就能换上。」 */
export function equipSoonText(slot: EquipmentSlot | undefined): string {
  return `「${slotLabel(slot) || '这个位置'}」的穿戴即将开放：买到的先收着，开放后就能换上。`;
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
  /** gear: it stands on the member's desk or is the room's decor, so it is in use, not worn. */
  | { kind: 'equipped'; gear?: true }
  | { kind: 'locked'; requires: string[] }
  | { kind: 'insufficient'; short: number }
  | { kind: 'buyable' }
  /** Sold in its season only, and this is not it: 「12 月再来」. */
  | { kind: 'outOfSeason'; returns: string }
  /** A milestone reward: never sold, handed out when the milestone is reached (the kernel answers 409 ITEM_NOT_FOR_SALE). */
  | { kind: 'reward' };

type StatusData = Pick<WorldData, 'members' | 'inventory' | 'balances' | 'catalog'> & Partial<Pick<WorldData, 'layout' | 'layoutSave'>>;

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
 * used to label the row and to grey out the button where buying cannot work (free, retired, owned, locked).
 * A purchase the hint thinks will fail for want of coins can still be tried: the kernel decides. It refuses a locked
 * item too (409 ITEM_LOCKED), whatever the button did.
 * `today` (this computer's date) tells what is out of season; without it nothing is.
 */
export function shopItemStatus(data: StatusData, item: WorldCatalogItem, memberId: string | null, today?: LocalDay): ShopItemStatus {
  if (item.payer === 'free') return { kind: 'free' };
  const payer = payerFor(item, memberId);
  const returns = today && !item.reward ? seasonReturnText(item, today) : null;
  if (!payer) return item.reward ? { kind: 'reward' } : returns ? { kind: 'outOfSeason', returns } : { kind: 'needMember' };
  // selectPurchaseHint reads only the catalog, the inventory and the balances.
  const hint = selectPurchaseHint(data as WorldData, item.id, payer);
  if (hint === 'retired') return { kind: 'retired' };
  if (hint === 'owned') {
    if (item.category === 'decor' && item.decorSlot && data.layout && data.layoutSave) {
      // As shown: a choice on its way to the kernel counts already.
      const used = selectLayout({ layout: data.layout, layoutSave: data.layoutSave })?.decor[item.decorSlot];
      return used?.itemId === item.id ? { kind: 'equipped', gear: true } : { kind: 'owned' };
    }
    const worn = payer.kind === 'member' && isEquipmentSlot(item.slot)
      ? data.members[payer.agentId]?.equipment[item.slot]?.itemId === item.id : false;
    if (!worn) return { kind: 'owned' };
    return item.category === 'gear' ? { kind: 'equipped', gear: true } : { kind: 'equipped' };
  }
  // A reward nobody here has yet: labelled, never offered for sale.
  if (item.reward) return { kind: 'reward' };
  if (returns) return { kind: 'outOfSeason', returns };
  if (hint === 'locked') return { kind: 'locked', requires: missingRequirements(data, item) };
  if (hint === 'insufficient') return { kind: 'insufficient', short: shortfall(item.price, balanceOf(data, payer)) };
  return { kind: 'buyable' };
}

/** Whether 「买」 opens the confirmation: not for free, retired, reward, out of season, locked or already owned items, nor without a member. */
export function canStartPurchase(status: ShopItemStatus): boolean {
  return status.kind === 'buyable' || status.kind === 'insufficient';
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
    case 'equipped': return status.gear ? '已拥有 · 正在用' : '已拥有 · 正穿着';
    case 'locked': return status.requires.length ? `未解锁：先买「${status.requires.join('」「')}」` : '未解锁';
    case 'insufficient': return `余额不够，还差 ${formatCoinAmount(status.short, currency)}`;
    case 'buyable': return '可以买';
    case 'outOfSeason': return `过季了，${status.returns}`;
    case 'reward': return '里程碑奖励：达成后自动发放，不能购买';
  }
}

/**
 * How to get a milestone reward, with how far the company is: 「公司累计交付 100 次时送（里程碑「百单老店」），每位交付过的
 * 成员一件；还差 63 次」. An item no milestone of this build gives keeps the general words.
 */
export function rewardText(item: Pick<WorldCatalogItem, 'id'>, stats: Readonly<Record<string, Pick<MemberStats, 'deliveries'>>>): string {
  const milestone = MILESTONES.find(m => m.reward?.itemId === item.id);
  if (!milestone?.reward) return statusText({ kind: 'reward' }, '');
  const each = milestone.reward.to === 'member';
  const left = milestone.metric === 'deliveries' ? milestone.target - Object.values(stats).reduce((n, s) => n + s.deliveries, 0) : null;
  if (left !== null && left <= 0) return `里程碑「${milestone.name}」已达成：${each ? '成员第一次交付后就会收到一件' : '马上就会送到仓库'}`;
  return `${milestone.description}时送（里程碑「${milestone.name}」）${each ? '，每位交付过的成员一件' : ''}${left === null ? '' : `；还差 ${left} 次`}`;
}

/**
 * Everything the card of an item shows, in one sentence for screen readers:
 * 「蓝色棒球帽，头饰，120 金币，成员钱包付，可以买」. `state` is the words on the card (statusText or rewardText).
 */
export function spokenItem(item: WorldCatalogItem, state: string, ownedCount: number, currency: string): string {
  const price = item.reward ? '不出售' : item.payer === 'free' ? '免费' : `${formatCoinAmount(item.price, currency)}，${payerKindText(item)}`;
  return [item.name, itemKindLabel(item), item.payer === 'free' && !item.reward ? '' : price, seasonText(item) ?? '', state,
    state.startsWith('已拥有') ? '' : ownedCountText(ownedCount) ?? ''].filter(Boolean).join('，');
}

export interface ShopSet {
  id: string;
  name: string;
  description?: string;
  items: WorldCatalogItem[];
  progress: SetProgress;
}

/** The sets to show, in the order of the catalog, with how much of each the chosen member and the company have. */
export function shopSets(catalog: Pick<WorldCatalog, 'items' | 'sets'> | null, inventory: readonly Pick<OwnedItem, 'itemId' | 'owner'>[], memberId: string | null): ShopSet[] {
  if (!catalog?.sets) return [];
  return catalog.sets.map(set => {
    const progress = setProgress(catalog, inventory, set.id, memberId);
    const missing = new Set(progress.missing);
    // Off the shelf for good: only for who has it.
    const has = (i: WorldCatalogItem) => inventory.some(o => o.itemId === i.id && (o.owner === 'treasury' || o.owner === `member:${memberId}`));
    const items = itemsOfSet(catalog, set.id).filter(i => !i.retired || (!missing.has(i.id) && has(i)));
    return { ...set, items, progress };
  }).filter(set => set.items.length > 0);
}

export function setProgressText(progress: Pick<SetProgress, 'owned' | 'total' | 'complete'>): string {
  return progress.complete ? `集齐了，一共 ${progress.total} 件` : `已有 ${progress.owned} / ${progress.total} 件`;
}

/**
 * What 「整套试穿」 shows at once: one thing for each place (the first of the set that this build can draw), and the names
 * of what cannot be shown this way (furniture has no place before it is arranged).
 */
export function setPreview(items: readonly WorldCatalogItem[]): { shown: ItemPreview[]; unseen: string[] } {
  const shown = new Map<string, ItemPreview>();
  const unseen: string[] = [];
  for (const item of items) {
    const look = previewOf(item);
    const place = look && (look.kind === 'look' ? look.place : `decor:${look.slot}`);
    if (look && place && !shown.has(place)) shown.set(place, look);
    else unseen.push(item.name);
  }
  return { shown: [...shown.values()], unseen };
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
      report: why.report,
      unsure: true,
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
