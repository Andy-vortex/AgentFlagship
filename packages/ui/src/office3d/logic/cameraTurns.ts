// Who has the camera: whoever asked for it last. Everything that sends the camera somewhere (a zone, a key, the usual view, a card,
// the shop, the hand on the picture) takes a number at the moment it is asked for. The page may hand two of them on in another
// order than that, or both at once, on a slow machine above all; scene/CameraRig.tsx goes by the numbers, and one that comes after
// a later one was carried out is not carried out any more.
import type { CameraCommand, CameraMove } from './cameraControl.ts';

export interface CameraTurns {
  /** The number for something asked for now. */
  next: () => number;
  /** Takes the number for looking at somebody ('': nobody any more). It is kept for them: the page looks at them only later. */
  ask: (who: string) => void;
  /** The number kept for them; a new one when nobody asked. */
  askedFor: (who: string) => number;
  /** The page looks at them now: what was kept for them, and before that, is over. */
  shown: (who: string) => void;
  /** Where the hand stands that takes hold of the picture now: after all that was asked for, before all that will be. */
  hand: () => number;
  /** Nothing has been asked for since `turn`, and the hand has not moved the camera since. */
  isLast: (turn: number) => boolean;
  /** `turn` has been carried out, or the hand that took hold there has moved the camera: nothing from before that counts any more. */
  carriedOut: (turn: number) => void;
  /** The last one that was; whoever comes with less is late. */
  readonly done: number;
}

/** `from`: the numbers up to this one are over. */
export function cameraTurns(from = 0): CameraTurns {
  let last = from;
  let done = from;
  const asks = new Map<string, number>();
  return {
    next: () => ++last,
    ask: who => { asks.set(who, ++last); },
    askedFor: who => asks.get(who) ?? ++last,
    shown: who => {
      const turn = asks.get(who) ?? 0;
      for (const [other, asked] of asks) if (asked <= turn) asks.delete(other);
    },
    hand: () => last + 0.5,
    isLast: turn => turn === last && done <= turn,
    carriedOut: turn => {
      done = Math.max(done, turn);
      last = Math.max(last, Math.floor(turn));
    },
    get done() { return done; },
  };
}

/** So many commands are kept for the one after them. */
const KEPT = 8;

/** Goes on from where the camera is or is going: what was asked for before it has to be carried out first. */
const goesOn = (move: CameraMove) => move.kind !== 'zone' || move.follows !== undefined;

/** The command for `move`, with those before it that it goes on from: the page may hand on only the last of several. */
export function commandAfter(before: CameraCommand | null, seq: number, move: CameraMove): CameraCommand {
  if (!before || !goesOn(move)) return { seq, move };
  return { seq, move, behind: [...(before.behind ?? []), { seq: before.seq, move: before.move }].slice(-KEPT) };
}
