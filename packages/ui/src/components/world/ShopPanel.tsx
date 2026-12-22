// The shop (block B15, design 6.7): a side panel of the 3D office, 360 wide (an overlay in a narrow
// view). Tabs by catalog category (block U14: 个人装备, 设施 and 宠物 only while stocked); each item shows its price, who pays (the catalog decides: clothes
// from the member's wallet, the rest from the treasury), and its state for the chosen member. Buying
// asks first (who pays, how much, what is left), then sends one purchase with an idempotency key; the
// kernel's answer decides (prices, balances and "can buy" are never computed here). Failures use the
// shared world copy (describeWorldFailure) plus the design's extra line ("还差 18", "先买「大开间」").
import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import { isEquipmentSlot, type WorldCatalogItem } from '@agent-office/shared/world';
import { Loader2, X } from 'lucide-react';
import { useOfficeStore } from '../../store/useOfficeStore';
import { purchaseIntentKey, useWorldStore, type PurchaseOutcome, type PurchasePayer } from '../../world/store.ts';
import { describeWorldFailure } from '../../world/api.ts';
import { joinWithName } from '../uiNames.ts';
import { currencyName, formatCoinAmount } from './walletFormat.ts';
import {
  CATALOG_OUTDATED_TEXT, SHOP_TABS, balanceAfterText, catalogOutdated, confirmText, equipRoute, itemsForTab, itemsInGroup, ownedCountForItem, paidByMember, payerFor, purchaseFailure, rewardText, shopGroups, shopItemStatus,
  shopMembers, shownShopTabs, shownTab,
  type ShopItemStatus,
  type ShopTab,
} from './shopModel.ts';
import { useShopEntry } from './shopEntry.ts';
import { useDialogFocus } from './useDialogFocus.ts';
import ShopItemRow, { type PurchaseFlow } from './ShopItemRow';
import { previewOf } from '../../office3d/logic/itemPreview.ts';
import { setLookPreview } from '../../office3d/hooks/useMemberProfile';
import { setDecorPreview } from '../../office3d/hooks/useRoomDecor';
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
}

