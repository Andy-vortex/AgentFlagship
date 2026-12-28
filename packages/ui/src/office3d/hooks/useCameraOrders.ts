// What the 3D office asks of its camera, each with its number (logic/cameraTurns.ts), for scene/CameraRig.tsx to carry out.
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { CameraCommand, CameraMove } from '../logic/cameraControl.ts';
import { cameraTurns, commandAfter, type CameraTurns } from '../logic/cameraTurns.ts';

/** The numbers of what the rig is told by something else than a command. */
export interface CameraOrder {
  turns: CameraTurns;
  /** Of the last change of `resetToken`. */
  reset: number;
  /** Of the last change of who is looked at, and how. */
  focus: number;
}

export interface CameraOrders {
  turns: CameraTurns;
  command: CameraCommand | null;
  resetToken: number;
  /** `turn`: the number it was asked for with, when that was before now. Returns the number. */
  moveCamera: (move: CameraMove, turn?: number) => number;
  /** To the usual view. Returns the number. */
  goHome: () => number;
  resetTurn: number;
  /**
   * Somebody is asked to be looked at, or ('') nobody any more: called where the button is pressed, since the page shows it only
   * later. `who`: what `watching` of useCameraOrder is then. Nothing when that is so already.
   */
  lookAt: (who: string) => void;
  /** For useCameraOrder. */
  watchedRef: { current: string };
}

export function useCameraOrders(): CameraOrders {
  const [turns] = useState(() => cameraTurns());
  const [command, setCommand] = useState<CameraCommand | null>(null);
  const [reset, setReset] = useState({ token: 0, turn: 0 });
  // Not read back from the state: that may still be on its way when the next one is asked for.
  const latest = useRef<CameraCommand | null>(null);
  const moveCamera = useCallback((move: CameraMove, turn = turns.next()) => {
    if (latest.current && latest.current.seq > turn) return turn;
    latest.current = commandAfter(latest.current, turn, move);
    setCommand(latest.current);
    return turn;
  }, [turns]);
  const goHome = useCallback(() => {
    const turn = turns.next();
    setReset(r => ({ token: r.token + 1, turn }));
    return turn;
  }, [turns]);
  const watchedRef = useRef('');
  const lookAt = useCallback((who: string) => {
    if (watchedRef.current !== who) turns.ask(who);
  }, [turns]);
  return { lookAt, watchedRef, turns, command, resetToken: reset.token, resetTurn: reset.turn, moveCamera, goHome };
}

/** `watching` for somebody who tries on or changes clothes; `atDesk`: things that stand at the desk, which nobody comes to the mirror for. */
export const dressingLook = (where: 'wardrobe' | 'try', id: string, atDesk: boolean) => `${where} ${id} ${atDesk ? 'desk' : 'mirror'}`;

/** `watching`: who the camera looks at and how; '': nobody. Somebody `lookAt` was not called for is asked for with the change. */
export function useCameraOrder({ turns, resetTurn: reset, watchedRef }: CameraOrders, watching: string): CameraOrder {
  // Not a state set while drawing: with that, React 18 misses the next change of a store the view reads (useSyncExternalStore).
  const focus = useMemo(() => turns.askedFor(watching), [turns, watching]);
  useEffect(() => {
    watchedRef.current = watching;
    turns.shown(watching);
  }, [turns, watchedRef, watching]);
  return useMemo(() => ({ turns, reset, focus }), [turns, reset, focus]);
}
