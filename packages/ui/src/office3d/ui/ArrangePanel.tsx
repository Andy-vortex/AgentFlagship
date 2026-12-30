// 「布置办公室」: the company's furniture on the grid of the office plan (only furniture the treasury owns
// can be placed; logic/furnitureGrid.ts), the few built-in pieces switched on or off between fixed
// spots, and when the lamps are on; on a second page the decor in use (DecorSection). Furniture and decor
// are the kernel's layout: how each change ended is said at the foot (ArrangeFoot.tsx), and nothing is called done before it is.
// While it is open a click on a piece in the picture selects it here (block ARR; logic/arrangePick.ts, scene/ArrangePicker.tsx).
import { useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type MouseEvent } from 'react';
import type { FurnitureZone, Office3DLightingMode } from '@agent-office/shared';
import { ArrowDown, ArrowLeft, ArrowRight, ArrowUp, Check, Loader2, Pin, RotateCw, X } from 'lucide-react';
import { OPTIONAL_PIECES, type PieceState } from '../logic/furniture.ts';
import type { OfficePlan } from '../logic/officePlan.ts';
import { cellText, freePlaceFor, type FurnitureRow } from '../logic/companyFurniture.ts';
import {
  PLACE_PROBLEM_TEXT, PLACE_REFUSAL_TEXT, blockedCells, checkPlacement, movedBy, turned, type GridPlacement,
} from '../logic/furnitureGrid.ts';
import type { Arrangement } from '../hooks/useArrangement';
import type { LayoutOutcome } from '../../world/layoutQueue.ts';
import { useWorldStore } from '../../world/store.ts';
import { NOTHING, NOT_COUNTED, SAVING_STATE, earlierSaid, saidText, savingOf, settledSaid, targetOf, type Done, type Said, type Saving } from '../logic/arrangeSaid.ts';
import { SEARCH_FROM, filterRows, groupRows, zonesToOffer } from '../logic/storageFilter.ts';
import { ArrangeFoot, refusalReason } from './ArrangeFoot';
import { DecorSection } from './DecorSection';
import { cursorCells, moveCursor, type GridCursor } from '../logic/gridCursor.ts';
import { GRID_LEGEND, gridCellKinds } from '../logic/gridMap.ts';
import { fixedBoxes, pieceBoxes, selectionMarks, setArrangeSession, type Picked } from '../logic/arrangePick.ts';
import { OnePress } from '../logic/onePress.ts';
import { ROW_STATE, rowState, whereText } from '../logic/arrangeRows.ts';
import { ShopArt } from '../../components/world/ShopItemRow';
import { useEscape } from './useEscape';

const LIGHTING: Array<{ id: Office3DLightingMode; label: string }> = [
  { id: 'auto', label: '跟着时间' },
  { id: 'on', label: '一直开' },
  { id: 'off', label: '一直关' },
];

interface ArrangePanelProps {
  arrangement: Arrangement;
  onClose: () => void;
  /** The room as drawn now; with `furniture`, the grid section shows (the world is ready). */
  plan?: OfficePlan;
  furniture?: readonly FurnitureRow[] | null;
  /** Opens the shop on a tab (furniture when the store room is empty, decor from the 装修 page). */
  onOpenShop?: (tab: 'furniture' | 'decor') => void;
  /** The page it opens on (the shop's 「去布置」 for decor opens 装修). */
  startPage?: Page;
}

const PAGES = [{ id: 'furniture', label: '家具' }, { id: 'decor', label: '装修' }] as const;
type Page = (typeof PAGES)[number]['id'];