export function ShopPanel({ onClose, returnTo, defaultMemberId = null, onOpenWardrobe, onOpenArrange, visibleIds, seePet }: ShopPanelProps) {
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
    setTab(entry.tab);
    if (entry.memberId) setMemberId(entry.memberId);
  }
  useEffect(() => { void useWorldStore.getState().loadCatalog(); }, []);

  const closeRef = useRef(onClose);
  useEffect(() => { closeRef.current = onClose; }, [onClose]);
  const stableClose = useCallback(() => closeRef.current(), []);
  // '.o3d': a click on the office's toolbar or picture leaves Esc to this panel (review fix 3).
  useDialogFocus(panelRef, true, stableClose, returnTo, '.o3d');
  // 买 turns into the confirmation and back: focus follows each step of the flow (the confirmation, the
  // result or the failure, then the item's 买 again). Focus that falls to nowhere in between is taken back
  // to the panel by useDialogFocus, so Esc keeps closing the shop and nothing else.
  const lastItem = useRef<string | null>(null);
  const flowKey = flow ? flow.itemId + ':' + flow.stage : null;
  useEffect(() => {
    const panel = panelRef.current;
    if (!panel) return;
    const active = document.activeElement;
    if (active && active !== document.body && active !== panel && !panel.contains(active)) return;
    const target = panel.querySelector<HTMLElement>('[data-flow-focus]')
      ?? (lastItem.current ? panel.querySelector<HTMLElement>(`[data-item-id="${lastItem.current}"] [data-testid=shop-buy]:not([disabled])`) : null);
    if (target && target !== active) target.focus({ preventScroll: true });
  }, [flowKey]);

  const busy = busyNow;

  // Looking at something before it is bought: only the picture of the office changes, for one item at a time. It goes
  // with the tab, the member, the connection and the panel, and once the item is really in use.
  const [trying, setTrying] = useState<string | null>(null);
  const connected = useOfficeStore((s) => s.wsStatus === 'connected');
  const [triedFor, setTriedFor] = useState(`${tab}|${memberId}`);
  if (triedFor !== `${tab}|${memberId}`) {
    setTriedFor(`${tab}|${memberId}`);
    setTrying(null);
  }
  if (!connected && trying) setTrying(null);
  const looking = useMemo(() => {
    const item = trying ? world.catalog?.items.find((i) => i.id === trying) : undefined;
    return item ? previewOf(item) : null;
  }, [trying, world.catalog]);
  useEffect(() => {
    const look = looking?.kind === 'look' && memberId ? { agentId: memberId, place: looking.place, assetKey: looking.assetKey } : null;
    setLookPreview(look);
    setDecorPreview(looking?.kind === 'decor' ? { slot: looking.slot, assetKey: looking.assetKey } : null);
    useShopEntry.setState({ tryMember: look?.agentId ?? null });
  }, [looking, memberId]);
  useEffect(() => () => {
    setLookPreview(null);
    setDecorPreview(null);
    useShopEntry.setState({ tryMember: null });
  }, []);

  const memberName = members.find((m) => m.agentId === memberId)?.name ?? memberId ?? '';
  const allItems = useMemo(() => itemsForTab(world.catalog, tab, world.inventory), [world.catalog, tab, world.inventory]);
  // One part of a long tab (上衣, 休息区 ...): forgotten with the tab.
  const [groupOf, setGroupOf] = useState<{ tab: ShopTab; id: string } | null>(null);
  const group = groupOf?.tab === tab ? groupOf.id : null;
  const groups = useMemo(() => shopGroups(allItems), [allItems]);
  const items = useMemo(() => itemsInGroup(allItems, group), [allItems, group]);
  const tabInfo = shownTabs.find((t) => t.id === tab) ?? SHOP_TABS[0];

  const pickTab = (next: ShopTab) => {
    if (busy) return;
    setFlow(null);
    setTab(next);
  };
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
    if (!payer || !flow || flow.itemId !== item.id || flow.stage === 'busy' || flow.stage === 'done') return;
    const text = flow.text;
    setFlow({ itemId: item.id, stage: 'busy', text });
    const outcome = await useWorldStore.getState().purchase(item.id, payer);
    if (!alive.current) return;
    // Shown here: not again when the shop opens next time.
    const seen = useWorldStore.getState().lastPurchase;
    if (seen && seen.itemId === item.id) useWorldStore.getState().clearLastPurchase(seen.seq);
    setFlow(flowFromOutcome(item, payer, outcome, text));
  };

  /** 试穿 / 看看效果 of a row: for what this build can draw and nobody has yet (or while it is being looked at). */
  const previewFor = (item: WorldCatalogItem, status: ShopItemStatus): React.ComponentProps<typeof ShopItemRow>['preview'] => {
    const on = trying === item.id;
    const what = previewOf(item);
    if (!what || (!on && (status.kind === 'owned' || status.kind === 'equipped'))) return undefined;
    const worn = what.kind === 'look';
    return {
      on,
      label: worn ? '试穿' : '看看效果',
      // Bought while it is being looked at: it is theirs now, but what the office shows is still only the look.
      note: status.kind === 'owned' ? `已经买到，还没${worn ? '穿' : '换'}上；现在看到的还是试看。`
        : worn ? joinWithName(['正在给', memberName, '试穿：只是看看，不会保存。']) : '办公室里正在看这件：只是看看，不会保存。',
      blocked: !connected ? '和本地服务断开了，连上后再看'
        : worn && !memberId ? '先选给谁买'
        : worn && visibleIds && !visibleIds.includes(memberId ?? '') ? '这位成员现在不在办公室里，看不到试穿的样子' : null,
      toggle: () => setTrying(on ? null : item.id),
    };
  };

  const equipNow = async (item: WorldCatalogItem) => {
    const payer = flowPayer;
    if (flow?.stage === 'done' && item.category === 'decor' && item.decorSlot && payer?.kind === 'treasury') {
      setFlow({ ...flow, equip: 'busy' });
      const outcome = await useWorldStore.getState().chooseDecor(item.decorSlot, flow.ownedId);
      if (!alive.current) return;
      setTrying(null);
      const failed = outcome.ok ? null : outcome.reason === 'refused' ? describeWorldFailure('arrangeOffice', outcome.error).headline : '没换上：又选了别的装修。';
      setFlow((f) => (f && f.stage === 'done' && f.itemId === item.id ? { ...f, equip: failed ? { failed } : 'done' } : f));
      return;
    }
    // Only slots the equipment routes take ('now'); a 'soon' item has no 「现在换上」 at all.
    if (!flow || flow.stage !== 'done' || equipRoute(item) !== 'now' || !isEquipmentSlot(item.slot) || payer?.kind !== 'member') return;
    const ownedId = flow.ownedId;
    setFlow({ ...flow, equip: 'busy' });
    const outcome = await useWorldStore.getState().equip(payer.agentId, item.slot, ownedId);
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
    setGroupOf(null);
    setFlow(flowFromOutcome(lastItem2, last.payer, last.outcome, ''));
  }
  useEffect(() => { if (shownSeq) useWorldStore.getState().clearLastPurchase(shownSeq); }, [shownSeq]);

  const header = paidByMember(tab)
    ? (memberId ? `${joinWithName([memberName, '的钱包'])}：${formatCoinAmount(world.balances.members[memberId] ?? 0, currency)}` : '')
    : `公司金库：${formatCoinAmount(world.balances.treasury, currency)}`;

  return (
    <div
      ref={panelRef}
      className="o3d-panel o3d-panel--wide o3d-shop ao-panel-scroll"
      role="dialog"
      aria-modal="false"
      aria-labelledby={titleId}
      tabIndex={-1}
      data-testid="shop-panel"
    >
      <div className="o3d-row">
        <h2 id={titleId} className="o3d-panel__title o3d-row__label" style={{ margin: 0 }}>商店</h2>
        <button type="button" className="o3d-btn o3d-card__close" aria-label="关闭商店" onClick={onClose}>
          <X size={14} aria-hidden="true" />
        </button>
      </div>
      <Body
        world={world}
        render={() => (
          <>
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
            <div role="tabpanel" id={`${tabsId}-panel`} aria-labelledby={`${tabsId}-tab-${tab}`} className="o3d-shop-body">
              {paidByMember(tab) && (
                <label className="o3d-row">
                  <span className="o3d-panel__note">给谁买</span>
                  <select
                    className="o3d-select"
                    data-testid="shop-member-select"
                    value={memberId ?? ''}
                    disabled={busy || members.length === 0}
                    onChange={(e) => { setFlow(null); setMemberId(e.target.value || null); }}
                  >
                    {members.length === 0 && <option value="">还没有成员</option>}
                    {members.map((m) => <option key={m.agentId} value={m.agentId}>{m.name}</option>)}
                  </select>
                </label>
              )}
              <div className="o3d-panel__note" data-testid="shop-balance">{header}</div>
              <div className="o3d-panel__note">{tabInfo.note}</div>
              {tab === 'pet' && <PetRoster />}
              {catalogOutdated(world) && <div className="o3d-panel__note" role="status" data-testid="shop-catalog-outdated">{CATALOG_OUTDATED_TEXT}</div>}
              {buying && (
                <p className="o3d-panel__note" role="status" id={waitNoteId} data-testid="shop-buying-note">
                  正在买「{buyingItem?.name ?? buying.itemId}」，等它有了结果再买别的。
                </p>
              )}
              {groups.length > 0 && (
                <div className="o3d-shop-groups" role="group" aria-label={`${tabInfo.label}里只看`}>
                  {[{ id: null, label: '全部', count: allItems.length }, ...groups].map((g) => (
                    <button
                      key={g.id ?? 'all'}
                      type="button"
                      className="o3d-btn"
                      data-testid={`shop-group-${g.id ?? 'all'}`}
                      aria-pressed={g.id === group}
                      disabled={busy}
                      onClick={() => { setFlow(null); setGroupOf(g.id ? { tab, id: g.id } : null); }}
                    >
                      {g.label} {g.count}
                    </button>
                  ))}
                </div>
              )}
              {items.length === 0 ? (
                <p className="o3d-panel__note" data-testid="shop-empty">这一类还没有商品。</p>
              ) : (
                <ul className="o3d-shop-list" aria-label={`${tabInfo.label}商品`}>
                  {items.map((item) => {
                    const status = shopItemStatus(world, item, memberId);
                    const ownedCount = ownedCountForItem(world, item, memberId);
                    const own = flow && flow.itemId === item.id ? withOwnership(flow, status, item) : null;
                    const payer = payerFor(item, memberId);
                    const inFlight = payer ? !!world.purchases[purchaseIntentKey(item.id, payer)]?.inFlight : false;
                    const waits = !!buying && buying.itemId !== item.id;
                    return (
                      <ShopItemRow
                        key={item.id}
                        item={item}
                        status={status}
                        how={item.reward ? rewardText(item, world.memberStats) : undefined}
                        ownedCount={ownedCount}
                        currency={currency}
                        flow={own}
                        inFlight={inFlight}
                        waitNoteId={waits ? waitNoteId : null}
                        preview={previewFor(item, status)}
                        onBuy={() => startBuy(item)}
                        onConfirm={() => void confirm(item)}
                        onCancel={() => setFlow(null)}
                        onEquip={equipRoute(item) === 'now' ? () => void equipNow(item) : undefined}
                        onWardrobe={equipRoute(item) === 'now' && onOpenWardrobe && flowPayer?.kind === 'member'
                          ? () => onOpenWardrobe((flowPayer as { agentId: string }).agentId) : undefined}
                        onSee={item.category === 'pet' && seePet?.can(item.assetKey) ? () => seePet.go(item.assetKey) : undefined}
                        onArrange={onOpenArrange && (item.category === 'furniture' || item.category === 'decor') ? () => onOpenArrange(item.category as 'furniture' | 'decor') : undefined}
                      />
                    );
                  })}
                </ul>
              )}
            </div>
          </>
        )}
      />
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
