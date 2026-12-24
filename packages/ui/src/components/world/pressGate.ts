// One press of a key does one step (block SW-G-R). The focus of the shop walks by itself from an item to 「确认购买」 and
// on to 「好的」, so a key held down would walk the whole way and round again, buying one after another. The gate lets a
// key do something only when it has just been pressed, with no other such key still down: neither what the keyboard
// repeats (`repeat`) nor what a system sends again without saying so gets through. It is
// the one judgement of this kind: ../heldKeys.ts puts it on the page, for the shop (usePressGate.ts), for every dialog
// and for every button. Pure. The mouse and touch are not its business.

/** Whether a key presses the button it is on. */
export function pressesButtons(key: string): boolean {
  return key === 'Enter' || key === ' ' || key === 'Spacebar';
}

/** What a key that is down is to the page: pressed just now; still the same press; or done with until it comes up. */
export type KeyState = 'new' | 'again' | 'spent';

export interface PressGate<T> {
  /** A key went down on `target`: true when this may do something. */
  down(key: string, repeat: boolean, target: T): boolean;
  /** It came up on `target` (Space presses a button only now): true when the press began there and was let through. */
  up(key: string, target: T): boolean;
  /** What the key is since it last went down (null: not down). A press that finds itself on another target is spent. */
  state(key: string): KeyState | null;
  /** Whatever is down now has done its work (a dialog closed under it): it does nothing anywhere until it comes up. */
  spend(): void;
  /** The page lost the keyboard: what comes up elsewhere is never heard of here. */
  forget(): void;
}

interface Held<T> {
  /** Where it went down. */
  at: T;
  through: boolean;
  state: KeyState;
  /** It may have come up unheard: only a repeat that says so still belongs to that press. */
  lost: boolean;
}

export function createPressGate<T>(): PressGate<T> {
  const held = new Map<string, Held<T>>();
  /** No other key that presses buttons is down. */
  const alone = (key: string) => [...held].every(([other, h]) => other === key || h.lost || !pressesButtons(other));
  return {
    down(key, repeat, target) {
      const was = held.get(key);
      if (!was || (was.lost && !repeat)) {
        const fresh = !repeat && alone(key);
        // A repeat of a press nobody saw began somewhere else.
        held.set(key, { at: target, through: fresh, state: repeat ? 'spent' : 'new', lost: false });
        return fresh;
      }
      was.lost = false;
      if (was.state !== 'spent') was.state = was.at === target ? 'again' : 'spent';
      return false;
    },
    up(key, target) {
      const was = held.get(key);
      held.delete(key);
      return !!was && was.through && !was.lost && was.state !== 'spent' && was.at === target;
    },
    state: (key) => held.get(key)?.state ?? null,
    spend: () => held.forEach((h) => { h.state = 'spent'; }),
    forget: () => held.forEach((h) => { h.lost = true; }),
  };
}