export function ArrangePanel({ arrangement, onClose, plan, furniture, onOpenShop, startPage = 'furniture' }: ArrangePanelProps) {
  const { pieces, config, setPiece, setLighting, phase, retry } = arrangement;
  // Nothing can change before the stored arrangement has been read: the kernel replaces it as a whole, so a
  // write made earlier would wipe it (B15 review fix 4). Every control that writes waits, and says why.
  const locked = phase !== 'ready';
  const [pieceNote, setPieceNote] = useState('');
  const pagesId = useId();
  const [picked, setPicked] = useState<Page>(startPage);
  const paged = !!(plan && furniture);
  const page = paged ? picked : 'furniture';
  const onPageKey = (e: KeyboardEvent<HTMLButtonElement>) => {
    if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(e.key)) return;
    e.preventDefault();
    const next: Page = e.key === 'Home' ? 'furniture' : e.key === 'End' ? 'decor' : page === 'furniture' ? 'decor' : 'furniture';
    goTo(next);
    ref.current?.querySelector<HTMLElement>(`[data-arrange-page="${next}"]`)?.focus();
  };
  const changePiece = (id: string, next: PieceState) => {
    const result = setPiece(id, next);
    // A new piece the stored list cannot hold is not claimed as placed (review round 3, N5).
    setPieceNote(result.written ? '' : result.reason ? PLACE_REFUSAL_TEXT[result.reason] : '布置还没读到，先不能改。');
  };
  useEscape(onClose);
  // 摆上 and 收起 replace each other: after either, focus goes to the same piece's row (else the panel),
  // never to the page body, where the next Esc would close the whole workspace instead of this panel.
  const ref = useRef<HTMLDivElement>(null);
  // Opening moves focus into the panel (it is read out by its name); closing hands it back to the control
  // that opened it (the toolbar's 布置 button) when focus would otherwise be left on the page body.
  useEffect(() => {
    const panel = ref.current;
    const opener = document.activeElement instanceof HTMLElement && document.activeElement !== document.body ? document.activeElement : null;
    if (panel && !panel.contains(document.activeElement)) panel.focus({ preventScroll: true });
    return () => {
      requestAnimationFrame(() => {
        const active = document.activeElement;
        if (active && active !== document.body && active.isConnected) return;
        if (opener?.isConnected) opener.focus({ preventScroll: true });
      });
    };
  }, []);
  // Which piece is selected, here because a click in the picture selects too, whichever page is open.
  const [activeId, setActiveId] = useState<string | null>(null);
  const [said, setSaid] = useState<Said>(NOTHING);
  const setNote = useCallback((note: string | Said) => setSaid(typeof note === 'string' ? { kind: 'text', text: note } : note), []);
  const layoutSave = useWorldStore(s => s.layoutSave);
  const saving = useMemo(() => savingOf(layoutSave), [layoutSave]);
  // The answer to what was done last decides the line; an older one only adds that it was stored or refused, and after closing none speaks.
  const latest = useRef(0);
  const act = useCallback((a: Act) => {
    const seq = ++latest.current;
    setSaid({ kind: 'act', target: a.target, doing: a.doing, done: a.done, state: 'sending' });
    void a.saved.then(outcome => {
      if (seq !== latest.current) {
        setSaid(now => earlierSaid(now, a.target, outcome));
        return;
      }
      const listed = useWorldStore.getState().layoutSave.refused.some(r => targetOf(r.change) === a.target);
      setSaid(now => settledSaid(now, outcome, !outcome.ok && outcome.reason === 'refused' && !listed ? `${a.lost}：${refusalReason(outcome.error)}` : ''));
      if (!outcome.ok) a.undone?.();
    });
  }, []);
  /** The piece to bring into sight in the list, and how often that was asked. */
  const [reveal, setReveal] = useState<Reveal>({ ownedId: null, seq: 0 });
  const onPick = useCallback((what: Picked) => {
    if (what.kind === 'fixed') {
      setNote(what.why);
      return;
    }
    const row = what.kind === 'piece' ? furniture?.find(r => r.ownedId === what.ownedId) : undefined;
    if (!row?.placement) {
      setNote(activeId ? '没有选中家具。' : '');
      setActiveId(null);
      return;
    }
    setPicked('furniture');
    setActiveId(row.ownedId);
    setReveal(v => ({ ownedId: row.ownedId, seq: v.seq + 1 }));
    setSaid({ kind: 'picked', ownedId: row.ownedId });
  }, [furniture, activeId, setActiveId, setNote]);
  /** On 装修 no piece is selected: its marks and the hint about the arrows go too. How the last change ends is still said. */
  const goTo = (next: Page) => {
    setPicked(next);
    if (next !== 'decor') return;
    setActiveId(null);
    setSaid(now => (now.kind === 'act' ? now : NOTHING));
  };
  /** A press that does not count: said behind what the one before it did. */
  const notCounted = useCallback(() => setSaid(now => (now.kind === 'act' ? { ...now, extra: true } : { kind: 'text', text: NOT_COUNTED })), []);
  // Taken away elsewhere: nothing is selected any more, and it says so unless the lines about refused changes do.
  const active = activeId ? furniture?.find(r => r.ownedId === activeId) : undefined;
  if (activeId && furniture && !active?.placement) {
    setActiveId(null);
    if (!layoutSave.refused.some(r => targetOf(r.change) === activeId)) setNote(`${active ? `${active.item.name}已经不在办公室里了，刚在别处被收回了仓库` : '选中的家具已经不在公司里了'}，没有选中家具了。`);
  }
  // Plants grow by the day: the time the panel was opened will do (hooks/useCompanyFurniture.ts).
  const [opened] = useState(() => Date.now());
  const boxes = useMemo(() => (plan && furniture ? [...pieceBoxes(furniture, plan, opened), ...fixedBoxes(plan, pieces)] : null), [plan, furniture, pieces, opened]);
  const marks = useMemo(() => (plan && furniture ? selectionMarks(furniture.find(r => r.ownedId === activeId), plan, opened) : []), [plan, furniture, activeId, opened]);
  const [me] = useState(() => ({}));
  useLayoutEffect(() => {
    if (boxes) setArrangeSession(me, { root: ref.current?.closest('[data-testid="office3d"]') ?? null, boxes, marks, onPick });
    else setArrangeSession(me, null);
  }, [me, boxes, marks, onPick]);
  useLayoutEffect(() => () => setArrangeSession(me, null), [me]);
  const keepFocus = useCallback((ownedId: string) => requestAnimationFrame(() => {
    const panel = ref.current;
    const active = document.activeElement;
    if (!panel || (active && active !== document.body && active.isConnected)) return;
    (panel.querySelector<HTMLElement>(`[data-owned-id="${ownedId}"] .o3d-btn:not([disabled])`) ?? panel).focus({ preventScroll: true });
  }), []);
  return (
    <div
      ref={ref}
      tabIndex={-1}
      className="o3d-panel ao-panel-scroll"
      role="dialog"
      aria-label="布置办公室"
      data-testid="office3d-arrange"
    >
      <div className="o3d-row">
        <span className="o3d-panel__title o3d-row__label">布置办公室</span>
        <button type="button" className="o3d-btn o3d-card__close" aria-label="关闭布置" onClick={onClose}>
          <X size={14} aria-hidden="true" />
        </button>
      </div>
      {phase === 'loading' && (
        <p className="o3d-panel__note o3d-row" role="status" data-testid="office3d-arrange-loading" style={{ margin: 0 }}>
          <Loader2 size={13} className="animate-spin motion-reduce:animate-none" aria-hidden="true" />正在读取布置…读到之前不能改，免得把已经摆好的覆盖掉。
        </p>
      )}
      {phase === 'failed' && (
        <div role="alert" data-testid="office3d-arrange-failed">
          <p className="o3d-shop-flow__head" style={{ margin: 0 }}>读取布置失败：没读到已经摆好的东西，所以先不能改。</p>
          <button type="button" className="o3d-btn" onClick={retry}>再试一次</button>
        </div>
      )}
      {paged && (
        <div className="o3d-shop-tabs" role="tablist" aria-label="布置什么">
          {PAGES.map(p => (
            <button key={p.id} type="button" role="tab" className="o3d-btn" data-arrange-page={p.id} id={`${pagesId}-${p.id}`}
              aria-selected={page === p.id} aria-controls={`${pagesId}-page`} tabIndex={page === p.id ? 0 : -1}
              onClick={() => goTo(p.id)} onKeyDown={onPageKey}>{p.label}</button>
          ))}
        </div>
      )}
      <div className="o3d-shop-body" {...(paged ? { role: 'tabpanel', id: `${pagesId}-page`, 'aria-labelledby': `${pagesId}-${page}` } : {})}>
      {page === 'decor' ? <DecorSection act={act} saving={saving} onOpenShop={onOpenShop && (() => onOpenShop('decor'))} /> : <>
      {plan && furniture && <GridSection arrangement={arrangement} plan={plan} rows={furniture} locked={locked || !arrangement.canPlace} onOpenShop={onOpenShop} onTouch={keepFocus}
        activeId={activeId} setActiveId={setActiveId} setNote={setNote} act={act} notCounted={notCounted} saving={saving} reveal={reveal} />}
      <div className="o3d-panel__title">自带小物件</div>
      <div className="o3d-panel__note">摆上或收起几件小物件，点“换位置”在几个固定位置之间挪动。</div>
      {OPTIONAL_PIECES.map(piece => {
        const state = pieces.get(piece.id) ?? { on: false, spot: 0 };
        const inputId = `o3d-piece-${piece.id}`;
        return (
          <div className="o3d-row" key={piece.id}>
            <input
              id={inputId}
              type="checkbox"
              className="o3d-check"
              checked={state.on}
              disabled={locked}
              onChange={e => changePiece(piece.id, { ...state, on: e.target.checked })}
            />
            <label htmlFor={inputId} className="o3d-row__label">{piece.label}</label>
            <button
              type="button"
              className="o3d-btn"
              disabled={locked || !state.on || piece.spots.length < 2}
              aria-label={`给${piece.label}换位置`}
              onClick={() => changePiece(piece.id, { on: true, spot: (state.spot + 1) % piece.spots.length })}
            >
              换位置
            </button>
          </div>
        );
      })}
      {pieceNote && <p className="o3d-panel__note" role="status" data-testid="office3d-arrange-piece-note" style={{ margin: 0 }}>{pieceNote}</p>}
      <div className="o3d-panel__title">灯</div>
      <div className="o3d-row" role="radiogroup" aria-label="灯什么时候亮">
        {LIGHTING.map(l => (
          <button
            key={l.id}
            type="button"
            role="radio"
            aria-checked={config.lightingMode === l.id}
            disabled={locked}
            className="o3d-btn"
            onClick={() => setLighting(l.id)}
          >
            {l.label}
          </button>
        ))}
      </div>
      </>}
      </div>
      <ArrangeFoot arrangement={arrangement} text={saidText(said, furniture ?? [], saving)} busy={said.kind === 'act' && said.state === 'sending' && saving.has(said.target)} />
    </div>
  );
}

