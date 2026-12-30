// The shop (block B15, design 6.7): a side panel of the 3D office, 360 wide (an overlay in a narrow
// view) or spread out to 720 (block SW-G), with a search, filters, 往季 and 套装. Tabs by catalog category (block U14: 个人装备, 设施 and 宠物 only while stocked); each item shows its price, who pays (the catalog decides: clothes
// from the member's wallet, the rest from the treasury), and its state for the chosen member. Buying
// asks first (who pays, how much, what is left), then sends one purchase with an idempotency key; the
// kernel's answer decides (prices, balances and "can buy" are never computed here). Failures use the
// shared world copy (describeWorldFailure) plus the design's extra line ("还差 18", "先买「大开间」").
import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import { isEquipmentSlot, type WorldCatalogItem } from '@agent-office/shared/world';
import { Eye, Loader2, Maximize2, Minimize2, X } from 'lucide-react';
import { useOfficeStore } from '../../store/useOfficeStore';
import { purchaseIntentKey, useWorldStore, type PurchaseOutcome, type PurchasePayer } from '../../world/store.ts';
import type { UiError } from '../../api/errors.ts';
import { describeWorldFailure } from '../../world/api.ts';
import { joinWithName } from '../uiNames.ts';
import { currencyName, formatCoinAmount } from './walletFormat.ts';
import {
  CATALOG_OUTDATED_TEXT, SHOP_TABS, balanceAfterText, catalogOutdated, confirmText, equipRoute, groupOf, itemsForTab, ownedCountForItem, paidByMember, payerFor, purchaseFailure, rewardText, setPreview, shopGroups, shopItemStatus,
  shopMembers, shopSets, shownShopTabs, shownTab,
  type ShopItemStatus,
  type ShopTab,
} from './shopModel.ts';
import { NO_FILTER, filterShelf, filterWords, hitsElsewhere, isFiltering, pastLeftOut, priceBandsOf, setMatches, shopSpread, type ShelfRow, type ShopFilter } from './shopFilter.ts';
import { localDay, type LocalDay } from './shopSeason.ts';
import { tellEquipFailure, useShopEntry } from './shopEntry.ts';
import { boughtText, mayConfirm, mayMove, type PurchaseFlow } from './shopFlow.ts';
import { usePressGate } from './usePressGate.ts';
import { useClickBurst } from './useClickBurst.ts';
import { useDialogFocus } from './useDialogFocus.ts';
import { ShopFilters, ShopSearch } from './ShopFilters';
import ShopItemRow, { ShopItemDetail, type ItemPreviewControl } from './ShopItemRow';
import { ShopList } from './ShopList';
import { ShopSets } from './ShopSets';
import { previewOf, type ItemPreview } from '../../office3d/logic/itemPreview.ts';
import { dressingLook } from '../../office3d/hooks/useCameraOrders.ts';
import { setLookPreview, standsAtDesk } from '../../office3d/hooks/useMemberProfile';
import { setDecorPreview } from '../../office3d/hooks/useRoomDecor';
import type { PlacePreviewControl } from '../../office3d/hooks/usePlacePreview';
import { PetRoster } from '../../office3d/ui/PetRoster';

export interface ShopPanelProps {
  onClose: () => void;
  /** Where focus goes when the panel closes (the toolbar's 商店 button). */
  returnTo: React.RefObject<HTMLElement | null>;
  /** The member selected in the office, the default 「给谁买」. */
  defaultMemberId?: string | null;
  onOpenWardrobe?: (memberId: string) => void;
  /** Opens 「布置办公室」 on the page of what was bought. */
  onOpenArrange?: (page: 'furniture' | 'decor') => void;
  /** Members on screen in the office: only on them can something be tried on. Without it, everybody. */
  visibleIds?: readonly string[];
  /** Shows a pet of the company in the office, by its asset key; `can`: it is out today. */
  seePet?: { can: (assetKey: string) => boolean; go: (assetKey: string) => void };
  /** Shows a piece of furniture where it would stand (看看摆哪); absent: there is no picture to show it in. */
  place?: PlacePreviewControl;
  /** Told at once who the camera is to look at (office3d/hooks/useCameraOrders.ts); '': nobody any more. */
  lookAt?: (who: string) => void;
  /** Width of the view the panel lies in: what 「展开」 can do there. Without it, all of it. */
  viewWidth?: number;
}

const NOTHING_SHOWN: readonly ItemPreview[] = [];
/** What `trying` holds while a whole set is tried on, before its id. */
const WHOLE_SET = 'set:';

/** Today by this computer's clock; a shop left open over midnight changes its seasons with it. */
function useToday(): LocalDay {
  const [today, setToday] = useState(() => localDay());
  useEffect(() => {
    const timer = window.setInterval(() => setToday((was) => {
      const now = localDay();
      return now.day === was.day && now.month === was.month ? was : now;
    }), 60_000);
    return () => window.clearInterval(timer);
  }, []);
  return today;
}

