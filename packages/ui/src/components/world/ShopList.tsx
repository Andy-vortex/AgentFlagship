// The goods of the shop as a grid of cells (block SW-G): one column in the narrow shop, two or three in the wide one.
// Only the rows in view (and a few around them) are drawn, so 246 items scroll as easily as 10; rows are as tall as
// what stands in them, so each is measured. The scroll is the panel's. Keyboard: Tab stops at one item and its buttons,
// the arrow keys, Home, End and PageUp / PageDown go from item to item.
import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { shelfKeyTarget, shelfPlan, type ShelfRow } from './shopFilter.ts';
import { neighbourOf } from './shopFlow.ts';

export interface ShopListProps {
  rows: readonly ShelfRow[];
  cols: 1 | 2 | 3;
  label: string;
  /** Id of the words that explain the keys. */
  describedBy: string;
  /** The scrolling panel. */
  scroller: React.RefObject<HTMLElement | null>;
  /** Changes when other goods are looked at (tab, search, filters): the list starts from its top again. */
  startKey: string;
  /** Items whose rows stay drawn wherever the scroll is: the one being bought, the one being tried on. */
  pinned: readonly (string | null)[];
  cell: (row: ShelfRow, place: { index: number; current: boolean; tile: boolean }) => React.ReactNode;
  /** What opens below a line of tiles; null: nothing. Not asked for in one column (the item shows it itself). */
  detail: (row: ShelfRow) => React.ReactNode | null;
}

/** Heights before a row is measured. */
const GUESS_LINE = 88;
const GUESS_TILE = 190;
/** The view is told about the scroll in steps of this many px. */
const STEP = 32;

interface View { top: number; height: number }

/** The part of the list the panel shows now, in whole steps; the same object while it is the same. */
function viewOf(panel: HTMLElement | null, list: HTMLElement | null, was: View): View {
  if (!panel || !list) return was;
  const top = Math.max(0, Math.floor((panel.getBoundingClientRect().top - list.getBoundingClientRect().top) / STEP) * STEP);
  const height = Math.ceil(panel.clientHeight / STEP) * STEP + STEP;
  return was.top === top && was.height === height ? was : { top, height };
}