/** A change on its way: what to say meanwhile and once it is stored, and `lost` when it was not; `undone` puts back what only the panel keeps. */
export interface Act { target: string; doing: string; done: Done; lost: string; saved: Promise<LayoutOutcome>; undone?: () => void }

interface Reveal { ownedId: string | null; seq: number }

const MOVES: Array<{ dc: number; dr: number; label: string; Icon: typeof ArrowLeft }> = [
  { dc: -1, dr: 0, label: '往左挪一格', Icon: ArrowLeft },
  { dc: 0, dr: -1, label: '往里挪一格', Icon: ArrowUp },
  { dc: 0, dr: 1, label: '往外挪一格', Icon: ArrowDown },
  { dc: 1, dr: 0, label: '往右挪一格', Icon: ArrowRight },
];

function GridSection({ arrangement, plan, rows, locked, onOpenShop, onTouch, activeId, setActiveId, setNote, act, notCounted, saving, reveal }: {
  arrangement: Arrangement; plan: OfficePlan; rows: readonly FurnitureRow[]; locked: boolean; onOpenShop?: ArrangePanelProps['onOpenShop']; onTouch: (ownedId: string) => void;
  activeId: string | null; setActiveId: (ownedId: string | null) => void; setNote: (note: string | Said) => void;
  act: (a: Act) => void; notCounted: () => void; saving: ReadonlyMap<string, Saving>; reveal: Reveal;
}) {
  const blocked = useMemo(() => blockedCells(plan), [plan]);
  const [query, setQuery] = useState('');
  const [pickedZone, setZone] = useState<FurnitureZone | null>(null);
  const zones = useMemo(() => zonesToOffer(rows), [rows]);
  const zone = zones.some(z => z.id === pickedZone) ? pickedZone : null;
  const searchable = rows.length >= SEARCH_FROM;
  const found = useMemo(() => filterRows(rows, searchable ? query : '', zone), [rows, searchable, query, zone]);
  const groups = groupRows(found);
  // A search or a kind that leaves the selected piece out: its row stays on top, or the marks in the picture and the arrows would have none.
  const left = rows.find(r => r.ownedId === activeId && rowState(r) === 'placed' && !found.includes(r));
  // Clicked in the picture: a search or a filter that hides its row is dropped, and the row comes into sight.
  const [shownSeq, setShownSeq] = useState(0);
  if (shownSeq !== reveal.seq) {
    setShownSeq(reveal.seq);
    if (!found.some(r => r.ownedId === reveal.ownedId)) {
      setQuery('');
      setZone(null);
    }
  }
  const listId = useId();
  const section = useRef<HTMLElement>(null);
  useEffect(() => {
    if (reveal.ownedId) section.current?.querySelector<HTMLElement>(`[data-owned-id="${reveal.ownedId}"]`)?.scrollIntoView({ block: 'nearest' });
  }, [reveal]);
  // Where Enter/Space on the grid map would put the selected piece; follows the piece after every move.
  const [cursor, setCursor] = useState<(GridCursor & { ownedId: string }) | null>(null);
  const placed = rows.filter(r => r.placement && r.model && !r.problem)
    .map(r => ({ placement: r.placement as GridPlacement, footprint: r.footprint }));

  const put = (row: FurnitureRow, next: GridPlacement | null, doing: string, done: Done) => {
    if (!row.model) return;
    onTouch(row.ownedId);
    if (next) {
      const problem = checkPlacement(plan, blocked, placed, { placement: next, footprint: row.footprint });
      if (problem) {
        setNote(`${row.item.name}挪不过去：${PLACE_PROBLEM_TEXT[problem]}。`);
        return;
      }
    }
    const result = arrangement.setPlacement(row.ownedId, next);
    if (!result.written) {
      // Never claim it was placed (B15 review fix 5): no room in the stored list, or not read yet.
      setNote(result.reason ?? '布置还没读到，先不能改。');
      return;
    }
    setActiveId(next ? row.ownedId : null);
    setCursor(next ? { ownedId: row.ownedId, col: next.col, row: next.row } : null);
    const { name } = row.item;
    if (!result.saved) setNote(`${name}先从画面里收起了；没存上的话，这里会说。`);
    else act({ target: row.ownedId, doing, done, saved: result.saved, lost: `「${name}」${next ? row.placement ? '没挪成' : '没摆上' : '没收回'}`, undone: () => setCursor(null) });
  };

  const placeNew = (row: FurnitureRow) => {
    const spot = freePlaceFor(plan, blocked, rows, row.ownedId, row.footprint);
    if (!spot) {
      setNote(`房间里没有空地方放${row.item.name}了，先收起别的家具。`);
      return;
    }
    put(row, spot, `正在把${row.item.name}摆上…`, at => `${row.item.name}${at ? `摆在${at}` : '摆上了'}。`);
  };

  // A press that was not meant for what has just slid under it does not count (logic/onePress.ts); of a key held down components/heldKeys.ts takes care.
  const [one] = useState(() => new OnePress());
  const onPress = (e: MouseEvent<HTMLElement>) => {
    const key = (e.target as HTMLElement).closest<HTMLElement>('[data-press]')?.dataset.press ?? '';
    if (one.counts({ key, detail: e.detail, x: e.clientX, y: e.clientY }, !(one.key && saving.get(one.key.split(' ')[1]) === 'sending'))) return;
    e.preventDefault();
    e.stopPropagation();
    notCounted();
  };

  const piece = (row: FurnitureRow) => {
    const state = rowState(row);
    const active = activeId === row.ownedId && state === 'placed';
    // Not confirmed yet: said in place of how it stands, with an icon of its own.
    const unsure = saving.get(row.ownedId);
    const { Icon: StateIcon, label: stateLabel } = unsure ? SAVING_STATE[unsure] : ROW_STATE[state];
    const whereId = `${listId}-${row.ownedId}`;
    return (
      <li key={row.ownedId} className="o3d-grid-item" data-testid="office3d-arrange-piece" data-owned-id={row.ownedId} data-state={state} data-saving={unsure} data-active={active || undefined}>
        <div className="o3d-row">
          <button
            type="button"
            className="o3d-grid-item__pick"
            data-press={`pick ${row.ownedId}`}
            aria-pressed={active}
            aria-disabled={state === 'placed' ? undefined : true}
            aria-describedby={whereId}
            onClick={() => {
              if (state === 'placed') {
                setActiveId(active ? null : row.ownedId);
                setNote('');
              } else if (unsure) setNote(`${row.item.name}还没存好，等一下。`);
              else setNote(`${row.item.name}${whereText(row)}，还不能挪动。${row.model ? '先点「摆上」。' : ''}`);
            }}
            title={state === 'placed' ? '选中后用下面的按钮挪动' : undefined}
          >
            <span className="o3d-grid-item__art" aria-hidden="true">
              <ShopArt item={row.item} />
              {active && <i className="o3d-grid-item__check"><Check size={12} strokeWidth={3} /></i>}
            </span>
            <span className="o3d-grid-item__name">{row.item.name}</span>
          </button>
          {row.model && (!row.placement || row.problem) && (
            <button type="button" className="o3d-btn" data-press={`out ${row.ownedId}`} disabled={locked} onClick={() => placeNew(row)}>摆上</button>
          )}
          {row.placement && (
            <button type="button" className="o3d-btn" data-press={`away ${row.ownedId}`} disabled={locked} aria-label={`把${row.item.name}收回仓库`}
              onClick={() => put(row, null, `正在把${row.item.name}收回仓库…`, at => `${row.item.name}收回仓库了${at ? `，后来又在别处摆了出来，现在${at}` : ''}。`)}>收起</button>
          )}
        </div>
        <div id={whereId} className="o3d-grid-item__where">
          <span className="o3d-grid-item__state"><StateIcon size={12} aria-hidden="true" />{active ? '选中 · ' : ''}{stateLabel}</span>
          {unsure ? row.placement ? `摆到${cellText(row.placement)}` : '收回仓库' : whereText(row)}
        </div>
        {active && row.placement && (
          <div className="o3d-row" role="group" aria-label={`挪动${row.item.name}`}>
            {MOVES.map(({ dc, dr, label, Icon }) => (
              <button key={label} type="button" className="o3d-btn o3d-btn--icon" disabled={locked} aria-label={`把${row.item.name}${label}`} title={label}
                onClick={() => put(row, movedBy(row.placement as GridPlacement, dc, dr), `正在把${row.item.name}${label}…`, at => `${row.item.name}${label}${at ? `，现在${at}` : ''}。`)}>
                <Icon size={13} aria-hidden="true" />
              </button>
            ))}
            <button type="button" className="o3d-btn" disabled={locked} aria-label={`把${row.item.name}转 90 度`}
              onClick={() => put(row, turned(row.placement as GridPlacement), `正在把${row.item.name}转 90°…`, () => `${row.item.name}转了 90°。`)}>
              <RotateCw size={13} aria-hidden="true" />转向
            </button>
          </div>
        )}
      </li>
    );
  };

  return (
    <section ref={section} aria-label="公司的家具" data-testid="office3d-arrange-grid" className="o3d-shop-body" onClickCapture={onPress}>
      <div className="o3d-panel__title">公司的家具</div>
      <div className="o3d-panel__note">
        金库买的家具按格子摆。点「摆上」放到空地方，再用方向按钮挪、「转向」转 90°；桌椅、座位和走道上放不了。在办公室画面里点一下家具，或者点清单里的名字，就选中它；选中后也可以点一下格子图，用方向键选位置，回车或空格摆过去。
      </div>
      {!arrangement.canPlace && (
        <p className="o3d-panel__note" role="status" style={{ margin: 0 }}>本地服务的版本太旧，还不能存家具的摆放；已经摆好的照样显示。更新后就能摆。</p>
      )}
      <GridMap plan={plan} blocked={blocked} rows={rows} activeId={activeId} cursor={cursor}
        onCursor={setCursor} onPick={(row, at) => {
          const p = row.placement as GridPlacement;
          if (at.col === p.col && at.row === p.row) {
            setNote({ kind: 'act', target: row.ownedId, doing: '', done: now => (now ? `${row.item.name}已经在${now}了。` : `${row.item.name}还没存好，等一下。`), state: 'stored' });
            return;
          }
          put(row, { ...p, col: at.col, row: at.row }, `正在把${row.item.name}摆到${cellText(at)}…`, now => `${row.item.name}摆好了${now ? `，现在${now}` : ''}。`);
        }} />
      {rows.length === 0 ? (
        <div className="o3d-row">
          <span className="o3d-panel__note o3d-row__label">仓库里还没有家具，去商店买一件就能摆放。</span>
          {onOpenShop && <button type="button" className="o3d-btn" onClick={() => onOpenShop('furniture')}>去商店</button>}
        </div>
      ) : (
        <>
        {searchable && (
          <input type="search" className="o3d-input" value={query} onChange={e => setQuery(e.target.value)}
            aria-label="找家具" placeholder="找家具" data-testid="office3d-arrange-search" />
        )}
        {zones.length > 0 && (
          <div className="o3d-storage-zones" role="group" aria-label="只看哪一类家具">
            <button type="button" className="o3d-btn" aria-pressed={zone === null} onClick={() => setZone(null)}>全部</button>
            {zones.map(z => (
              <button key={z.id} type="button" className="o3d-btn" aria-pressed={zone === z.id} onClick={() => setZone(z.id)}>{z.label}</button>
            ))}
          </div>
        )}
        {left && (
          <div className="o3d-grid-left" data-testid="office3d-arrange-left">
            <div className="o3d-panel__note"><Pin size={12} aria-hidden="true" /> 当前选中，不在筛选结果里</div>
            <ul className="o3d-grid-list" aria-label="当前选中的家具，不在筛选结果里">{piece(left)}</ul>
          </div>
        )}
        {found.length === 0 && <p className="o3d-panel__note" role="status" style={{ margin: 0 }}>没有找到这样的家具，换个词试试。</p>}
        {[{ label: '摆着的', rows: groups.placed }, { label: '在仓库', rows: groups.stored }].map(group => group.rows.length > 0 && (
        <div key={group.label}>
        <div className="o3d-panel__note">{group.label} {group.rows.length} 件</div>
        <ul className="o3d-grid-list" aria-label={`${group.label}的家具`}>
          {group.rows.map(piece)}
        </ul>
        </div>
        ))}
        </>
      )}
    </section>
  );
}

