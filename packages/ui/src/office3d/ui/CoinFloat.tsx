// Payday over heads (block B16, design 2.3): 「+270」 rises over a paid member for 2 seconds while they
// nod (emote-yes). DOM text in the name-tag layer's way: placed from the same head anchors after each
// rendered frame, no WebGL texture, no draw call. Lives inside the 3D view, so nothing happens while the
// office is closed; world/ never imports office3d/, this side subscribes to the world store instead.
// With reduced motion there is no float and no nod (the payroll toast says it all).
import { forwardRef, useCallback, useEffect, useImperativeHandle, useRef, useState } from 'react';
import { subscribeLedgerAppended } from '../../world/store.ts';
import { addCoinFloats, liveCoinFloats, paidMembers, type CoinFloatItem } from '../logic/coinFloat.ts';
import { CLIPS, playEmote } from '../scene/personMotion';
import type { TagInput } from '../logic/tags.ts';
import { formatCoinDelta } from '../../components/world/walletFormat.ts';

export interface CoinFloatHandle {
  /** Head anchors of this frame (the same list the name tags get). */
  place: (anchors: readonly TagInput[]) => void;
  /** Members with a float up now: their name tags keep a band free above them (ui/TagLayer.tsx COIN_BAND). */
  members: () => ReadonlySet<string>;
}

/** Without a name tag to sit on: this far above the head point (about a tag's height). */
const LIFT = 46;
/** Gap between the member's name tag and the float. */
const GAP = 4;

/**
 * Right above the member's own name tag, inside the band the tag layout keeps free for it (logic/tags.ts
 * reserveTop), so it never lies on another tag or a control; without a visible tag, above the head point.
 */
function moveTo(el: HTMLElement, id: string, anchor: TagInput | undefined) {
  const layer = el.parentElement;
  const tag = layer?.parentElement?.querySelector<HTMLElement>(`[data-testid="desk-tag"][data-member="${CSS.escape(id)}"]`);
  if (layer && tag && !tag.hasAttribute('data-hidden')) {
    const t = tag.getBoundingClientRect();
    const box = layer.getBoundingClientRect();
    el.style.visibility = '';
    el.style.transform = `translate3d(${Math.round(t.left + t.width / 2 - box.left)}px, ${Math.round(t.top - box.top - GAP)}px, 0) translate(-50%, -100%)`;
    return;
  }
  if (!anchor || !anchor.visible) {
    el.style.visibility = 'hidden';
    return;
  }
  el.style.visibility = '';
  el.style.transform = `translate3d(${Math.round(anchor.x)}px, ${Math.round(anchor.y - LIFT)}px, 0) translate(-50%, -100%)`;
}

export const CoinFloat = forwardRef<CoinFloatHandle, { reducedMotion: boolean }>(function CoinFloat({ reducedMotion }, ref) {
  const [floats, setFloats] = useState<CoinFloatItem[]>([]);
  const nodes = useRef(new Map<string, HTMLElement>());
  const anchors = useRef(new Map<string, TagInput>());
  const reduced = useRef(reducedMotion);
  const live = useRef<ReadonlySet<string>>(new Set());
  live.current = new Set(floats.map((f) => f.agentId));
  useEffect(() => {
    reduced.current = reducedMotion;
    if (reducedMotion) setFloats([]);
  }, [reducedMotion]);

  useEffect(() => subscribeLedgerAppended((news) => {
    const now = Date.now();
    // The nods happen here, once; the state updater only reads who nodded (it may run twice).
    const nodded = new Set(reduced.current ? [] : paidMembers(news.entries).filter((agentId) => playEmote(agentId, CLIPS.yes)));
    setFloats((active) => addCoinFloats(active, news.entries, now, {
      reduced: reduced.current,
      play: (agentId) => nodded.has(agentId),
    }));
  }), []);

  // Each float goes when its 2 seconds are over.
  useEffect(() => {
    if (!floats.length) return;
    const now = Date.now();
    const next = Math.min(...floats.map((f) => f.until));
    const id = window.setTimeout(() => setFloats((active) => liveCoinFloats(active, Date.now())), Math.max(0, next - now));
    return () => window.clearTimeout(id);
  }, [floats]);

  const place = useCallback((list: readonly TagInput[]) => {
    anchors.current = new Map(list.map((a) => [a.id, a]));
    for (const [id, el] of nodes.current) moveTo(el, id, anchors.current.get(id));
  }, []);
  const members = useCallback(() => live.current, []);
  useImperativeHandle(ref, () => ({ place, members }), [place, members]);

  if (!floats.length) return null;
  return (
    <div className="o3d-tags" aria-hidden="true" data-testid="coin-floats">
      {floats.map((f) => (
        <span
          key={`${f.agentId}:${f.startedAt}`}
          ref={(el) => {
            if (!el) { nodes.current.delete(f.agentId); return; }
            nodes.current.set(f.agentId, el);
            moveTo(el, f.agentId, anchors.current.get(f.agentId));
          }}
          data-testid="coin-float"
          data-member={f.agentId}
          className="absolute left-0 top-0 pointer-events-none"
        >
          <span
            ref={(el) => {
              // Rise and fade once (2 s), on the compositor; started when the float (re)starts.
              if (el && !el.dataset.played && typeof el.animate === 'function') {
                el.dataset.played = '1';
                el.animate(
                  // A short rise that stays inside the band kept free above the tag.
                  [{ opacity: 0, transform: 'translateY(4px)' }, { opacity: 1, transform: 'translateY(0)', offset: 0.15 }, { opacity: 1, offset: 0.75 }, { opacity: 0, transform: 'translateY(-2px)' }],
                  { duration: f.until - f.startedAt, easing: 'ease-out', fill: 'forwards' },
                );
              }
            }}
            className="block rounded-full px-2 py-0.5 bg-ao-surface border border-ao-hairline shadow-ao-card text-ao-body font-semibold font-mono-tabular text-amber-700 dark:text-amber-300 whitespace-nowrap"
          >
            {formatCoinDelta(f.amount)}
          </span>
        </span>
      ))}
    </div>
  );
});
