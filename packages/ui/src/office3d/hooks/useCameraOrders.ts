// What the 3D office asks of its camera, each with its number (logic/cameraTurns.ts), for scene/CameraRig.tsx to carry out.
import { useCallback, useMemo, useRef, useState } from 'react';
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
  return { turns, command, resetToken: reset.token, resetTurn: reset.turn, moveCamera, goHome };
}

/** `watching`: who the camera looks at and how; '': nobody. Another one is asked for with the change. */
export function useCameraOrder({ turns, resetTurn: reset }: CameraOrders, watching: string): CameraOrder {
  const [focus, setFocus] = useState({ watching: '', turn: 0 });
  if (focus.watching !== watching) setFocus({ watching, turn: turns.next() });
  return useMemo(() => ({ turns, reset, focus: focus.turn }), [turns, reset, focus.turn]);
}