/**
 * A small top view of the grid: blocked cells, placed pieces, the selected one. While a placed piece is
 * selected it is also a button: the arrow keys move a cursor (Shift for four cells, Home/End to the row's
 * ends), the cells the piece would cover there are outlined, and Enter or Space puts it there. Otherwise
 * it is decoration only.
 */
function GridMap({ plan, blocked, rows, activeId, cursor, onCursor, onPick }: {
  plan: OfficePlan; blocked: Uint8Array; rows: readonly FurnitureRow[]; activeId: string | null;
  cursor: (GridCursor & { ownedId: string }) | null;
  onCursor: (c: GridCursor & { ownedId: string }) => void;
  onPick: (row: FurnitureRow, at: GridCursor) => void;
}) {
  const hintId = useId();
  const active = rows.find(r => r.ownedId === activeId && r.placement && !r.problem && r.model) ?? null;
  const at: GridCursor | null = active?.placement
    ? (cursor && cursor.ownedId === active.ownedId ? cursor : { col: active.placement.col, row: active.placement.row })
    : null;
  const target = new Set(active?.placement && at ? cursorCells(at, active.footprint, active.placement.turns, plan.gridCols, plan.gridRows) : []);
  const cells = useMemo(() => gridCellKinds(plan.gridCols, plan.gridRows, blocked,
    rows.flatMap(r => (r.placement && !r.problem && r.model ? [{ ownedId: r.ownedId, placement: r.placement, footprint: r.footprint }] : [])),
    activeId), [plan, blocked, rows, activeId]);
  const style = { gridTemplateColumns: `repeat(${plan.gridCols}, 12px)` };
  const cellNodes = cells.map((c, i) => (
    <span key={i} data-cell={c} className={[
      'o3d-grid-map__cell', c !== 'free' && `o3d-grid-map__cell--${c}`, target.has(i) && 'o3d-grid-map__cell--target',
    ].filter(Boolean).join(' ')} />
  ));
  // What the cells mean, drawn with the same cells (texture and symbol, not colour alone).
  const legend = (
    <ul className="o3d-grid-legend" aria-hidden="true" data-testid="office3d-arrange-legend">
      {GRID_LEGEND.filter(l => l.kind !== 'target' || (active && at)).map(l => (
        <li key={l.kind}>
          <span className={`o3d-grid-map__cell${l.kind === 'free' ? '' : l.kind === 'target' ? ' o3d-grid-map__cell--target' : ` o3d-grid-map__cell--${l.kind}`}`} />{l.text}
        </li>
      ))}
    </ul>
  );
  if (!active || !at) {
    return <><div className="o3d-grid-map" aria-hidden="true" style={style}>{cellNodes}</div>{legend}</>;
  }
  const onKeyDown = (e: KeyboardEvent<HTMLButtonElement>) => {
    const next = moveCursor(at, e.key, e.shiftKey, plan.gridCols, plan.gridRows);
    if (!next) return;
    e.preventDefault();
    onCursor({ ownedId: active.ownedId, ...next });
  };
  return (
    <>
      <button
        type="button"
        className="o3d-grid-map o3d-grid-map--pick"
        style={style}
        data-testid="office3d-arrange-map"
        data-cursor-col={at.col}
        data-cursor-row={at.row}
        aria-label={`给${active.item.name}选位置的格子图`}
        aria-describedby={hintId}
        onKeyDown={onKeyDown}
        onClick={() => onPick(active, at)}
      >
        {cellNodes}
      </button>
      {legend}
      <span id={hintId} className="sr-only" aria-live="polite">
        {`光标在${cellText(at)}。方向键挪光标，按住 Shift 一次挪四格；回车或空格把${active.item.name}摆到这里。`}
      </span>
    </>
  );
}
