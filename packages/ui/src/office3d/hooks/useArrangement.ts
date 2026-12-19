// 「布置办公室」 state: which optional pieces are out, where, and the lamp mode. Stored through the
// existing kernel route /api/office3d/diy-config; items this view did not write are kept untouched.
// Company furniture on the grid (logic/furnitureGrid.ts) is stored the same way until rooms have their own route.
// Reading and writing go through logic/arrangementSync.ts: nothing is written before the stored settings have
// been read (the kernel replaces them as a whole), and a change made just before the view closes is still sent.
import { useCallback, useEffect, useMemo, useSyncExternalStore } from 'react';
import type { Office3DDiyConfig, Office3DLightingMode } from '@agent-office/shared';
import { apiClient } from '../../api/client';
import { OPTIONAL_PIECES, pieceResult, readArrangement, withLighting, type PieceState } from '../logic/furniture.ts';
import { PLACE_REFUSAL_TEXT, placeGridItem, readGridPlacements, type GridPlacement, type PlaceRefusal, type PlaceResult } from '../logic/furnitureGrid.ts';
import { createArrangementSync, type ArrangementPhase, type ArrangementSync, type ChangeOutcome } from '../logic/arrangementSync.ts';
import { useWorldStore } from '../../world/store.ts';

const SAVE_DELAY_MS = 400;

export interface Arrangement {
  config: Office3DDiyConfig;
  pieces: ReadonlyMap<string, PieceState>;
  /** The stored settings have been read; only then can anything change. */
  loaded: boolean;
  /** loading: reading; failed: could not read (nothing can change until retry() reads them). */
  phase: ArrangementPhase;
  retry: () => void;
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
  /** Company furniture on the grid, by owned item id. */
  placements: readonly GridPlacement[];
  /**
   * Put a piece at a place, or away (null). `meta` names the stored item (item name and model file).
   * written: false when nothing was stored (settings not read yet, or no room: see reason).
   */
  setPlacement: (ownedId: string, placement: GridPlacement | null, meta: { name: string; model: string }) => { written: boolean; reason?: PlaceRefusal };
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
  const setPlacement = useCallback((ownedId: string, placement: GridPlacement | null, meta: { name: string; model: string }) => {
    if (sync.state().phase !== 'ready') return { written: false };
    // Checked now for the answer on screen; the change itself is replayed onto what is stored when it is
    // saved (another tab may have changed it), so it is a function of the config, not this result.
    const result = placeGridItem(sync.state().config, ownedId, placement, meta);
    if (!result.written) return { written: false, reason: result.reason };
    return { written: sync.commit(c => asChange(placeGridItem(c, ownedId, placement, meta)), { what: meta.name }) };
  }, [sync]);
  const retry = useCallback(() => sync.retry(), [sync]);
  const retrySave = useCallback(() => sync.retrySave(), [sync]);
  const pieces = useMemo(() => readArrangement(state.config), [state.config]);
  const placements = useMemo(() => readGridPlacements(state.config), [state.config]);

  return {
    config: state.config, pieces, loaded: state.phase === 'ready', phase: state.phase, retry, saveFailed: state.saveFailed,
    retrying: state.retrying, retrySave, notStored: state.notStored,
    setPiece, setLighting, placements, setPlacement,
  };
}