export function ShopPanel({ onClose, returnTo, defaultMemberId = null, onOpenWardrobe, onOpenArrange, visibleIds, seePet, place, lookAt, viewWidth = Infinity }: ShopPanelProps) {
  const world = useWorldStore();
  const agents = useOfficeStore((s) => s.agents);
  const entry = useShopEntry();
  const currency = currencyName(world.catalog);
  const panelRef = useRef<HTMLDivElement | null>(null);
  const titleId = useId();
  const tabsId = useId();
  const [wantedTab, setTab] = useState<ShopTab>(entry.tab);
  // 个人装备, 设施 and 宠物 show only while the catalog has something in them; a tab asked for that is not
  // shown (nothing to list yet) falls back to 服装.
  const shownTabs = useMemo(() => shownShopTabs(world.catalog, world.inventory), [world.catalog, world.inventory]);
  const tab = shownTab(wantedTab, shownTabs);
  const members = useMemo(() => shopMembers(world.members, agents), [world.members, agents]);
  const [chosen, setMemberId] = useState<string | null>(entry.memberId ?? defaultMemberId);
  // The chosen member, or the first one when nobody (or somebody who left) is chosen.
  const memberId = chosen && members.some((m) => m.agentId === chosen) ? chosen : members[0]?.agentId ?? null;
  const [flow, setFlow] = useState<PurchaseFlow | null>(null);
  // Who pays for the purchase the flow is about (state, so it can be set while showing a result on render).
  const [flowPayer, setFlowPayer] = useState<PurchasePayer | null>(null);
  const alive = useRef(true);
  useEffect(() => () => { alive.current = false; }, []);

  const today = useToday();
  const [filter, setFilter] = useState<ShopFilter>(NO_FILTER);
  const [filtersOpen, setFiltersOpen] = useState(false);
  /** 套装 instead of the tabs, and the set that is open there. */
  const [bySet, setBySet] = useState(false);
  const [openSet, setOpenSet] = useState<string | null>(null);

  // Something is being bought (here, or by a request this panel did not start): nothing else may start, and
  // a new request to open the shop waits until it ends, so its result is not switched away (review fix 6, 8).
  const busyNow = flow?.stage === 'busy';
  const buying = Object.values(world.purchases).find((p) => p.inFlight) ?? null;
  const buyingItem = buying ? world.catalog?.items.find((i) => i.id === buying.itemId) ?? null : null;
  const waitNoteId = useId();

  // A new request (the wallet's 「去商店」, another toolbar click) takes its tab and member.
  const [seenSeq, setSeenSeq] = useState(entry.seq);
  if (seenSeq !== entry.seq && !busyNow && !buying) {
    setSeenSeq(entry.seq);
    setFlow(null);
    setTab(entry.tab);
    setFilter(NO_FILTER);
    setBySet(false);
    if (entry.memberId) setMemberId(entry.memberId);
  }
  useEffect(() => { void useWorldStore.getState().loadCatalog(); }, []);

  const closeRef = useRef(onClose);
  useEffect(() => { closeRef.current = onClose; }, [onClose]);
  const stableClose = useCallback(() => closeRef.current(), []);
  // '.o3d': a click on the office's toolbar or picture leaves Esc to this panel (review fix 3).
  useDialogFocus(panelRef, true, stableClose, returnTo, '.o3d');
  // A key held down does one step of buying, not all of them.
  usePressGate(panelRef);
  // Nor does a burst of clicks: its rest does not press what comes to lie under the pointer, in the shop or outside it.
  useClickBurst(panelRef, '.o3d-shop-flow');
  // 买 turns into the confirmation and back: focus follows each step of the flow (取消 of the confirmation, the result, or
  // 知道了 of the failure; never a button that spends; then the item's 买 again). Focus that falls to nowhere in between is taken back
  // to the panel by useDialogFocus, so Esc keeps closing the shop and nothing else.
  const lastItem = useRef<string | null>(null);
  const flowKey = flow ? flow.itemId + ':' + flow.stage : null;
  useEffect(() => {
    const panel = panelRef.current;
    if (!panel) return;
    const active = document.activeElement;
    const somewhere = active && active !== document.body && active !== panel ? active : null;
    if (somewhere && !panel.contains(somewhere)) return;
    // On its way now: who pressed 确认购买 stays on it, which says 正在买 (neither button does anything meanwhile).
    if (flowKey?.endsWith(':busy') && somewhere?.closest('.o3d-shop-flow')) return;
    // Closed by something else (a letter typed in the search, a filter, another tab): the focus is that one's.
    if (!flowKey && somewhere && !somewhere.closest(`[data-item-id="${lastItem.current}"]`)) return;
    const target = panel.querySelector<HTMLElement>('[data-flow-focus]')
      ?? (lastItem.current ? panel.querySelector<HTMLElement>(`[data-item-id="${lastItem.current}"] [data-testid=shop-buy]:not([disabled])`)
        // Bought, so there is no 买 any more: the item itself.
        ?? panel.querySelector<HTMLElement>(`[data-testid=shop-item][data-item-id="${lastItem.current}"]`) : null);
    if (target && target !== active) target.focus({ preventScroll: true });
    // The last one the filters showed was bought (else ShopList went on to the item beside it): to what hides it.
    if (!target && lastItem.current && !somewhere) {
      (panel.querySelector<HTMLElement>('[data-testid=shop-filters] [aria-pressed="true"]:not([disabled])')
        ?? panel.querySelector<HTMLElement>('[data-testid=shop-filters-toggle]') ?? searchRef.current)?.focus();
    }
    (target?.closest('.o3d-shop-flow') ?? target)?.scrollIntoView({ block: 'nearest' });
  }, [flowKey]);
  // 现在换上 goes away once it is done, and the focus on it with it: on to 「好的」. Somebody who
  // went on to something else in the shop meanwhile stays there.
  const equipStep = flow?.stage === 'done' ? (typeof flow.equip === 'string' ? flow.equip : 'failed') : null;
  useEffect(() => {
    const panel = panelRef.current;
    const active = document.activeElement;
    if (!panel || (equipStep !== 'done' && equipStep !== 'failed') || (active && active !== document.body && active !== panel)) return;
    panel.querySelector<HTMLElement>('[data-flow-focus]')?.focus({ preventScroll: true });
  }, [equipStep]);

  const busy = busyNow;
  /** The way to every other filter, tab, set and member: closes an open 「确认购买」 first, and waits for a purchase. */
  const move = (go: () => void) => {
    if (!mayMove(flow)) return;
    setFlow(null);
    go();
  };
  const [said, setSaid] = useState('');

  // Looking at something before it is bought: only the picture of the office changes, for one item at a time. It stays
  // through searching and filtering, with 「不看了」 always at the foot of the panel, and goes with the tab, the member, the
  // connection and the panel, and once the item is really in use.
  const [trying, setTrying] = useState<string | null>(null);
  const connected = useOfficeStore((s) => s.wsStatus === 'connected');
  const [triedFor, setTriedFor] = useState(`${tab}|${memberId}`);
  if (triedFor !== `${tab}|${memberId}`) {
    setTriedFor(`${tab}|${memberId}`);
    setTrying(null);
  }
  const [triedBySet, setTriedBySet] = useState(bySet);
  if (triedBySet !== bySet) {
    setTriedBySet(bySet);
    setTrying(null);
  }
  if (!connected && trying) setTrying(null);
  /** `shown`: what of it is drawn; clothes are on somebody, whom the camera goes to. */
  const tryOn = (id: string | null, shown: readonly ItemPreview[] = NOTHING_SHOWN) => {
    const looks = shown.flatMap((p) => (p.kind === 'look' ? [p] : []));
    lookAt?.(looks.length && memberId ? dressingLook('try', memberId, standsAtDesk(looks)) : '');
    setTrying(id);
  };
  const sets = useMemo(() => shopSets(world.catalog, world.inventory, memberId), [world.catalog, world.inventory, memberId]);
  const looking = useMemo(() => {
    if (!trying) return NOTHING_SHOWN;
    if (trying.startsWith(WHOLE_SET)) return setPreview(sets.find((x) => WHOLE_SET + x.id === trying)?.items ?? []).shown;
    const item = world.catalog?.items.find((i) => i.id === trying);
    const one = item ? previewOf(item) : null;
    return one ? [one] : NOTHING_SHOWN;
  }, [trying, world.catalog, sets]);
  useEffect(() => {
    const looks = memberId ? looking.flatMap((p) => (p.kind === 'look' ? [{ agentId: memberId, place: p.place, assetKey: p.assetKey }] : [])) : [];
    setLookPreview(looks);
    setDecorPreview(looking.flatMap((p) => (p.kind === 'decor' ? [{ slot: p.slot, assetKey: p.assetKey }] : [])));
    useShopEntry.setState({ tryMember: looks.length ? memberId : null });
  }, [looking, memberId]);
  useEffect(() => () => {
    setLookPreview(null);
    setDecorPreview(null);
    useShopEntry.setState({ tryMember: null });
  }, []);

  // Furniture is looked at in the place it would get (block SW-H). Looking buys nothing and keeps nothing: `show` only draws.
  const placedItem = trying ? world.catalog?.items.find((i) => i.id === trying && i.category === 'furniture') : undefined;
  const placing = placedItem && place?.about(placedItem)?.blocked === null ? placedItem.id : null;
  if (placedItem && !placing) setTrying(null);
  const showPlace = place?.show;
  useEffect(() => { showPlace?.(placing); }, [showPlace, placing]);
  useEffect(() => () => showPlace?.(null), [showPlace]);

  // 「不看了」 at the foot goes away with what it ends: back to 试穿 of the item, where that is drawn, else to the search.
  const looked = useRef<string | null>(null);
  const stopLooking = () => {
    looked.current = trying;
    tryOn(null);
  };
  useEffect(() => {
    const was = looked.current;
    const panel = panelRef.current;
    if (trying || !was || !panel) return;
    looked.current = null;
    (panel.querySelector<HTMLElement>(was.startsWith(WHOLE_SET) ? '[data-testid=shop-set-try]' : `[data-item-id="${was}"] [data-testid=shop-try]`) ?? searchRef.current)?.focus();
  }, [trying]);

  const memberName = members.find((m) => m.agentId === memberId)?.name ?? memberId ?? '';
  const allItems = useMemo(() => itemsForTab(world.catalog, tab, world.inventory), [world.catalog, tab, world.inventory]);
  const shelf = useMemo((): ShelfRow[] => allItems.map((item) => ({
    item, status: shopItemStatus(world, item, memberId, today), ownedCount: ownedCountForItem(world, item, memberId),
  })), [allItems, world, memberId, today]);
  const seasonal = useMemo(() => {
    const past = shelf.filter((r) => r.status.kind === 'outOfSeason').length;
    return { now: shelf.filter((r) => r.item.availability).length - past, past };
  }, [shelf]);
  const tabSets = useMemo(() => (world.catalog?.sets ?? []).filter((x) => allItems.some((i) => i.sets?.includes(x.id))), [world.catalog, allItems]);
  const prices = useMemo(() => priceBandsOf(allItems), [allItems]);
  const sold = tab !== 'character';
  // The filters are kept from tab to tab; one this tab has nothing for (and shows no button for) does not count here.
  const active = useMemo((): ShopFilter => (sold ? {
    ...filter,
    season: filter.season === 'now' && !seasonal.now ? 'all' : filter.season === 'past' && !seasonal.past ? 'all' : filter.season,
    set: tabSets.some((x) => x.id === filter.set) ? filter.set : null,
    price: prices.some((x) => x.id === filter.price) ? filter.price : null,
  } : { ...NO_FILTER, query: filter.query }), [filter, sold, seasonal, tabSets, prices]);
  const flowItem = flow?.itemId ?? null;
  const items = useMemo(() => filterShelf(shelf, active, flowItem), [shelf, active, flowItem]);
  const groups = useMemo(() => {
    const inAll = filterShelf(shelf, { ...active, group: null });
    const all = shopGroups(allItems).map((g) => ({ id: g.id as string | null, label: g.label, count: inAll.filter((r) => groupOf(r.item)?.id === g.id).length }));
    return all.length ? [{ id: null, label: '全部', count: inAll.length }, ...all] : [];
  }, [shelf, active, allItems]);
  const past = useMemo(() => pastLeftOut(shelf, active), [shelf, active]);
  const elsewhere = useMemo(() => hitsElsewhere(world.catalog, world.inventory, shownTabs, tab, active.query), [world.catalog, world.inventory, shownTabs, tab, active.query]);
  const shownSets = useMemo(() => sets.filter((x) => setMatches(x, filter.query)), [sets, filter.query]);
  // A catalog read again may have no sets any more.
  const setsShown = bySet && sets.length > 0;
  const openedSet = setsShown ? shownSets.find((x) => x.id === openSet) ?? null : null;
  const tabInfo = shownTabs.find((t) => t.id === tab) ?? SHOP_TABS[0];

  const spread = shopSpread(entry.wide, viewWidth, looking.length > 0 || !!placing);
  const changeFilter = (next: Partial<ShopFilter>) => move(() => setFilter((f) => ({ ...f, ...next })));
  const clearFilter = () => {
    changeFilter({ ...NO_FILTER, sort: filter.sort });
    searchRef.current?.focus();
  };
  // Another tab, view or member ends a try-on: that is asked of the camera here, where it is pressed.
  const pickTab = (next: ShopTab) => move(() => {
    if (next !== tab) tryOn(null);
    setTab(next);
    if (next !== tab) setFilter((f) => ({ ...f, group: null }));
  });
  const pickView = (next: boolean) => move(() => {
    if (next !== bySet) tryOn(null);
    setBySet(next);
  });
  const pickMember = (next: string | null) => move(() => {
    if (next !== memberId) tryOn(null);
    setMemberId(next);
  });
  const pickSet = (id: string | null) => move(() => {
    tryOn(null);
    setOpenSet(id);
  });
  /** The set an item is of, from the item: open among the sets, with the focus on it. What is searched for stays (the item is found by it). */
  const toSet = useRef<string | null>(null);
  const showSet = (id: string) => move(() => {
    toSet.current = id;
    if (!bySet) tryOn(null);
    setBySet(true);
    setOpenSet(id);
  });
  useEffect(() => {
    const head = toSet.current && bySet ? panelRef.current?.querySelector<HTMLElement>(`[data-set-id="${toSet.current}"] [data-testid=shop-set-open]`) : null;
    if (!head) return;
    toSet.current = null;
    head.focus({ preventScroll: true });
    head.scrollIntoView({ block: 'start' });
  }, [bySet, openSet]);

  // 「/」 anywhere in the shop goes to the search; ↓ in the search goes to the goods.
  const searchRef = useRef<HTMLInputElement>(null);
  const filtersId = useId();
  const keysId = useId();
  useEffect(() => {
    const panel = panelRef.current;
    if (!panel) return;
    const onKeyDown = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement;
      if (e.isComposing || e.ctrlKey || e.metaKey || e.altKey) return;
      if (e.key === '/' && !target.closest('input, select, textarea') && searchRef.current) {
        e.preventDefault();
        searchRef.current.focus();
        searchRef.current.select();
      } else if (e.key === 'ArrowDown' && target === searchRef.current) {
        const first = panel.querySelector<HTMLElement>('[data-testid=shop-item][tabindex="0"]') ?? panel.querySelector<HTMLElement>('[data-testid=shop-set-open]');
        if (!first) return;
        e.preventDefault();
        first.focus();
      }
    };
    panel.addEventListener('keydown', onKeyDown);
    return () => panel.removeEventListener('keydown', onKeyDown);
  }, []);

  // What stays at the top while the goods scroll covers this much of the panel: scrolling something into view counts it.
  const headRef = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    const head = headRef.current;
    if (!head) return;
    const observer = new ResizeObserver(() => panelRef.current?.style.setProperty('--shop-head', `${head.offsetHeight}px`));
    observer.observe(head);
    return () => observer.disconnect();
  }, []);
  const onTabKey = (e: React.KeyboardEvent<HTMLButtonElement>) => {
    const at = shownTabs.findIndex((t) => t.id === tab);
    const to = e.key === 'ArrowRight' ? at + 1 : e.key === 'ArrowLeft' ? at - 1 : e.key === 'Home' ? 0 : e.key === 'End' ? shownTabs.length - 1 : null;
    if (to === null) return;
    e.preventDefault();
    const next = shownTabs[(to + shownTabs.length) % shownTabs.length].id;
    pickTab(next);
    panelRef.current?.querySelector<HTMLButtonElement>(`[data-shop-tab="${next}"]`)?.focus();
  };

  const balanceFor = (payer: PurchasePayer) => (payer.kind === 'member' ? world.balances.members[payer.agentId] ?? 0 : world.balances.treasury);
  const nameFor = (payer: PurchasePayer) => (payer.kind === 'member' ? members.find((m) => m.agentId === payer.agentId)?.name ?? payer.agentId : '公司金库');

  const startBuy = (item: WorldCatalogItem) => {
    const payer = payerFor(item, memberId);
    if (!payer || busy) return;
    setFlowPayer(payer);
    lastItem.current = item.id;
    setSaid('');
    setFlow({ itemId: item.id, stage: 'confirm', text: confirmText(item, payer, nameFor(payer), balanceFor(payer), currency) });
  };

  /** What a purchase's outcome looks like in its row. An unknown result is never called a failure. */
  function flowFromOutcome(item: WorldCatalogItem, payer: PurchasePayer, outcome: PurchaseOutcome, text: string): PurchaseFlow {
    if (outcome.ok && outcome.confirmedLater) {
      // The answer was lost; the ledger shows this purchase's entry (review round 3, N3).
      return {
        itemId: item.id, stage: 'done', ownedId: outcome.response.owned.id, duplicate: false, equip: 'idle', balanceText: null,
        note: '刚才没收到本地服务的回答；账本里已经有这一笔，确认买成了，只扣了一次。',
      };
    }
    if (outcome.ok) {
      return {
        itemId: item.id, stage: 'done', ownedId: outcome.response.owned.id, duplicate: outcome.duplicate, equip: 'idle',
        balanceText: balanceAfterText(outcome.response, payer, nameFor(payer), currency),
      };
    }
    const failure = purchaseFailure(outcome.error, { item, data: useWorldStore.getState(), payer, currency, unknown: outcome.unknown });
    if (failure.refreshCatalog) void useWorldStore.getState().loadCatalog(true);
    return { itemId: item.id, stage: 'failed', failure, retryable: outcome.retryable, unknown: outcome.unknown, text };
  }

  const confirm = async (item: WorldCatalogItem) => {
    const payer = flowPayer;
    if (!payer || !mayConfirm(flow, item.id)) return;
    const text = flow.text;
    setFlow({ itemId: item.id, stage: 'busy', text });
    const outcome = await useWorldStore.getState().purchase(item.id, payer);
    if (!alive.current) return;
    // Shown here: not again when the shop opens next time.
    const seen = useWorldStore.getState().lastPurchase;
    if (seen && seen.itemId === item.id) useWorldStore.getState().clearLastPurchase(seen.seq);
    setFlow(flowFromOutcome(item, payer, outcome, text));
  };

  /** Why nothing can be shown in the office now; `worn`: on the member. */
  const cannotShow = (worn: boolean): string | null => (!connected ? '和本地服务断开了，连上后再看'
    : worn && !memberId ? '先选给谁买'
    : worn && visibleIds && !visibleIds.includes(memberId ?? '') ? '这位成员现在不在办公室里，看不到试穿的样子' : null);

  /** 试穿 / 看看效果 / 看看摆哪 of a row: for what this build can draw and nobody has yet (or while it is being looked at). */
  const previewFor = (item: WorldCatalogItem, status: ShopItemStatus): ItemPreviewControl | undefined => {
    const on = trying === item.id;
    if (item.category === 'furniture') {
      const spot = place?.about(item);
      if (!spot || (!on && status.kind === 'owned')) return undefined;
      return {
        on,
        label: '看看摆哪',
        note: `箭头指着、四个角框住的就是${spot.where ?? ''}。照现在的布置，${status.kind === 'owned' ? '' : '买下后'}点「摆上」会先放在这里，还能再挪。`
          + (status.kind === 'owned' ? '已经是公司的了；画面里看到的还是试看，不会保存。' : '只是看看：这样看不会购买，也不会保存。'),
        blocked: cannotShow(false) ?? spot.blocked,
        tell: connected && spot.blocked !== null,
        toggle: () => {
          tryOn(on ? null : item.id);
          if (!on) place?.press(item.id);
        },
      };
    }
    const what = previewOf(item);
    if (!what || (!on && (status.kind === 'owned' || status.kind === 'equipped'))) return undefined;
    const worn = what.kind === 'look';
    return {
      on,
      label: worn ? '试穿' : '看看效果',
      // Bought while it is being looked at: it is theirs now, but what the office shows is still only the look.
      note: status.kind === 'owned' ? `已经买到，还没${worn ? '穿' : '换'}上；现在看到的还是试看。`
        : worn ? joinWithName(['正在给', memberName, '试穿：只是看看，不会保存。']) : '办公室里正在看这件：只是看看，不会保存。',
      blocked: cannotShow(worn),
      toggle: () => (on ? tryOn(null) : tryOn(item.id, [what])),
    };
  };

  /** 整套试穿 of the open set: all of it that can be drawn, at once. */
  const previewOfSet = (): ItemPreviewControl | undefined => {
    if (!openedSet) return undefined;
    const { shown, unseen } = setPreview(openedSet.items);
    if (shown.length === 0) return undefined;
    const worn = shown.some((p) => p.kind === 'look');
    const id = WHOLE_SET + openedSet.id;
    return {
      on: trying === id,
      label: worn ? '整套试穿' : '整套看看',
      note: (worn ? joinWithName(['正在给', memberName, '试穿整套：只是看看，不会保存。']) : '办公室里正在看整套：只是看看，不会保存。')
        + (unseen.length ? `没一起显示的：${unseen.join('、')}。` : ''),
      blocked: cannotShow(worn),
      toggle: () => (trying === id ? tryOn(null) : tryOn(id, shown)),
    };
  };

  // Whether the result can still be read where 「现在换上」 was pressed: not once the shop, or that step of it, is gone.
  const shownStep = useRef(flow);
  useEffect(() => { shownStep.current = flow; }, [flow]);
  const failedLate = (item: WorldCatalogItem, { unsure, cause }: UiError, who = '') => {
    const step = shownStep.current;
    if (alive.current && step?.stage === 'done' && step.itemId === item.id) return;
    tellEquipFailure(`${joinWithName([who, `${unsure ? '不确定有没有换上' : '没换上'}「${item.name}」`])}：${cause}。`);
  };

  // The try-on ends once it is done, but the camera is asked for now: whatever is pressed meanwhile is pressed after this.
  const equipNow = async (item: WorldCatalogItem) => {
    const payer = flowPayer;
    if (flow?.stage === 'done' && item.category === 'decor' && item.decorSlot && payer?.kind === 'treasury') {
      lookAt?.('');
      tellEquipFailure('');
      setFlow({ ...flow, equip: 'busy' });
      const outcome = await useWorldStore.getState().chooseDecor(item.decorSlot, flow.ownedId);
      // Something else chosen meanwhile is no failure, it is what was pressed last.
      if (!outcome.ok && outcome.reason === 'refused') failedLate(item, describeWorldFailure('arrangeOffice', outcome.error));
      if (!alive.current) return;
      setTrying(null);
      const failed = outcome.ok ? null : outcome.reason === 'refused' ? describeWorldFailure('arrangeOffice', outcome.error).headline : '没换上：又选了别的装修。';
      setFlow((f) => (f && f.stage === 'done' && f.itemId === item.id ? { ...f, equip: failed ? { failed } : 'done' } : f));
      return;
    }
    // Only slots the equipment routes take ('now'); a 'soon' item has no 「现在换上」 at all.
    if (!flow || flow.stage !== 'done' || equipRoute(item) !== 'now' || !isEquipmentSlot(item.slot) || payer?.kind !== 'member') return;
    const ownedId = flow.ownedId;
    lookAt?.('');
    tellEquipFailure('');
    setFlow({ ...flow, equip: 'busy' });
    const outcome = await useWorldStore.getState().equip(payer.agentId, item.slot, ownedId);
    if (!outcome.ok) failedLate(item, describeWorldFailure('equipItem', outcome.error), members.find((m) => m.agentId === payer.agentId)?.name);
    if (!alive.current) return;
    setTrying(null);
    setFlow((f) => (f && f.stage === 'done' && f.itemId === item.id
      ? { ...f, equip: outcome.ok ? 'done' : { failed: describeWorldFailure('equipItem', outcome.error).headline } } : f));
  };

  // The result of a purchase this panel did not see end (closed meanwhile, or opened while it ran): shown
  // once, on its item's tab, then dropped from the store (review fix 7).
  const last = world.lastPurchase;
  const [shownSeq, setShownSeq] = useState(0);
  const lastItem2 = last ? world.catalog?.items.find((i) => i.id === last.itemId) ?? null : null;
  if (last && lastItem2 && last.seq !== shownSeq && !(busyNow && flow?.itemId === last.itemId)) {
    setShownSeq(last.seq);
    setFlowPayer(last.payer);
    setTab(lastItem2.category);
    setBySet(false);
    setFilter(NO_FILTER);
    setFlow(flowFromOutcome(lastItem2, last.payer, last.outcome, ''));
  }
  useEffect(() => { if (shownSeq) useWorldStore.getState().clearLastPurchase(shownSeq); }, [shownSeq]);

  const walletText = memberId ? `${joinWithName([memberName, '的钱包'])}：${formatCoinAmount(world.balances.members[memberId] ?? 0, currency)}` : '';
  const treasuryText = `公司金库：${formatCoinAmount(world.balances.treasury, currency)}`;
  const header = paidByMember(tab) ? walletText : treasuryText;

  /** 取消, 知道了 and 好的; what was bought is said again, as the focus moves on. */
  const closeFlow = (item: WorldCatalogItem, bought: boolean) => {
    setFlow(null);
    if (bought) setSaid(boughtText(item.name, setsShown || filterShelf(shelf, active).some((r) => r.item.id === item.id)));
  };

  const itemProps = (row: ShelfRow) => {
    const { item, status, ownedCount } = row;
    const payer = payerFor(item, memberId);
    const shownFlow = flow && flow.itemId === item.id ? withOwnership(flow, status, item) : null;
    return {
      item, status, ownedCount, currency,
      how: item.reward ? rewardText(item, world.memberStats) : undefined,
      flow: shownFlow,
      sets: (world.catalog?.sets ?? []).filter((x) => item.sets?.includes(x.id) && x.id !== openedSet?.id),
      onSet: showSet,
      inFlight: payer ? !!world.purchases[purchaseIntentKey(item.id, payer)]?.inFlight : false,
      waitNoteId: buying && buying.itemId !== item.id ? waitNoteId : null,
      preview: previewFor(item, status),
      onBuy: () => startBuy(item),
      onConfirm: () => void confirm(item),
      onCancel: () => closeFlow(item, shownFlow?.stage === 'done'),
      onWardrobe: equipRoute(item) === 'now' && onOpenWardrobe && flowPayer?.kind === 'member'
        ? () => onOpenWardrobe((flowPayer as { agentId: string }).agentId) : undefined,
      onSee: item.category === 'pet' && seePet?.can(item.assetKey) ? () => seePet.go(item.assetKey) : undefined,
      onArrange: onOpenArrange && (item.category === 'furniture' || item.category === 'decor') ? () => onOpenArrange(item.category as 'furniture' | 'decor') : undefined,
    };
  };
  const goods = (rows: readonly ShelfRow[], label: string, startKey: string) => (
    <ShopList
      rows={rows}
      cols={spread.cols}
      label={label}
      describedBy={keysId}
      scroller={panelRef}
      startKey={startKey}
      pinned={[flowItem, trying]}
      cell={(row, place) => {
        const { item } = row;
        return <ShopItemRow {...itemProps(row)} {...place} onEquip={equipRoute(item) === 'now' ? () => void equipNow(item) : undefined} />;
      }}
      detail={(row) => {
        const { item } = row;
        const props = itemProps(row);
        return props.flow || props.preview?.on
          ? <ShopItemDetail {...props} pictured onEquip={equipRoute(item) === 'now' ? () => void equipNow(item) : undefined} /> : null;
      }}
    />
  );
  const memberPicker = (
    <label className="o3d-row">
      <span className="o3d-panel__note">给谁买</span>
      <select
        className="o3d-select"
        data-testid="shop-member-select"
        value={memberId ?? ''}
        disabled={busy || members.length === 0}
        onChange={(e) => pickMember(e.target.value || null)}
      >
        {members.length === 0 && <option value="">还没有成员</option>}
        {members.map((m) => <option key={m.agentId} value={m.agentId}>{m.name}</option>)}
      </select>
    </label>
  );
  const notes = (
    <>
      {catalogOutdated(world) && <div className="o3d-panel__note" role="status" data-testid="shop-catalog-outdated">{CATALOG_OUTDATED_TEXT}</div>}
      {buying && (
        <p className="o3d-panel__note" role="status" id={waitNoteId} data-testid="shop-buying-note">
          正在买「{buyingItem?.name ?? buying.itemId}」，等它有了结果再买别的。
        </p>
      )}
      <span id={keysId} className="sr-only">上下左右键选商品，回车购买，Tab 到这件商品的按钮，斜杠键回到搜索。</span>
    </>
  );
  const why = filterWords(active, groups.find((g) => g.id === active.group)?.label, tabSets.find((x) => x.id === active.set)?.name);
  const lookedAt = !trying || (looking.length === 0 && !placing) ? null
    : trying.startsWith(WHOLE_SET) ? `整套「${sets.find((x) => WHOLE_SET + x.id === trying)?.name ?? ''}」`
    : `「${world.catalog?.items.find((i) => i.id === trying)?.name ?? ''}」`;
  const search = (
    <ShopSearch filter={filter} onChange={changeFilter} inputRef={searchRef} filtersId={filtersId} open={filtersOpen}
      onToggle={spread.wide || setsShown || !sold ? undefined : () => setFiltersOpen((v) => !v)} />
  );

  return (
    <div
      ref={panelRef}
      className="o3d-panel o3d-panel--wide o3d-shop ao-panel-scroll"
      role="dialog"
      aria-modal="false"
      aria-labelledby={titleId}
      tabIndex={-1}
      data-testid="shop-panel"
      data-spread={spread.wide || undefined}
    >
      <div className="o3d-shop-head" ref={headRef}>
        <div className="o3d-row">
          <h2 id={titleId} className="o3d-panel__title o3d-row__label" style={{ margin: 0 }}>商店</h2>
          {sets.length > 0 && (
            <div className="o3d-shop-view" role="group" aria-label="怎么逛">
              <button type="button" className="o3d-btn" data-testid="shop-view-tabs" aria-pressed={!setsShown} disabled={busy} onClick={() => pickView(false)}>分类</button>
              <button type="button" className="o3d-btn" data-testid="shop-view-sets" aria-pressed={setsShown} disabled={busy} onClick={() => pickView(true)}>套装</button>
            </div>
          )}
          {spread.canWiden && (
            <button type="button" className="o3d-btn o3d-card__close" data-testid="shop-widen" aria-pressed={entry.wide} aria-label="展开商店" title={entry.wide ? '收回窄版' : '展开成宽版'}
              onClick={() => useShopEntry.setState({ wide: !entry.wide })}>
              {entry.wide ? <Minimize2 size={14} aria-hidden="true" /> : <Maximize2 size={14} aria-hidden="true" />}
            </button>
          )}
          <button type="button" className="o3d-btn o3d-card__close" aria-label="关闭商店" onClick={onClose}>
            <X size={14} aria-hidden="true" />
          </button>
        </div>
        {world.status === 'ready' && world.catalog && (
          <>
            {!setsShown && (
              <div className="o3d-shop-tabs" role="tablist" aria-label="商品分类">
                {shownTabs.map((t) => (
                  <button
                    key={t.id}
                    type="button"
                    role="tab"
                    data-shop-tab={t.id}
                    data-testid={`shop-tab-${t.id}`}
                    id={`${tabsId}-tab-${t.id}`}
                    aria-controls={`${tabsId}-panel`}
                    aria-selected={t.id === tab}
                    tabIndex={t.id === tab ? 0 : -1}
                    className="o3d-btn"
                    onClick={() => pickTab(t.id)}
                    onKeyDown={onTabKey}
                  >
                    {t.label}
                  </button>
                ))}
              </div>
            )}
            {search}
          </>
        )}
      </div>
      <Body
        world={world}
        render={() => (setsShown ? (
          <div className="o3d-shop-body" data-testid="shop-sets">
            {memberPicker}
            <div className="o3d-panel__note" data-testid="shop-balance">{[walletText, treasuryText].filter(Boolean).join('　')}</div>
            <div className="o3d-panel__note">衣服和个人装备由选中的成员付，家具和装修由公司金库付；进度也按这两边各有什么来算。</div>
            {notes}
            {shownSets.length === 0 && <p className="o3d-panel__note" data-testid="shop-empty">没有找到这样的套装。</p>}
            <ShopSets sets={shownSets} open={openedSet?.id ?? null} today={today} disabled={busy} preview={previewOfSet()}
              onOpen={pickSet}>
              {openedSet && goods(openedSet.items.map((item) => ({
                item, status: shopItemStatus(world, item, memberId, today), ownedCount: ownedCountForItem(world, item, memberId),
              })), `「${openedSet.name}」里的商品`, openedSet.id)}
            </ShopSets>
          </div>
        ) : (
          <div role="tabpanel" id={`${tabsId}-panel`} aria-labelledby={`${tabsId}-tab-${tab}`} className="o3d-shop-columns">
            <div className="o3d-shop-side">
              {paidByMember(tab) && memberPicker}
              <div className="o3d-panel__note" data-testid="shop-balance">{header}</div>
              {sold && (spread.wide || filtersOpen) && (
                <ShopFilters id={filtersId} filter={active} offer={{ sold, prices, seasonal, sets: tabSets }} disabled={busy} onChange={changeFilter} />
              )}
            </div>
            <div className="o3d-shop-body">
              <div className="o3d-panel__note">{tabInfo.note}</div>
              {tab === 'pet' && <PetRoster />}
              {notes}
              {groups.length > 0 && (
                <div className="o3d-shop-groups" role="group" aria-label={`${tabInfo.label}里只看`}>
                  {groups.map((g) => (
                    <button
                      key={g.id ?? 'all'}
                      type="button"
                      className="o3d-btn"
                      data-testid={`shop-group-${g.id ?? 'all'}`}
                      aria-pressed={g.id === active.group}
                      disabled={busy}
                      onClick={() => changeFilter({ group: g.id })}
                    >
                      {g.label} {g.count}
                    </button>
                  ))}
                </div>
              )}
              <div className="o3d-shop-found">
                <span className="o3d-panel__note" role="status" data-testid="shop-found">{isFiltering(active) ? `找到 ${items.length} 件` : ''}</span>
                {isFiltering(active) && <button type="button" className="o3d-linkish o3d-shop-link" data-testid="shop-clear" disabled={busy} onClick={clearFilter}>清除条件</button>}
              </div>
              {elsewhere.length > 0 && (
                <div className="o3d-shop-groups" role="group" aria-label="别的分类里也找到了">
                  <span className="o3d-panel__note o3d-shop-elsewhere">别的分类里也有：</span>
                  {elsewhere.map((t) => (
                    <button key={t.id} type="button" className="o3d-btn o3d-btn--quiet" data-testid={`shop-elsewhere-${t.id}`} disabled={busy} onClick={() => { pickTab(t.id); searchRef.current?.focus(); }}>
                      {t.label} {t.count}
                    </button>
                  ))}
                </div>
              )}
              {items.length === 0 ? (
                <>
                  <p className="o3d-panel__note" data-testid="shop-empty">{isFiltering(active) ? '没有符合条件的商品。' : past.length > 0 ? '这一类现在都过季了。' : '这一类还没有商品。'}</p>
                  {why && <p className="o3d-panel__note" data-testid="shop-empty-why">现在开着的条件：{why}。去掉一个，或者点「清除条件」再看。</p>}
                </>
              ) : goods(items, `${tabInfo.label}商品`, JSON.stringify([tab, active]))}
              {past.length > 0 && (
                <button type="button" className="o3d-linkish o3d-shop-link" data-testid="shop-past-more" disabled={busy} onClick={() => { changeFilter({ season: 'past' }); searchRef.current?.focus(); }}>
                  往季还有 {past.length} 件，到了季节会再来，看看有哪些
                </button>
              )}
            </div>
          </div>
        ))}
      />
      {lookedAt && (
        <div className="o3d-shop-foot" data-testid="shop-looking">
          <Eye size={14} aria-hidden="true" />
          <span className="o3d-row__label">{looking.some((p) => p.kind === 'look') ? '正在试穿' : '正在看'}{lookedAt}{placing ? '摆哪' : ''}</span>
          <button type="button" className="o3d-btn" data-testid="shop-looking-stop" onClick={stopLooking}>不看了</button>
        </div>
      )}
      <p className="sr-only" role="status" data-testid="shop-said">{said}</p>
    </div>
  );
}