export function ShopList({ rows, cols, label, describedBy, scroller, startKey, pinned, cell, detail }: ShopListProps) {
  const listRef = useRef<HTMLDivElement | null>(null);
  const [view, setView] = useState<View>({ top: 0, height: 800 });
  const [heights, setHeights] = useState<ReadonlyMap<string, number>>(new Map());
  // By id, so the place is kept when the list around it changes.
  const [currentId, setCurrentId] = useState<string | null>(null);
  const [focusRequest, setFocusRequest] = useState(0);
  // Gone from the list (bought, while only what is missing is shown): the one after it is the current one now.
  const ids = useMemo(() => rows.map((r) => r.item.id), [rows]);
  const [before, setBefore] = useState(ids);
  if (before !== ids) {
    setBefore(ids);
    if (currentId && !ids.includes(currentId)) setCurrentId(neighbourOf(before, ids, currentId));
  }
  const current = Math.max(0, currentId ? ids.indexOf(currentId) : 0);
  const plan = shelfPlan({ rows, cols, heights, guess: cols === 1 ? GUESS_LINE : GUESS_TILE, view, current, pinned });

  const measure = useCallback((key: string, height: number) => {
    setHeights((m) => (Math.abs((m.get(key) ?? -1) - height) < 0.5 ? m : new Map(m).set(key, height)));
  }, []);

  // Where the list stands in the view of the panel: looked at on each scroll, and when anything it lies in changes its
  // size (a filter opens above it). The state only changes by whole steps.
  useEffect(() => {
    const panel = scroller.current;
    if (!panel) return;
    const look = () => setView((v) => viewOf(panel, listRef.current, v));
    panel.addEventListener('scroll', look, { passive: true });
    const observer = new ResizeObserver(look);
    for (let el: HTMLElement | null = listRef.current; el; el = el === panel ? null : el.parentElement) observer.observe(el);
    return () => {
      panel.removeEventListener('scroll', look);
      observer.disconnect();
    };
  }, [scroller]);

  // Other goods: from the first one, unless the list's top is still in view anyway.
  const started = useRef(startKey);
  useLayoutEffect(() => {
    if (started.current === startKey) return;
    started.current = startKey;
    setCurrentId(null);
    const panel = scroller.current;
    const list = listRef.current;
    if (!panel || !list) return;
    const above = panel.getBoundingClientRect().top + (parseFloat(getComputedStyle(panel).scrollPaddingTop) || 0) - list.getBoundingClientRect().top;
    if (above > 0) panel.scrollBy(0, -above);
  }, [startKey, scroller]);

  // Native listeners, like the ledger's list: the keys move the current item, focus anywhere in an item makes it that.
  const keyState = useRef({ rows, cols, current });
  // In a layout effect and before the one that moves the focus, which reads where the current item is now.
  useLayoutEffect(() => { keyState.current = { rows, cols, current }; });
  /** What of the list has the focus: its item and which control of it (its test id; the item itself has one too). */
  const focused = useRef<{ el: HTMLElement; id: string; control: string | undefined } | null>(null);
  useEffect(() => {
    const list = listRef.current;
    if (!list) return;
    const onKeyDown = (e: KeyboardEvent) => {
      const at = keyState.current;
      const target = e.target as HTMLElement;
      // Reading or answering a confirmation: the arrows are not about the list then.
      if (e.altKey || e.ctrlKey || e.metaKey || e.shiftKey || target.closest('.o3d-shop-flow')) return;
      const to = shelfKeyTarget(e.key, at.current, at.rows.length, at.cols);
      if (to === null) return;
      e.preventDefault();
      setCurrentId(at.rows[to].item.id);
      setFocusRequest((n) => n + 1);
    };
    const onFocusIn = (e: FocusEvent) => {
      const el = e.target as HTMLElement;
      const id = list.contains(el) ? el.closest<HTMLElement>('[data-item-id]')?.dataset.itemId : undefined;
      focused.current = id ? { el, id, control: el.dataset.testid } : null;
      if (id) setCurrentId(id);
    };
    list.addEventListener('keydown', onKeyDown);
    document.addEventListener('focusin', onFocusIn);
    return () => {
      list.removeEventListener('keydown', onKeyDown);
      document.removeEventListener('focusin', onFocusIn);
    };
  }, []);
  useLayoutEffect(() => {
    if (focusRequest === 0) return;
    const target = listRef.current?.querySelector<HTMLElement>(`[data-cell-index="${keyState.current.current}"]`);
    target?.focus({ preventScroll: true });
    target?.scrollIntoView({ block: 'nearest' });
  }, [focusRequest]);
  // The line with the focus was drawn anew (the shop draws back from three columns to one, the item left the list): the
  // focus goes to the same control of the same item, else to the next step of buying it, else to the item, or to the one
  // that took its place. Before useDialogFocus takes the lost focus back to the panel, and so without any deps.
  useLayoutEffect(() => {
    const was = focused.current;
    const list = listRef.current;
    if (!was || !list || was.el.isConnected || (document.activeElement && document.activeElement !== document.body)) return;
    const own = (what: string) => list.querySelector<HTMLElement>(`[data-item-id="${was.id}"] ${what}`);
    const target = (was.control ? own(`[data-testid="${was.control}"]:not([disabled])`) : null) ?? own('[data-flow-focus]')
      ?? list.querySelector<HTMLElement>(`[data-cell-index="${keyState.current.current}"]`);
    if (!target) return;
    target.focus({ preventScroll: true });
    const show = () => target.scrollIntoView({ block: 'nearest' });
    show();
    requestAnimationFrame(show); // once more when the new lines have been measured
  });

  return (
    <div
      ref={listRef}
      role="grid"
      className="o3d-shop-grid"
      aria-label={label}
      aria-describedby={describedBy}
      aria-rowcount={plan.count}
      aria-colcount={cols}
      data-testid="shop-list"
      data-cols={cols}
      data-count={rows.length}
      style={{ height: plan.height }}
    >
      {plan.lines.map((line) => (
        <Line key={line.key} id={line.key} top={line.top} onHeight={measure}>
          <div role="row" aria-rowindex={line.at + 1} className="o3d-shop-line">
            {line.cells.map(({ row, ...place }) => (
              <React.Fragment key={row.item.id}>{cell(row, { ...place, tile: cols > 1 })}</React.Fragment>
            ))}
          </div>
          {cols > 1 && line.cells.map(({ row }, i) => {
            const more = detail(row);
            return more && (
              <div key={row.item.id} role="row" className="o3d-shop-more" data-item-id={row.item.id} data-testid="shop-item-detail" data-col={i}>
                <div role="gridcell" aria-colspan={cols}>{more}</div>
              </div>
            );
          })}
        </Line>
      ))}
    </div>
  );
}

/** One line of the list, at its place; says how tall it is, and again whenever that changes. */
function Line({ id, top, onHeight, children }: { id: string; top: number; onHeight: (id: string, height: number) => void; children: React.ReactNode }) {
  const ref = useRef<HTMLDivElement | null>(null);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const tell = () => onHeight(id, el.getBoundingClientRect().height);
    tell();
    const observer = new ResizeObserver(tell);
    observer.observe(el);
    return () => observer.disconnect();
  }, [id, onHeight]);
  return <div ref={ref} role="presentation" className="o3d-shop-row" style={{ top }}>{children}</div>;
}
