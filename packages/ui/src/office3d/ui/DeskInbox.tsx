// Strip at the bottom listing what waits for the user in this session (same items as before the rewrite).
// One row; the items that do not fit are not cut off at the edge: they are hidden (also from Tab and screen
// readers) and a 「还有 N 项」 button at the end of the row unfolds the strip upwards to show them all.
import { useLayoutEffect, useRef, useState } from 'react';
import type { DeskAction } from '../../utils/deskSignals';
import { openDeskAction } from '../actions';
import { moreLabel } from '../logic/inbox.ts';

/** What the item says after its label: a receipt's batch by name (logic/inbox.ts), else the signal's own detail. */
function detailOf(a: DeskAction, batches: ReadonlyMap<string, string>): string {
  if (a.type === 'receipt') return batches.get(a.runId) ?? '一批交付';
  return a.detail;
}

export function DeskInbox({ actions, connected, batches = new Map() }: {
  actions: readonly DeskAction[]; connected: boolean; batches?: ReadonlyMap<string, string>;
}) {
  const list = useRef<HTMLDivElement>(null);
  const [hidden, setHidden] = useState(0);
  const [expanded, setExpanded] = useState(false);
  const items = connected ? actions : [];
  const shape = items.map(a => a.key).join('|');

  // Which items wrapped below the first row: hidden while folded. Measured again when the strip changes size.
  useLayoutEffect(() => {
    const el = list.current;
    if (!el) return;
    const measure = () => {
      const children = [...el.children] as HTMLElement[];
      for (const c of children) c.removeAttribute('data-overflow');
      if (expanded || !children.length) {
        setHidden(0);
        return;
      }
      const first = children[0].offsetTop;
      let count = 0;
      for (const c of children) {
        if (c.offsetTop > first + 2) {
          c.setAttribute('data-overflow', '');
          count++;
        }
      }
      setHidden(count);
    };
    measure();
    if (typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [shape, expanded]);

  if (connected && actions.length === 0) return null;
  const listId = 'o3d-inbox-items';
  return (
    <div className="o3d-inbox" data-testid="desk-inbox" role="region" aria-label="本会话待处理" data-expanded={expanded || undefined}>
      <span className="o3d-inbox__title">{connected ? `等你处理 · ${actions.length}` : '离线快照 · 重连后可处理'}</span>
      {connected && (
        <div className="o3d-inbox__items" id={listId} ref={list}>
          {items.map(a => {
            const detail = detailOf(a, batches);
            return (
              <button key={a.key} type="button" className="o3d-btn" data-desk-target={a.type} title={`${a.label} · ${detail}`} onClick={() => void openDeskAction(a)}>
                <span className="o3d-inbox__label">{a.label}</span>
                <span className="o3d-inbox__detail">{detail}</span>
              </button>
            );
          })}
        </div>
      )}
      {connected && (hidden > 0 || expanded) && (
        <button type="button" className="o3d-btn o3d-inbox__more" data-testid="desk-inbox-more" aria-expanded={expanded} aria-controls={listId}
          onClick={() => setExpanded(v => !v)}>
          {moreLabel(hidden, expanded)}
        </button>
      )}
    </div>
  );
}