/**
 * A purchase whose answer was lost, for an item that can be owned only once: when the world read again
 * shows it owned, it was bought, and the row says so instead of the unknown result.
 */
function withOwnership(flow: PurchaseFlow, status: ShopItemStatus, item: WorldCatalogItem): PurchaseFlow {
  if (flow.stage !== 'failed' || !flow.unknown || item.stackable || (status.kind !== 'owned' && status.kind !== 'equipped')) return flow;
  return {
    itemId: flow.itemId, stage: 'done', ownedId: '', duplicate: false, balanceText: null, equip: 'done',
    note: '刚才没收到本地服务的回答；重新读取后看到这件已经是你的了。',
  };
}

/** Loading, failure and the shop itself: the world first, then the catalog. */
function Body({ world, render }: { world: ReturnType<typeof useWorldStore.getState>; render: () => React.ReactNode }) {
  if (world.status === 'error' && world.error) {
    const f = describeWorldFailure('loadWorld', world.error);
    return (
      <div role="alert" data-testid="shop-world-error">
        <p className="o3d-shop-flow__head">{f.headline}</p>
        <p className="o3d-panel__note">{f.hint}</p>
        <button type="button" className="o3d-btn" data-autofocus onClick={() => void useWorldStore.getState().load()}>重试</button>
      </div>
    );
  }
  if (world.status !== 'ready' || (!world.catalog && world.catalogStatus !== 'error')) {
    return (
      <p className="o3d-panel__note o3d-row" data-testid="shop-loading">
        <Loader2 size={13} className="animate-spin motion-reduce:animate-none" aria-hidden="true" />正在读取商店…
      </p>
    );
  }
  if (!world.catalog) {
    const f = world.catalogError ? describeWorldFailure('loadCatalog', world.catalogError) : { headline: '加载商店失败', hint: '再试一次。' };
    return (
      <div role="alert" data-testid="shop-catalog-error">
        <p className="o3d-shop-flow__head">{f.headline}</p>
        <p className="o3d-panel__note">{f.hint}</p>
        <button type="button" className="o3d-btn" data-autofocus onClick={() => void useWorldStore.getState().loadCatalog(true)}>重试</button>
      </div>
    );
  }
  return <>{render()}</>;
}

export default ShopPanel;
