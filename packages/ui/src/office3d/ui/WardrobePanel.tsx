// 换装 (blocks B15 and U15, design 6.2 and 6.7): pick a member and the camera moves in on them (the view passes the
// member to CameraRig as the focus, nothing in the rig changes). Icon tabs on the left, one per place of the look plus
// 人物, 整套 and 辅具; beside them a grid of what the member has and what the shop has, found by typing or narrowed to
// one of the two. A click on something owned puts it on, a second click takes it off (back to the default). Equipping
// goes through the world data layer: the person changes at once (optimistic) and changes back if the kernel refuses.
// Things not owned, and whole outfits, can be tried on: only the picture changes (setLookPreview), nothing is stored,
// and closing the panel takes it off. Texts and rules are in logic/wardrobe.ts, the drawing in ui/WardrobeGrid.tsx.
import { useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type RefObject } from 'react';
import type { EquipmentSlot, MemberAid } from '@agent-office/shared';
import { MEMBER_AIDS } from '@agent-office/shared/world';
import { Check, CircleSlash2, Loader2, Search, ShoppingBag, X } from 'lucide-react';
import { useOfficeStore } from '../../store/useOfficeStore';
import { useWorldStore } from '../../world/store.ts';
import { describeWorldFailure, getWorldAdapter, type WorldApiError } from '../../world/api.ts';
import { memberNameText, selectMemberName } from '../../world/model.ts';
import { useMemberName } from '../../world/hooks.ts';
import { CharacterFace } from '../../components/world/CharacterFace';
import { characterChoices } from '../../components/world/memberProfileForm.ts';
import { shopMembers } from '../../components/world/shopModel.ts';
import { useDialogFocus } from '../../components/world/useDialogFocus.ts';
import { currencyName, formatCoinAmount } from '../../components/world/walletFormat.ts';
import { AID_TEXT } from '../logic/aids.ts';
import { cancelOutfit, onOutfitChange, outfitUnderway, startOutfit, type OutfitStore } from '../logic/outfitChange.ts';
import {
  PLACE_LABEL, cellLabel, drawnLook, isGearPlace, outfitLook, outfitResult, outfitSteps, toggleStep, wardrobeResults, wardrobeSets, wardrobeSlots, workCameText,
  type OwnedFilter, type PlacedChoice, type WardrobeChoice, type WardrobeSet,
} from '../logic/wardrobe.ts';
import { setLookPreview, standsAtDesk, type LookPreview } from '../hooks/useMemberProfile';
import { WardrobeArt } from './WardrobeArt';
import { AidPicture, WardrobeGrid, WardrobeTabs, type TabInfo, type Tile, type WardrobeTab } from './WardrobeGrid';

export interface WardrobePanelProps {
  memberId: string;
  /** Members on screen in the office, for the member picker (the world's known members are added). */
  memberIds: readonly string[];
  onPickMember: (memberId: string) => void;
  onClose: () => void;
  returnTo: RefObject<HTMLElement | null>;
  /** Opens the shop on the clothes tab for this member. */
  onOpenShop?: (memberId: string) => void;
  /** Work has come for them since the panel opened (logic/wardrobe.ts dressingWork): said, nothing is closed. */
  workCame?: boolean;
  /** How a whole outfit ended after the panel had closed or gone on to somebody else. */
  onLateResult?: (text: string) => void;
  /** Whether the page open is one of what stands at the desk (chair, screens, desk), not of what is worn; false when the panel goes. */
  onGearPage?: (gear: boolean) => void;
  /** Told at once, where it is pressed, whether what is looked at next stands at the desk. */
  onDress?: (atDesk: boolean) => void;
}

const OUTFIT_STORE: OutfitStore = {
  equip: (agentId, slot, ownedId, signal) => useWorldStore.getState().equip(agentId, slot, ownedId, signal),
  unequip: (agentId, slot, signal) => useWorldStore.getState().unequip(agentId, slot, signal),
  worn: (agentId, slot) => useWorldStore.getState().members[agentId]?.equipment[slot]?.ownedId ?? null,
  stored: async (agentId, signal) => {
    // Straight from the kernel: the store joins a snapshot already on its way, which may be older than the last change.
    const got = await getWorldAdapter().getWorld(signal);
    if (!got.ok) return null;
    const on = got.value.members.find(m => m.agentId === agentId)?.equipment ?? {};
    return Object.fromEntries(Object.entries(on).map(([slot, item]) => [slot, item.ownedId]));
  },
};

