// 「看看摆哪」 in the shop (block SW-H, logic/placePreview.ts): which piece is being looked at, and the camera that goes to
// its place and back. It reads the room and moves the camera; it never writes a placement and never buys.
import { useCallback, useEffect, useMemo, useRef, useState, type RefObject } from 'react';
import type { WorldCatalogItem } from '@agent-office/shared';
import { MAX_FURNITURE_PLACEMENTS } from '@agent-office/shared/world';
import { useWorldLayout } from '../../world/hooks.ts';
import { useWorldStore } from '../../world/store.ts';
import type { CameraCommand, CameraFocus, CameraMove } from '../logic/cameraControl.ts';
import type { CameraTurns } from '../logic/cameraTurns.ts';
import type { FurnitureRow } from '../logic/companyFurniture.ts';
import type { OfficePlan, ZoneId } from '../logic/officePlan.ts';
import { placeFinder, type PlaceSpot } from '../logic/placePreview.ts';
import type { CameraReport } from '../scene/CameraRig';
import { PLACEMENTS_FULL_TEXT, type Arrangement } from './useArrangement';

/** What the shop is given for it. */
export interface PlacePreviewControl {
  /** Where the item would stand (`where`), or why that cannot be shown now; null: this build cannot draw the item. */
  about: (item: WorldCatalogItem) => { where: string; blocked: null } | { where: null; blocked: string } | null;
  /** The button of this item is pressed: the camera is asked for now, though the piece is shown a little later. */
  press: (itemId: string) => void;
  /** Shows this item in its place, or nothing. */
  show: (itemId: string | null) => void;
}

export function usePlacePreview(arrangement: Pick<Arrangement, 'loaded' | 'canPlace'>, rows: readonly FurnitureRow[], plan: OfficePlan, turns: CameraTurns): { spot: PlaceSpot | null; /** The number the camera was asked for with when it was pressed. */ turn: number; control: PlacePreviewControl } {
  const [{ itemId, turn }, setAsked] = useState<{ itemId: string | null; turn: number }>({ itemId: null, turn: 0 });
  // The camera is sent only once the piece is in the room; whatever is pressed until then is pressed after this.
  const pressed = useRef<{ itemId: string; turn: number } | null>(null);
  const press = useCallback((id: string) => { pressed.current = { itemId: id, turn: turns.next() }; }, [turns]);
  const show = useCallback((id: string | null) => {
    const asked = { itemId: id, turn: id === null ? 0 : pressed.current?.itemId === id ? pressed.current.turn : turns.next() };
    pressed.current = null;
    setAsked(was => (was.itemId === id ? was : asked));
  }, [turns]);
  const catalog = useWorldStore(s => s.catalog);
  const stored = useWorldLayout()?.placements.length ?? 0;
  const { loaded, canPlace } = arrangement;
  const find = useMemo(() => placeFinder(rows, plan), [rows, plan]);
  const about = useCallback<PlacePreviewControl['about']>(item => {
    const spot = find(item);
    if (!spot) return null;
    const blocked = !loaded ? '布置还没读到，读到后再看'
      : !canPlace ? '本地服务的版本太旧，还不能摆家具'
      : stored >= MAX_FURNITURE_PLACEMENTS ? PLACEMENTS_FULL_TEXT
      : spot === 'full' ? `办公室里没有空地方放${item.name}了，先收起别的家具` : null;
    return blocked !== null || spot === 'full' ? { where: null, blocked: blocked ?? '' } : { where: spot.where, blocked: null };
  }, [find, loaded, canPlace, stored]);
  const spot = useMemo(() => {
    const item = itemId === null ? undefined : catalog?.items.find(i => i.id === itemId);
    const found = item && about(item)?.blocked === null ? find(item) : null;
    return found === 'full' ? null : found;
  }, [itemId, catalog, about, find]);
  return { spot, turn, control: useMemo(() => ({ about, press, show }), [about, press, show]) };
}

