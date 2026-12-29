// 「看看摆哪」 in the shop (block SW-H, logic/placePreview.ts): which piece is being looked at, and the camera that goes to
// its place and back. It reads the room and moves the camera; it never writes a placement and never buys.
import { useCallback, useEffect, useMemo, useRef, useState, type RefObject } from 'react';
import type { WorldCatalogItem } from '@agent-office/shared';
import { MAX_FURNITURE_PLACEMENTS } from '@agent-office/shared/world';
import { useWorldLayout } from '../../world/hooks.ts';
import { useWorldStore } from '../../world/store.ts';
import type { CameraCommand, CameraFocus, CameraMove } from '../logic/cameraControl.ts';
import type { FurnitureRow } from '../logic/companyFurniture.ts';
import type { OfficePlan, ZoneId } from '../logic/officePlan.ts';
import { placeFinder, type PlaceSpot } from '../logic/placePreview.ts';
import type { CameraReport } from '../scene/CameraRig';
import { PLACEMENTS_FULL_TEXT, type Arrangement } from './useArrangement';

/** What the shop is given for it. */
export interface PlacePreviewControl {
  /** Where the item would stand (`where`), or why that cannot be shown now; null: this build cannot draw the item. */
  about: (item: WorldCatalogItem) => { where: string; blocked: null } | { where: null; blocked: string } | null;
  /** Shows this item in its place, or nothing. */
  show: (itemId: string | null) => void;
}

export function usePlacePreview(arrangement: Pick<Arrangement, 'loaded' | 'canPlace'>, rows: readonly FurnitureRow[], plan: OfficePlan): { spot: PlaceSpot | null; control: PlacePreviewControl } {
  const [itemId, show] = useState<string | null>(null);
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
  return { spot, control: useMemo(() => ({ about, show }), [about]) };
}

interface PlaceCamera {
  root: RefObject<HTMLElement | null>;
  plan: OfficePlan;
  report: CameraReport | null;
  command: CameraCommand | null;
  resetToken: number;
  /** The camera has somebody to look at (a card, the wardrobe, clothes being tried on). */
  taken: boolean;
  moveCamera: (move: CameraMove) => void;
  goToZone: (zone: ZoneId) => void;
  goHome: () => void;
}

/**
 * Takes the camera to `spot`, and when there is none any more back to the zone it showed before, else to the usual view.
 * Not when the camera has been moved since, by hand, by a key or by a button: then it is the user's and stays. A view turned
 * by hand before cannot be had back exactly (CameraReport does not say its angles): that one ends in the usual view too.
 */
export function usePlaceCamera(spot: PlaceSpot | null, camera: PlaceCamera): void {
  const { report, command, resetToken, root } = camera;
  const now = useRef({ ...camera, spot });
  useEffect(() => { now.current = { ...camera, spot }; });
  // What the camera shows or is on its way to: a report comes only when it has arrived.
  const aim = useRef<CameraFocus>('home');
  useEffect(() => { if (report) aim.current = report.focus; }, [report]);
  useEffect(() => { if (command) aim.current = command.move.kind === 'zone' ? command.move.focus ?? command.move.zone : 'free'; }, [command]);
  useEffect(() => { aim.current = 'home'; }, [resetToken]);

  const mine = useRef<{ itemId: string; seq: number; resetToken: number; back: ZoneId | 'home'; byHand: boolean } | null>(null);
  const key = spot && [spot.itemId, ...Object.values(spot.bounds)].join();
  useEffect(() => {
    const { spot: to, plan, ...c } = now.current;
    const had = mine.current;
    const still = had !== null && !had.byHand && had.seq === c.command?.seq && had.resetToken === c.resetToken;
    if (!to) {
      mine.current = null;
      if (!still || c.taken) return;
      if (had.back === 'home' || !plan.zones[had.back]) c.goHome();
      else c.goToZone(had.back);
      return;
    }
    // The same piece at another place (something was put where it stood): follows only a camera that is still there for it.
    if (had && !still && had.itemId === to.itemId) return;
    const before = aim.current;
    const back = still ? had.back : before === 'person' || before === 'free' ? 'home' : before;
    mine.current = { itemId: to.itemId, seq: (c.command?.seq ?? 0) + 1, resetToken: c.resetToken, back, byHand: false };
    c.moveCamera({ kind: 'zone', zone: 'lounge', focus: 'free', bounds: to.bounds });
  }, [key]);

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
