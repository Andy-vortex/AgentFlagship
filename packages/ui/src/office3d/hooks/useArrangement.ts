// 「布置办公室」 state: which optional pieces are out, where, and the lamp mode. Stored through the
// existing kernel route /api/office3d/diy-config; items this view did not write are kept untouched.
// Company furniture stands in the kernel's layout (/api/world/layout, through the world store; block U5). Pieces an
// older version put into the 3D settings show until they have been moved over (hooks/useLayoutUpkeep.ts).
// Reading and writing go through logic/arrangementSync.ts: nothing is written before the stored settings have
// been read (the kernel replaces them as a whole), and a change made just before the view closes is still sent.
import { useCallback, useEffect, useMemo, useSyncExternalStore } from 'react';
import type { Office3DDiyConfig, Office3DLightingMode } from '@agent-office/shared';
import { apiClient } from '../../api/client';
import { OPTIONAL_PIECES, pieceResult, readArrangement, withLighting, type PieceState } from '../logic/furniture.ts';
import { PLACE_REFUSAL_TEXT, placeGridItem, readGridPlacements, type GridPlacement, type PlaceRefusal, type PlaceResult } from '../logic/furnitureGrid.ts';
import { rotationOf, shownPlacements } from '../logic/layoutShown.ts';
import { createArrangementSync, type ArrangementPhase, type ArrangementSync, type ChangeOutcome } from '../logic/arrangementSync.ts';
import { useWorldLayout } from '../../world/hooks.ts';
import type { LayoutOutcome } from '../../world/layoutQueue.ts';
import { selectLayout } from '../../world/model.ts';
import { useWorldStore } from '../../world/store.ts';
import { MAX_FURNITURE_PLACEMENTS } from '@agent-office/shared/world';

const SAVE_DELAY_MS = 400;
const NO_META = { name: '', model: '' };
export const PLACEMENTS_FULL_TEXT = `公司家具最多摆 ${MAX_FURNITURE_PLACEMENTS} 件，摆不下了，先收起别的。`;

export interface Arrangement {
  config: Office3DDiyConfig;
  pieces: ReadonlyMap<string, PieceState>;
  /** The stored settings have been read; only then can anything change. */
  loaded: boolean;
  /** loading: reading; failed: could not read (nothing can change until retry() reads them). */
  phase: ArrangementPhase;
  retry: () => void;
  /** The 3D settings (small pieces, lamps) could not be stored. The furniture and the decor have the world store's layoutSave. */
  saveFailed: boolean;
  /** A failed save will be tried again by itself (false once the automatic tries are used up). */
  retrying: boolean;
  /** Saves the waiting changes now (再试一次). */
  retrySave: () => void;
  /** Changes the kernel could not take when they were saved (another tab filled the list), with the reason. */
  notStored: ReadonlyArray<{ what: string; reason: string }>;
  /** written: false when refused (settings not read yet, or a new piece the kernel's 60 items cannot hold). */
  setPiece: (pieceId: string, state: PieceState) => { written: boolean; reason?: PlaceRefusal };
  setLighting: (mode: Office3DLightingMode) => boolean;
  /** Company furniture on the grid, by owned item id: the kernel's layout and the old entries not moved over yet. */
  placements: readonly GridPlacement[];
  /** Placements still in the 3D settings, from an older version (logic/legacyPlacements.ts). */
  legacy: readonly GridPlacement[];
  /** Removes an old entry; false when the settings have not been read. */
  forgetLegacy: (ownedId: string) => boolean;
  /** False with a kernel that has no layout routes: furniture shows where it stands and cannot be moved. */
  canPlace: boolean;
  /**
   * Put a piece at a place, or away (null): shown at once, sent through the world store's queue. What the kernel
   * then refuses is in the store's layoutSave.refused. written: false when nothing was sent, with the reason.
   * saved: how it ended; without it only an entry of the 3D settings was taken out, which `saveFailed` answers for.
   */
  setPlacement: (ownedId: string, placement: GridPlacement | null) => { written: boolean; reason?: string; saved?: Promise<LayoutOutcome> };
}

