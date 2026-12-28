// The parts of 「换装」 that are only drawing (ui/WardrobePanel.tsx keeps the state): the icon tabs on the left, a grid of
// tiles walked with the arrow keys, and the pictures of the aids. One tab stop each, however many things there are.
import React, { useRef, useState } from 'react';
import { Accessibility, Armchair, Check, Coffee, Crown, Ear, Glasses, LampDesk, Loader2, Monitor, Shirt, Sparkles, Sprout, UserRound, type LucideIcon } from 'lucide-react';
import type { EquipmentSlot, MemberAid } from '@agent-office/shared';
import { Trousers } from '../../components/world/itemIcons.ts';
import { gridStep } from '../logic/wardrobe.ts';

export type WardrobeTab = 'character' | 'sets' | 'aid' | EquipmentSlot;

const TAB_ICON: Record<WardrobeTab, LucideIcon> = {
  character: UserRound, sets: Sparkles, top: Shirt, bottom: Trousers, head: Crown, face: Glasses, desk: Sprout, hand: Coffee,
  chair: Armchair, monitor: Monitor, deskset: LampDesk, aid: Accessibility,
};

export interface TabInfo { id: WardrobeTab; label: string; /** Read out after the label, e.g. 已有 3 件. */ note?: string; /** Something of this place is worn. */ worn?: boolean }

/** The vertical row of icon tabs: arrow keys move and show at once, Tab goes on to what is shown. */
export function WardrobeTabs({ tabs, current, panelId, onPick }: { tabs: readonly TabInfo[]; current: WardrobeTab | null; panelId: string; onPick: (tab: WardrobeTab) => void }) {
  const list = useRef<HTMLDivElement | null>(null);
  const stop = Math.max(0, tabs.findIndex(t => t.id === current));
  const onKey = (e: React.KeyboardEvent, at: number) => {
    const to = e.key === 'ArrowDown' ? (at + 1) % tabs.length : e.key === 'ArrowUp' ? (at + tabs.length - 1) % tabs.length
      : e.key === 'Home' ? 0 : e.key === 'End' ? tabs.length - 1 : null;
    if (to === null) return;
    e.preventDefault();
    onPick(tabs[to].id);
    list.current?.querySelectorAll<HTMLElement>('[role=tab]')[to]?.focus();
  };
  return (
    <div ref={list} className="o3d-wardrobe__tabs" role="tablist" aria-orientation="vertical" aria-label="换哪里">
      {tabs.map((t, i) => {
        const Icon = TAB_ICON[t.id];
        return (
          <button key={t.id} type="button" role="tab" className="o3d-wardrobe__tab" data-testid={`wardrobe-tab-${t.id}`} aria-selected={t.id === current} aria-controls={panelId}
            tabIndex={i === stop ? 0 : -1} aria-label={t.note ? `${t.label}，${t.note}` : t.label} title={t.note ? `${t.label} · ${t.note}` : t.label}
            onClick={() => onPick(t.id)} onKeyDown={e => onKey(e, i)}>
            <Icon size={17} aria-hidden="true" />
            <span>{t.label}</span>
            {t.worn && <i className="o3d-wardrobe__dot" aria-hidden="true" />}
          </button>
        );
      })}
    </div>
  );
}

export interface Tile {
  key: string;
  name: string;
  /** The whole sentence for a screen reader: name, price, whether it is theirs, what a click does. */
  label: string;
  /** The line under the name. */
  note: string;
  picture: React.ReactNode;
  state: 'worn' | 'owned' | 'missing' | 'trying';
  busy?: boolean;
  /** Reachable, but a click does nothing. */
  off?: boolean;
  testId: string;
  itemId?: string;
}

/** How many tiles stand beside each other (office3d.css .o3d-wardrobe__grid). */
export const GRID_COLUMNS = 3;

