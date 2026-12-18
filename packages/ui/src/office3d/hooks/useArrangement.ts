// 「布置办公室」 state: which optional pieces are out, where, and the lamp mode. Stored through the
// existing kernel route /api/office3d/diy-config; items this view did not write are kept untouched.
// Company furniture on the grid (logic/furnitureGrid.ts) is stored the same way until rooms have their own route.
// Reading and writing go through logic/arrangementSync.ts: nothing is written before the stored settings have
// been read (the kernel replaces them as a whole), and a change made just before the view closes is still sent.
import { useCallback, useEffect, useMemo, useState, useSyncExternalStore } from 'react';
import type { Office3DDiyConfig, Office3DLightingMode } from '@agent-office/shared';
import { apiClient } from '../../api/client';
import { readArrangement, withLighting, withPiece, type PieceState } from '../logic/furniture.ts';
import { placeGridItem, readGridPlacements, type GridPlacement, type PlaceRefusal } from '../logic/furnitureGrid.ts';
import { createArrangementSync, type ArrangementPhase } from '../logic/arrangementSync.ts';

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
  /** False when the change was refused (settings not read yet). */
  setPiece: (pieceId: string, state: PieceState) => boolean;
  setLighting: (mode: Office3DLightingMode) => boolean;
  /** Company furniture on the grid, by owned item id. */
  placements: readonly GridPlacement[];
  /**
   * Put a piece at a place, or away (null). `meta` names the stored item (item name and model file).
   * written: false when nothing was stored (settings not read yet, or no room: see reason).
   */
  setPlacement: (ownedId: string, placement: GridPlacement | null, meta: { name: string; model: string }) => { written: boolean; reason?: PlaceRefusal };
}

export function useArrangement(): Arrangement {
  const [sync] = useState(() => createArrangementSync({
    load: () => apiClient.getOffice3DDiyConfig(),
    save: (config) => apiClient.saveOffice3DDiyConfig(config),
  }, { delayMs: SAVE_DELAY_MS }));
  useEffect(() => {
    sync.start();
    // Going away: a change still waiting for its delay is sent now (dispose flushes), not dropped.
    return () => sync.dispose();
  }, [sync]);
  const state = useSyncExternalStore(sync.subscribe, sync.state, sync.state);

  const setPiece = useCallback((pieceId: string, piece: PieceState) => sync.commit(c => withPiece(c, pieceId, piece)), [sync]);
  const setLighting = useCallback((mode: Office3DLightingMode) => sync.commit(c => withLighting(c, mode)), [sync]);
  const setPlacement = useCallback((ownedId: string, placement: GridPlacement | null, meta: { name: string; model: string }) => {
    if (sync.state().phase !== 'ready') return { written: false };
    const result = placeGridItem(sync.state().config, ownedId, placement, meta);
    if (!result.written) return { written: false, reason: result.reason };
    return { written: sync.commit(() => result.config) };
  }, [sync]);
  const retry = useCallback(() => sync.retry(), [sync]);
  const pieces = useMemo(() => readArrangement(state.config), [state.config]);
  const placements = useMemo(() => readGridPlacements(state.config), [state.config]);

  return {
    config: state.config, pieces, loaded: state.phase === 'ready', phase: state.phase, retry, saveFailed: state.saveFailed,
    setPiece, setLighting, placements, setPlacement,
  };
}