/**
 * One per page, shared by every 3D view on it (review round 3, N4): two views (or a view that closes and one
 * that opens) never hold two copies that overwrite each other. Created on first use.
 */
let shared: ArrangementSync | null = null;
function sharedSync(): ArrangementSync {
  shared ??= createArrangementSync({
    load: () => apiClient.getOffice3DDiyConfig(),
    save: (config) => apiClient.saveOffice3DDiyConfig(config),
  }, { delayMs: SAVE_DELAY_MS });
  return shared;
}

/** A grid or piece result as a change the save can report when it is refused on what is stored then. */
function asChange(result: PlaceResult): ChangeOutcome {
  return result.written ? { config: result.config, written: true }
    : { config: result.config, written: false, reason: result.reason ? PLACE_REFUSAL_TEXT[result.reason] : undefined };
}

export function useArrangement(): Arrangement {
  const sync = sharedSync();
  // The world the arrangement belongs to (economyStartedAt is set once when a world is created): another one
  // (a world reset, another kernel) drops what this page could not store for the old one.
  const world = useWorldStore(s => s.world?.economyStartedAt);
  useEffect(() => {
    if (world !== undefined && world !== null) sync.setScope('world:' + world);
  }, [sync, world]);
  useEffect(() => {
    sync.start();
    // Going away: a change still waiting for its delay is sent now (dispose flushes), not dropped.
    return () => sync.dispose();
  }, [sync]);
  const state = useSyncExternalStore(sync.subscribe, sync.state, sync.state);

  const setPiece = useCallback((pieceId: string, piece: PieceState) => {
    if (sync.state().phase !== 'ready') return { written: false };
    const result = pieceResult(sync.state().config, pieceId, piece);
    if (!result.written) return { written: false, reason: result.reason };
    const what = OPTIONAL_PIECES.find(p => p.id === pieceId)?.label ?? '小物件';
    return { written: sync.commit(c => asChange(pieceResult(c, pieceId, piece)), { what }) };
  }, [sync]);
  const setLighting = useCallback((mode: Office3DLightingMode) => sync.commit(c => withLighting(c, mode)), [sync]);
  const legacy = useMemo(() => readGridPlacements(state.config), [state.config]);
  const layout = useWorldLayout();
  const placements = useMemo(() => shownPlacements(layout, legacy), [layout, legacy]);
  const forgetLegacy = useCallback((ownedId: string) => sync.commit(c => placeGridItem(c, ownedId, null, NO_META).config, { what: '旧的摆放记录' }), [sync]);
  const setPlacement = useCallback((ownedId: string, placement: GridPlacement | null) => {
    const world = useWorldStore.getState();
    const shown = selectLayout(world);
    // The old entries must be known first: a place they take would look free.
    if (!shown || sync.state().phase !== 'ready') return { written: false };
    const inLayout = shown.placements.some(p => p.ownedId === ownedId);
    if (placement) {
      if (!inLayout && shown.placements.length >= MAX_FURNITURE_PLACEMENTS) return { written: false, reason: PLACEMENTS_FULL_TEXT };
      // An old entry of this piece stays until the kernel has the new place (useLayoutUpkeep): refused, it stands as before.
      return { written: true, saved: world.placeFurniture(ownedId, { col: placement.col, row: placement.row, rotation: rotationOf(placement.turns) }) };
    }
    // Put away for good: an old entry left behind would bring the piece back.
    if (readGridPlacements(sync.state().config).some(p => p.ownedId === ownedId)) forgetLegacy(ownedId);
    return inLayout ? { written: true, saved: world.putAwayFurniture(ownedId) } : { written: true };
  }, [sync, forgetLegacy]);
  const retry = useCallback(() => sync.retry(), [sync]);
  const retrySave = useCallback(() => {
    sync.retrySave();
    useWorldStore.getState().retryLayout();
  }, [sync]);
  const pieces = useMemo(() => readArrangement(state.config), [state.config]);

  return {
    config: state.config, pieces, loaded: state.phase === 'ready', phase: state.phase, retry, saveFailed: state.saveFailed, retrying: state.retrying, retrySave, notStored: state.notStored,
    setPiece, setLighting, placements, legacy, forgetLegacy, canPlace: layout !== null, setPlacement,
  };
}