interface PlaceCamera {
  root: RefObject<HTMLElement | null>;
  plan: OfficePlan;
  report: CameraReport | null;
  command: CameraCommand | null;
  resetToken: number;
  turns: CameraTurns;
  /** The number of the look (usePlacePreview). */
  asked: number;
  /** The camera has somebody to look at (a card, the wardrobe, clothes being tried on). */
  taken: boolean;
  moveCamera: (move: CameraMove, turn?: number) => number;
  goToZone: (zone: ZoneId) => number | null;
  goHome: () => number;
}

/**
 * Takes the camera to `spot`, and when there is none any more back to the zone it showed before, else to the usual view.
 * Not when the camera has been moved since, by hand, by a key or by a button: then it is the user's and stays. A view turned
 * by hand before cannot be had back exactly (CameraReport does not say its angles): that one ends in the usual view too.
 */
export function usePlaceCamera(spot: PlaceSpot | null, camera: PlaceCamera): void {
  const { report, command, resetToken, root, asked } = camera;
  const now = useRef({ ...camera, spot });
  useEffect(() => { now.current = { ...camera, spot }; });
  // What the camera shows or is on its way to: a report comes only when it has arrived.
  const aim = useRef<CameraFocus>('home');
  useEffect(() => { if (report) aim.current = report.focus; }, [report]);
  useEffect(() => { if (command) aim.current = command.move.kind === 'zone' ? command.move.focus ?? command.move.zone : 'free'; }, [command]);
  useEffect(() => { aim.current = 'home'; }, [resetToken]);

  /** `turn`: the last number that was spent on this; `asked`: that of the look itself. */
  const mine = useRef<{ itemId: string; asked: number; turn: number; back: ZoneId | 'home'; byHand: boolean } | null>(null);
  /** The same of a look that has nothing to show at the moment. */
  const paused = useRef<{ asked: number; turn: number } | null>(null);
  const key = spot && [spot.itemId, asked, ...Object.values(spot.bounds)].join();
  useEffect(() => {
    const { spot: to, asked: look, turns, plan, ...c } = now.current;
    const had = mine.current;
    if (!to) {
      mine.current = null;
      if (!had || had.byHand || !turns.isLast(had.turn) || c.taken) return;
      const turn = had.back === 'home' || !plan.zones[had.back] ? c.goHome() : c.goToZone(had.back);
      if (turn !== null) paused.current = { asked: had.asked, turn };
      return;
    }
    const move: CameraMove = { kind: 'zone', zone: 'lounge', focus: 'free', bounds: to.bounds };
    const before = aim.current;
    const fresh = before === 'person' || before === 'free' ? 'home' : before;
    if (had?.asked === look) {
      // The same piece at another place (something was put where it stood): follows only a camera that is still there for it.
      if (!had.byHand && turns.isLast(had.turn)) had.turn = c.moveCamera({ ...move, follows: had.turn });
      return;
    }
    // From one piece straight to the next, the way back stays that of the first.
    const back = had && !had.byHand && look === had.turn + 1 ? had.back : fresh;
    const again = paused.current?.asked === look;
    const last = again ? paused.current!.turn : look;
    // Something was asked for since it was pressed: that has the camera.
    if (!turns.isLast(last)) mine.current = { itemId: to.itemId, asked: look, turn: look, back, byHand: true };
    else mine.current = { itemId: to.itemId, asked: look, turn: again ? c.moveCamera(move) : c.moveCamera(move, look), back, byHand: false };
  }, [key, asked]);

  // A drag of one pixel or one step of the wheel on the picture makes the camera the user's; a click does not.
  const shown = spot !== null;
  useEffect(() => {
    const view = root.current;
    if (!shown || !view) return;
    const moved = (e: Event) => {
      const on = e.target as Element | null;
      if (mine.current && on?.localName === 'canvas' && !on.closest('.o3d-panel') && (e.type === 'wheel' || (e as PointerEvent).buttons > 0)) mine.current.byHand = true;
    };
    view.addEventListener('wheel', moved, { passive: true });
    view.addEventListener('pointermove', moved);
    return () => {
      view.removeEventListener('wheel', moved);
      view.removeEventListener('pointermove', moved);
    };
  }, [shown, root]);
}