/** What is on its way: a place and what goes there, or a whole outfit. */
type Busy = { place: WardrobeTab; key: string } | null;
interface Trying { key: string; name: string; look: LookPreview | LookPreview[]; missing: number; set: boolean }

const FILTERS: ReadonlyArray<{ id: OwnedFilter; label: string }> = [{ id: 'all', label: '全部' }, { id: 'owned', label: '已有' }, { id: 'missing', label: '还没有' }];

/** Focus goes back to what had it before the panel opened while that is still there, otherwise to `returnTo`. */
function useOpener(panel: RefObject<HTMLElement | null>, returnTo: RefObject<HTMLElement | null>): RefObject<HTMLElement | null> {
  const before = useRef<HTMLElement | null>(null);
  useLayoutEffect(() => {
    const active = document.activeElement;
    if (active instanceof HTMLElement && active !== document.body && !panel.current?.contains(active)) before.current = active;
  }, [panel]);
  return useMemo(() => ({ get current() { return before.current?.isConnected ? before.current : returnTo.current; } }), [returnTo]);
}

export function WardrobePanel({ memberId, memberIds, onPickMember, onClose, returnTo, onOpenShop, workCame = false, onLateResult, onGearPage, onDress }: WardrobePanelProps) {
  const world = useWorldStore();
  const agents = useOfficeStore(s => s.agents);
  const panelRef = useRef<HTMLDivElement | null>(null);
  const titleId = useId();
  const bodyId = useId();
  const [tab, setTab] = useState<WardrobeTab>('top');
  const [query, setQuery] = useState('');
  const [filter, setFilter] = useState<OwnedFilter>('all');
  const [single, setBusy] = useState<Busy>(null);
  // A whole outfit on its way, or on its way back, also one from before the panel was closed and opened again.
  const outfit = useSyncExternalStore(onOutfitChange, () => outfitUnderway(memberId));
  const busy = useMemo<Busy>(() => (outfit ? { place: 'sets', key: outfit } : single), [outfit, single]);
  const [message, setMessage] = useState<{ text: string; failed: boolean } | null>(null);
  const [trying, setTrying] = useState<Trying | null>(null);
  const alive = useRef(true);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);
  // Esc, the close button, another panel, another member: whatever ends this, an outfit half on goes back.
  useEffect(() => () => cancelOutfit(memberId), [memberId]);

  const closeRef = useRef(onClose);
  useEffect(() => { closeRef.current = onClose; }, [onClose]);
  const stableClose = useCallback(() => closeRef.current(), []);
  const opener = useOpener(panelRef, returnTo);
  // '.o3d': a click on the office's toolbar or picture leaves Esc to this panel (review fix 3).
  useDialogFocus(panelRef, true, stableClose, opener, '.o3d');

  // The try-on is only a picture: it goes when the member changes or the panel closes.
  useEffect(() => { setLookPreview(trying?.look ?? null); }, [trying]);
  useEffect(() => () => setLookPreview(null), []);
  // The connection to the kernel dropped: a try-on goes (it belongs to the world on screen, review fix 10).
  const connected = useOfficeStore(s => s.wsStatus === 'connected');
  // Among the chairs, screens and desks they stay where these stand, instead of coming to the mirror.
  const isGearPage = (page: WardrobeTab) => page !== 'sets' && page !== 'aid' && isGearPlace(page);
  const gearPage = isGearPage(tab);
  const dress = (page: WardrobeTab, on: Trying | null) => onDress?.(isGearPage(page) || (!!on && standsAtDesk([on.look].flat())));
  const show = (next: Trying | null) => {
    dress(tab, next);
    setTrying(next);
  };
  useEffect(() => { onGearPage?.(gearPage); }, [gearPage, onGearPage]);
  useEffect(() => () => onGearPage?.(false), [onGearPage]);
  if (!connected && trying) setTrying(null);
  const shownMember = useRef(memberId);
  useEffect(() => { shownMember.current = memberId; }, [memberId]);
  const [shownFor, setShownFor] = useState(memberId);
  if (shownFor !== memberId) {
    setShownFor(memberId);
    setTrying(null);
    setMessage(null);
  }

  // Names follow the office's rule everywhere (world/hooks.ts useMemberName): 「小林」 in sentences, 「小林（Claude Code）」 as a label.
  const memberName = useMemberName(memberId);
  const name = memberName.name;
  const label = memberNameText(memberName);
  const members = useMemo(() => {
    const list = shopMembers(world.members, agents);
    for (const id of memberIds) if (!list.some(m => m.agentId === id)) list.push({ agentId: id, name: memberNameText(selectMemberName(world, id, agents)) });
    return list;
  }, [world, agents, memberIds]);
  const slots = useMemo(() => wardrobeSlots(world, memberId), [world, memberId]);
  const sets = useMemo(() => wardrobeSets(world.catalog, slots), [world.catalog, slots]);
  const items = useMemo(() => new Map((world.catalog?.items ?? []).map(i => [i.id, i])), [world.catalog]);
  const currency = currencyName(world.catalog);
  // The same choices as the profile panel's 「人物」 field (memberProfileForm.ts characterChoices): 默认 first, a
  // retired character only for the member using it, a current character the catalog lacks as 「现在用的人物」.
  const current = world.members[memberId]?.characterKey ?? null;
  const aid = world.members[memberId]?.aid ?? null;
  const characters = useMemo(() => characterChoices(world.catalog?.items, current), [world.catalog, current]);
  const ready = world.status === 'ready' && !!world.catalog;

  const run = async (place: WardrobeTab, key: string, done: string, act: () => Promise<{ ok: true } | { ok: false; error: WorldApiError }>, action: 'equipItem' | 'unequipItem' | 'updateMemberProfile') => {
    if (busy) return;
    show(null);
    setBusy({ place, key });
    setMessage(null);
    const outcome = await act();
    if (!alive.current) return;
    setBusy(null);
    setMessage(outcome.ok ? { text: done, failed: false } : { text: describeWorldFailure(action, outcome.error).headline + '。已换回原来的样子。', failed: true });
  };

  const clickOwned = (slot: EquipmentSlot, c: WardrobeChoice) => {
    const s = slots.find(x => x.slot === slot);
    if (!c.ownedId || !s) return;
    const step = toggleStep(slot, s.equipped, c.ownedId);
    if (step.kind === 'equip') {
      void run(slot, c.ownedId, `${name}${isGearPlace(slot) ? '用' : '穿'}上了${c.name}。`, () => useWorldStore.getState().equip(memberId, slot, step.ownedId), 'equipItem');
    } else {
      void run(slot, c.ownedId, `${name}的${PLACE_LABEL[slot]}换回默认了。`, () => useWorldStore.getState().unequip(memberId, slot), 'unequipItem');
    }
  };

  const tryOn = (slot: EquipmentSlot, c: WardrobeChoice) => {
    // Something this build can draw is in a place of the look (drawnLook), so the preview can show it.
    if (busy || !connected || !drawnLook(c.assetKey, slot)) return;
    setMessage(null);
    show(trying?.key === c.itemId ? null : { key: c.itemId, name: c.name, look: { agentId: memberId, place: slot, assetKey: c.assetKey }, missing: 1, set: false });
  };

  const tryOutfit = (set: WardrobeSet) => {
    const pieces = outfitLook(set);
    if (busy || !connected || pieces.length === 0) return;
    setMessage(null);
    show(trying?.key === set.id ? null : { key: set.id, name: set.name, look: pieces.map(p => ({ agentId: memberId, ...p })), missing: set.pieces.length - set.owned, set: true });
  };

  // All of it or nothing (logic/outfitChange.ts); the result is said here, or by the office when the panel is gone.
  const wearOutfit = async (set: WardrobeSet) => {
    if (busy) return;
    const { equip, missing } = outfitSteps(set);
    const change = startOutfit(OUTFIT_STORE, memberId, set.id, equip, error => describeWorldFailure('equipItem', error).headline);
    if (!change) return;
    show(null);
    setMessage(null);
    const end = await change.end;
    const result = outfitResult(name, set, end, equip.map(p => p.name), missing);
    if (alive.current && shownMember.current === memberId) setMessage(result);
    else onLateResult?.(result.text);
  };

  const isBusy = (place: WardrobeTab, key: string) => busy?.place === place && busy.key === key;

  const tileOf = ({ slot, choice: c }: PlacedChoice, tagged: boolean): Tile => {
    const item = items.get(c.itemId);
    const on = trying?.key === c.itemId;
    const price = formatCoinAmount(c.price, currency);
    const drawable = !!drawnLook(c.assetKey, slot);
    return {
      key: c.ownedId ?? c.itemId,
      name: c.name,
      label: cellLabel(c, slot, price, on),
      note: tagged && !c.ownedId && !on && !c.reward ? `${PLACE_LABEL[slot]} · ${c.price}` : (tagged ? PLACE_LABEL[slot] + ' · ' : '') + (c.ownedId ? (c.equipped ? (isGearPlace(slot) ? '用着' : '穿着') : '已有') : on ? '试穿中' : c.reward ? '奖励' : price),
      picture: item ? <WardrobeArt item={item} /> : null,
      state: c.equipped ? 'worn' : c.ownedId ? 'owned' : on ? 'trying' : 'missing',
      busy: !!c.ownedId && isBusy(slot, c.ownedId),
      off: !!busy || (!c.ownedId && (!drawable || !connected)),
      testId: c.ownedId ? 'wardrobe-owned' : 'wardrobe-try',
      itemId: c.itemId,
    };
  };

  const searching = query.trim() !== '';
  const slot = slots.find(s => s.slot === tab) ?? null;
  const results = useMemo(() => wardrobeResults(slots, slot?.slot ?? null, query, filter), [slots, slot, query, filter]);

  const slotTiles = (): Tile[] => {
    const tiles = results.map(r => tileOf(r, searching));
    if (searching || !slot || filter === 'missing') return tiles;
    const none = !slot.equipped;
    return [{
      key: 'default', name: '默认', note: none ? (isGearPlace(slot.slot) ? '用着' : '穿着') : '换回默认', picture: <CircleSlash2 size={20} aria-hidden="true" />, state: none ? 'worn' : 'owned',
      label: `${slot.label}：默认，${none ? '正在用' : '点一下换回默认'}`, busy: isBusy(slot.slot, 'default'), off: !!busy, testId: 'wardrobe-default',
    }, ...tiles];
  };
  const pickThing = (key: string) => {
    const hit = results.find(r => (r.choice.ownedId ?? r.choice.itemId) === key);
    if (hit) return hit.choice.ownedId ? clickOwned(hit.slot, hit.choice) : tryOn(hit.slot, hit.choice);
    if (slot?.equipped) void run(slot.slot, 'default', `${name}的${slot.label}换回默认了。`, () => useWorldStore.getState().unequip(memberId, slot.slot), 'unequipItem');
  };

  const characterTiles = (): Tile[] => characters.map(c => {
    const on = c.key === current;
    const id = c.key ?? 'default';
    return {
      key: id, name: c.name, note: on ? '正在用' : c.key ? '免费' : '自动挑一个', picture: <CharacterFace assetKey={c.assetKey} size={44} />, state: on ? 'worn' : 'owned',
      label: `人物：${c.name}，免费，${on ? '正在用' : '点一下换成这个样子'}`, busy: isBusy('character', id), off: !!busy, testId: `wardrobe-character-${id}`,
    };
  });
  const pickCharacter = (id: string) => {
    const c = characters.find(x => (x.key ?? 'default') === id);
    if (c && c.key !== current) void run('character', id, c.key ? `${name}换成了${c.name}。` : `${name}换回默认的人物了。`, () => useWorldStore.getState().updateMemberProfile(memberId, { characterKey: c.key }), 'updateMemberProfile');
  };

  const aidTiles = (): Tile[] => [null, ...MEMBER_AIDS].map((a: MemberAid | null) => {
    const on = a === aid;
    const text = a ? AID_TEXT[a] : { name: '不用', note: '' };
    return {
      key: a ?? 'none', name: text.name, note: on ? '正在用' : '免费', picture: a ? <AidPicture aid={a} /> : <CircleSlash2 size={20} aria-hidden="true" />, state: on ? 'worn' : 'owned',
      label: `辅具：${text.name}，免费，${text.note ? text.note + '，' : ''}${on ? '正在用' : a ? '点一下用上' : '点一下收起来'}`,
      busy: isBusy('aid', a ?? 'none'), off: !!busy, testId: `wardrobe-aid-${a ?? 'none'}`,
    };
  });
  const pickAid = (id: string) => {
    const a = MEMBER_AIDS.find(x => x === id) ?? null;
    if (a !== aid) void run('aid', id, a ? `${name}用上了${AID_TEXT[a].name}。` : `${name}把辅具收起来了。`, () => useWorldStore.getState().updateMemberProfile(memberId, { aid: a }), 'updateMemberProfile');
  };

  const tabs: TabInfo[] = [
    { id: 'character', label: '人物', worn: current !== null },
    ...(sets.length > 0 ? [{ id: 'sets' as const, label: '整套', note: `${sets.length} 套` }] : []),
    ...slots.map(s => ({ id: s.slot, label: s.label === '脸部饰品' ? '脸部' : s.label === '工位摆件' ? '摆件' : s.label, note: s.owned.length > 0 ? `已有 ${s.owned.length} 件` : '还没有买过', worn: !!s.equipped })),
    { id: 'aid', label: '辅具', worn: aid !== null },
  ];
  const pickTab = (next: WardrobeTab) => { dress(next, trying); setTab(next); setQuery(''); };
  const goShop = onOpenShop ? () => onOpenShop(memberId) : undefined;
  const placeName = searching ? '找到的东西' : slot?.label ?? '';
  const tiles = searching || slot ? slotTiles() : [];
  const missing = searching ? 0 : slot?.tryOn.length ?? 0;

  return (
    <div ref={panelRef} className="o3d-panel o3d-wardrobe" role="dialog" aria-modal="false" aria-labelledby={titleId} tabIndex={-1} data-testid="wardrobe-panel" data-member={memberId}>
      <div className="o3d-row">
        <h2 id={titleId} className="o3d-panel__title o3d-row__label" style={{ margin: 0 }}>换装 · {label}</h2>
        <button type="button" className="o3d-btn o3d-card__close" aria-label="关闭换装" onClick={onClose}>
          <X size={14} aria-hidden="true" />
        </button>
      </div>
      <label className="o3d-row">
        <span className="o3d-panel__note">给谁换</span>
        <select className="o3d-select" data-testid="wardrobe-member-select" data-autofocus value={memberId} aria-disabled={busy ? true : undefined}
          onChange={e => { if (!busy) onPickMember(e.target.value); }}>
          {members.map(m => <option key={m.agentId} value={m.agentId}>{m.name}</option>)}
        </select>
      </label>
      <p className="o3d-wardrobe__work" role="status" data-testid="wardrobe-work-came">{workCame ? workCameText(name) : ''}</p>
      {!ready ? (
        <p className="o3d-panel__note o3d-row" data-testid="wardrobe-loading">
          <Loader2 size={13} className="animate-spin motion-reduce:animate-none" aria-hidden="true" />正在读取衣柜…
        </p>
      ) : (
        <>
          <div className="o3d-wardrobe__find" role="search" aria-label="在衣柜里找">
            <label className="o3d-wardrobe__search">
              <Search size={13} aria-hidden="true" />
              <input type="search" data-testid="wardrobe-search" aria-label="找衣服和饰品" placeholder="找衣服和饰品，比如 条纹" value={query} onChange={e => setQuery(e.target.value)} />
            </label>
            {(searching || slot) && (
              <div className="o3d-wardrobe__filters" role="group" aria-label="只看">
                {FILTERS.map(f => (
                  <button key={f.id} type="button" data-testid={`wardrobe-filter-${f.id}`} aria-pressed={filter === f.id} onClick={() => setFilter(f.id)}>{f.label}</button>
                ))}
              </div>
            )}
          </div>
          <div className="o3d-wardrobe__body">
            <WardrobeTabs tabs={tabs} current={searching ? null : tab} panelId={bodyId} onPick={pickTab} />
            <div className="o3d-wardrobe__shown ao-panel-scroll" id={bodyId} role="tabpanel" aria-label={searching ? '找到的东西' : tabs.find(t => t.id === tab)?.label} data-testid={slot && !searching ? `wardrobe-slot-${slot.slot}` : searching ? 'wardrobe-found' : `wardrobe-page-${tab}`}>
              {searching && <p className="o3d-panel__note" role="status" data-testid="wardrobe-count">{results.length > 0 ? `找到 ${results.length} 件` : '没有找到。换个说法试试，或者看看「全部」。'}</p>}
              {(searching || slot) && tiles.length > 0 && <WardrobeGrid key={searching ? 'found' : tab} label={placeName} tiles={tiles} onPick={pickThing} />}
              {!searching && slot && filter !== 'all' && results.length === 0 && (
                <p className="o3d-panel__note">{filter === 'owned' ? `还没有买过${slot.label}。` : `${slot.label}都有了。`}</p>
              )}
              {!searching && slot && missing > 0 && goShop && (
                <button type="button" className="o3d-btn" data-testid="wardrobe-shop" onClick={goShop}><ShoppingBag size={13} aria-hidden="true" />去商店买</button>
              )}
              {!searching && tab === 'character' && (
                <>
                  <p className="o3d-panel__note">都是免费的，只改样子，不影响分工。</p>
                  {characters.length > 0 ? <WardrobeGrid label="人物" tiles={characterTiles()} onPick={pickCharacter} /> : <span className="o3d-panel__note">目录里还没有人物。</span>}
                </>
              )}
              {!searching && tab === 'aid' && (
                <>
                  <p className="o3d-panel__note">轮椅、手杖、助听器都在这里。免费，只改样子，不影响分工。</p>
                  <WardrobeGrid label="辅具" tiles={aidTiles()} onPick={pickAid} />
                </>
              )}
              {!searching && tab === 'sets' && (
                <ul className="o3d-wardrobe__sets">
                  {sets.map(set => {
                    const on = trying?.key === set.id;
                    const wearable = outfitSteps(set).equip.length > 0;
                    return (
                      <li key={set.id} className="o3d-wardrobe__set" data-testid="wardrobe-set" data-set-id={set.id} data-trying={on || undefined}>
                        <div className="o3d-wardrobe__set-head"><strong>{set.name}</strong><span className="o3d-panel__note">{set.worn ? '整套穿着' : `已有 ${set.owned}/${set.pieces.length}`}</span></div>
                        {set.description && <p className="o3d-panel__note">{set.description}</p>}
                        <ul className="o3d-wardrobe__pieces" aria-label={`${set.name}里有`}>
                          {set.pieces.map(({ slot: place, choice: c }) => {
                            const item = items.get(c.itemId);
                            const state = c.equipped ? '穿着' : c.ownedId ? '已有' : c.reward ? '里程碑奖励' : formatCoinAmount(c.price, currency);
                            return (
                              <li key={c.itemId} data-state={c.equipped ? 'worn' : c.ownedId ? 'owned' : 'missing'} title={`${c.name} · ${state}`}>
                                <span className="o3d-wardrobe__art">{item && <WardrobeArt item={item} />}{c.equipped && <i className="o3d-wardrobe__mark"><Check size={11} strokeWidth={3} aria-hidden="true" /></i>}</span>
                                <span className="o3d-wardrobe__sr">{`${PLACE_LABEL[place]}：${c.name}，${c.ownedId ? state : `还没有，${state}`}`}</span>
                              </li>
                            );
                          })}
                        </ul>
                        <div className="o3d-row">
                          <button type="button" className="o3d-btn" data-testid="wardrobe-set-try" aria-pressed={on} aria-disabled={busy || !connected ? true : undefined} aria-label={on ? `不试${set.name}了` : `试穿整套${set.name}，不会保存`} onClick={() => tryOutfit(set)}>
                            {on ? '不试了' : '试穿整套'}
                          </button>
                          <button type="button" className="o3d-btn o3d-btn--primary" data-testid="wardrobe-set-wear" aria-disabled={busy || !wearable ? true : undefined}
                            aria-label={wearable ? `穿上整套${set.name}，已有 ${set.owned} 件，共 ${set.pieces.length} 件` : set.worn ? `${set.name}已经整套穿着了` : `${set.name}里没有可以换上的，先去买`}
                            onClick={() => { if (wearable) void wearOutfit(set); }}>
                            {isBusy('sets', set.id) && <Loader2 size={12} className="animate-spin motion-reduce:animate-none" aria-hidden="true" />}{set.owned < set.pieces.length && set.owned > 0 ? '穿上已有的' : '穿上整套'}
                          </button>
                        </div>
                      </li>
                    );
                  })}
                </ul>
              )}
            </div>
          </div>
        </>
      )}
      {!connected && <p className="o3d-panel__note" role="status" style={{ margin: 0 }}>和本地服务断开了，暂时不能试穿；连上后再试。</p>}
      {trying && (
        <div className="o3d-shop-flow" role="status" data-testid="wardrobe-trying">
          <p className="o3d-shop-flow__text">正在试穿{trying.set ? '整套' : ''}「{trying.name}」{trying.missing > 0 ? (trying.set ? `，其中 ${trying.missing} 件还没买` : '，还没买') : ''}。只是看看，不会保存。</p>
          <div className="o3d-row">
            {goShop && trying.missing > 0 && <button type="button" className="o3d-btn o3d-btn--primary" onClick={goShop}>{trying.set ? '去买还差的' : '去买这件'}</button>}
            <button type="button" className="o3d-btn" onClick={() => show(null)}>不试了</button>
          </div>
        </div>
      )}
      <p className={message?.failed ? 'o3d-shop-flow__head' : 'o3d-panel__note'} role={message?.failed ? 'alert' : 'status'} data-testid="wardrobe-message" style={{ margin: 0 }}>
        {message?.text ?? ''}
      </p>
    </div>
  );
}
