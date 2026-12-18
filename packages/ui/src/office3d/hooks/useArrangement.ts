// 「布置办公室」 state: which optional pieces are out, where, and the lamp mode. Stored through the
// existing kernel route /api/office3d/diy-config; items this view did not write are kept untouched.
// Company furniture on the grid (logic/furnitureGrid.ts) is stored the same way until rooms have their own route.
// Reading and writing go through logic/arrangementSync.ts: nothing is written before the stored settings have
// been read (the kernel replaces them as a whole), and a change made just before the view closes is still sent.
import { useCallback, useEffect, useMemo, useSyncExternalStore } from 'react';
import type { Office3DDiyConfig, Office3DLightingMode } from '@agent-office/shared';
import { apiClient } from '../../api/client';
import { pieceResult, readArrangement, withLighting, withPiece, type PieceState } from '../logic/furniture.ts';
import { placeGridItem, readGridPlacements, type GridPlacement, type PlaceRefusal } from '../logic/furnitureGrid.ts';
import { createArrangementSync, type ArrangementPhase, type ArrangementSync } from '../logic/arrangementSync.ts';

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

export function useArrangement(): Arrangement {
  const sync = sharedSync();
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
    return { written: sync.commit(c => withPiece(c, pieceId, piece)) };
  }, [sync]);
  const setLighting = useCallback((mode: Office3DLightingMode) => sync.commit(c => withLighting(c, mode)), [sync]);
  const setPlacement = useCallback((ownedId: string, placement: GridPlacement | null, meta: { name: string; model: string }) => {
    if (sync.state().phase !== 'ready') return { written: false };
    // Checked now for the answer on screen; the change itself is replayed onto what is stored when it is
    // saved (another tab may have changed it), so it is a function of the config, not this result.
    const result = placeGridItem(sync.state().config, ownedId, placement, meta);
    if (!result.written) return { written: false, reason: result.reason };
    return { written: sync.commit(c => placeGridItem(c, ownedId, placement, meta).config) };
  }, [sync]);
  const retry = useCallback(() => sync.retry(), [sync]);
  const pieces = useMemo(() => readArrangement(state.config), [state.config]);
  const placements = useMemo(() => readGridPlacements(state.config), [state.config]);

  return {
    config: state.config, pieces, loaded: state.phase === 'ready', phase: state.phase, retry, saveFailed: state.saveFailed,
    setPiece, setLighting, placements, setPlacement,
  };
}