export function WardrobeGrid({ label, tiles, onPick }: { label: string; tiles: readonly Tile[]; onPick: (key: string) => void }) {
  const grid = useRef<HTMLDivElement | null>(null);
  const [at, setAt] = useState<string | null>(null);
  const found = tiles.findIndex(t => t.key === at);
  const worn = tiles.findIndex(t => t.state === 'worn');
  const stop = found >= 0 ? found : Math.max(0, worn);
  const onKey = (e: React.KeyboardEvent, i: number) => {
    const to = gridStep(e.key, i, tiles.length, GRID_COLUMNS);
    if (to === null) return;
    e.preventDefault();
    setAt(tiles[to].key);
    grid.current?.querySelectorAll<HTMLElement>('button')[to]?.focus();
  };
  return (
    <div ref={grid} className="o3d-wardrobe__grid" role="group" aria-label={`${label}，用方向键在格子间移动`}>
      {tiles.map((t, i) => (
        <button key={t.key} type="button" className="o3d-wardrobe__cell" data-state={t.state} data-testid={t.testId} data-item-id={t.itemId}
          aria-pressed={t.state === 'worn' || t.state === 'trying'} aria-disabled={t.off || undefined} aria-label={t.label} title={t.label}
          tabIndex={i === stop ? 0 : -1} onFocus={() => setAt(t.key)} onKeyDown={e => onKey(e, i)} onClick={() => { if (!t.off) onPick(t.key); }}>
          <span className="o3d-wardrobe__art">
            {t.picture}
            {t.busy ? <i className="o3d-wardrobe__mark"><Loader2 size={11} className="animate-spin motion-reduce:animate-none" aria-hidden="true" /></i>
              : t.state === 'worn' ? <i className="o3d-wardrobe__mark"><Check size={11} strokeWidth={3} aria-hidden="true" /></i> : null}
          </span>
          <span className="o3d-wardrobe__name">{t.name}</span>
          <span className="o3d-wardrobe__note">{t.note}</span>
        </button>
      ))}
    </div>
  );
}

const AID_COLOR: Record<MemberAid, string> = {
  'wheelchair-blue': '#4f7ad0', 'wheelchair-coral': '#d9584a', 'wheelchair-power': '#5d5680', cane: '#c77a45', 'white-cane': '#8b93a3', crutch: '#4f7ad0', 'hearing-aid': '#d9584a',
};

export function AidPicture({ aid }: { aid: MemberAid }) {
  const color = AID_COLOR[aid];
  if (aid === 'hearing-aid') return <Ear size={26} color={color} aria-hidden="true" />;
  const line = { fill: 'none', stroke: color, strokeWidth: 2.2, strokeLinecap: 'round', strokeLinejoin: 'round' } as const;
  return (
    <svg width="30" height="30" viewBox="0 0 30 30" aria-hidden="true" focusable="false">
      {aid === 'cane' && <path {...line} d="M12 27V8a4 4 0 0 1 8 0v1.5" />}
      {aid === 'white-cane' && <><path {...line} d="m8 4 11 17" /><path {...line} stroke="#d9584a" d="m19 21 3.5 5.4" /><path {...line} strokeWidth={4} stroke="#3a3a44" d="m7 3 2.6 4" /></>}
      {aid === 'crutch' && <><path {...line} d="M15 27V9M10.5 4c0 6 9 6 9 0" /><path {...line} strokeWidth={3} stroke="#3a3a44" d="M15 14h5.5" /></>}
      {(aid === 'wheelchair-blue' || aid === 'wheelchair-coral') && <><path {...line} strokeWidth={3.4} d="M8 5v12h11" /><circle {...line} stroke="#3a3a44" cx="11" cy="20" r="6.5" /><path {...line} d="m19 17 3 7h4" /><circle cx="21" cy="25.5" r="1.9" fill="#3a3a44" /></>}
      {aid === 'wheelchair-power' && <><path {...line} strokeWidth={4} d="M8 7v11h12" /><path {...line} d="M8 3v.500M13 12h7V9.5" /><path d="M7 19.5h13v3H7z" fill="#3a3a44" /><circle {...line} stroke="#3a3a44" cx="9.5" cy="24.5" r="2.6" /><circle {...line} stroke="#3a3a44" cx="18.5" cy="24.5" r="2.6" /><path {...line} d="m21 18 2 6h3.5" /></>}
    </svg>
  );
}
