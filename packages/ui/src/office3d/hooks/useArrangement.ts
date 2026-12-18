// 「布置办公室」 state: which optional pieces are out, where, and the lamp mode. Stored through the
// existing kernel route /api/office3d/diy-config; items this view did not write are kept untouched.
// Company furniture on the grid (logic/furnitureGrid.ts) is stored the same way until rooms have their own route.
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { DEFAULT_OFFICE3D_DIY_CONFIG, type Office3DDiyConfig, type Office3DLightingMode } from '@agent-office/shared';
import { apiClient } from '../../api/client';
import { normalizeConfig, readArrangement, withLighting, withPiece, type PieceState } from '../logic/furniture.ts';
import { readGridPlacements, withGridPlacement, type GridPlacement } from '../logic/furnitureGrid.ts';

const SAVE_DELAY_MS = 400;

export interface Arrangement {
  config: Office3DDiyConfig;
  pieces: ReadonlyMap<string, PieceState>;
  loaded: boolean;
  saveFailed: boolean;
  setPiece: (pieceId: string, state: PieceState) => void;
  setLighting: (mode: Office3DLightingMode) => void;
  /** Company furniture on the grid, by owned item id. */
  placements: readonly GridPlacement[];
  /** Put a piece at a place, or away (null). `meta` names the stored item (item name and model file). */
  setPlacement: (ownedId: string, placement: GridPlacement | null, meta: { name: string; model: string }) => void;
}

export function useArrangement(): Arrangement {
  const [config, setConfig] = useState<Office3DDiyConfig>(() => ({ ...DEFAULT_OFFICE3D_DIY_CONFIG, items: [] }));
  const [loaded, setLoaded] = useState(false);
  const [saveFailed, setSaveFailed] = useState(false);
  const latest = useRef(config);
  const timer = useRef<number | null>(null);
  const touched = useRef(false);

  useEffect(() => {
    let active = true;
    apiClient.getOffice3DDiyConfig()
      .then(res => {
        // A change made before the first read wins; reading never rewrites what is stored.
        if (!active || touched.current) return;
        const next = normalizeConfig(res?.config);
        latest.current = next;
        setConfig(next);
      })
      .catch(() => { /* kernel not ready yet: keep the default room */ })
      .finally(() => { if (active) setLoaded(true); });
    return () => {
      active = false;
      if (timer.current != null) window.clearTimeout(timer.current);
    };
  }, []);

  const commit = useCallback((next: Office3DDiyConfig) => {
    touched.current = true;
    latest.current = next;
    setConfig(next);
    if (timer.current != null) window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => {
      timer.current = null;
      apiClient.saveOffice3DDiyConfig(latest.current)
        .then(() => setSaveFailed(false))
        .catch(() => setSaveFailed(true));
    }, SAVE_DELAY_MS);
  }, []);

  const setPiece = useCallback((pieceId: string, state: PieceState) => commit(withPiece(latest.current, pieceId, state)), [commit]);
  const setLighting = useCallback((mode: Office3DLightingMode) => commit(withLighting(latest.current, mode)), [commit]);
  const setPlacement = useCallback((ownedId: string, placement: GridPlacement | null, meta: { name: string; model: string }) =>
    commit(withGridPlacement(latest.current, ownedId, placement, meta)), [commit]);
  const pieces = useMemo(() => readArrangement(config), [config]);
  const placements = useMemo(() => readGridPlacements(config), [config]);

  return { config, pieces, loaded, saveFailed, setPiece, setLighting, placements, setPlacement };
}
