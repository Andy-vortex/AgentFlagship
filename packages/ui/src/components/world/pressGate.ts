// One press of a key does one step (block SW-G-R). The focus of the shop walks by itself from an item to 「确认购买」 and
// on to 「好的」, so a key held down would walk the whole way and round again, buying one after another. The gate lets a
// key do something only when it has just been pressed, with no other such key still down: neither what the keyboard
// repeats (`repeat`) nor what a system sends again without saying so gets through. Pure; usePressGate.ts puts it on
// the page. The mouse and touch are not its business.

/** Whether a key presses the button it is on. */
export function pressesButtons(key: string): boolean {
  return key === 'Enter' || key === ' ' || key === 'Spacebar';
}

export interface PressGate<T> {
  /** A key went down on `target`: true when this may do something. */
  down(key: string, repeat: boolean, target: T): boolean;
  /** It came up on `target` (Space presses a button only now): true when the press began there and was let through. */
  up(key: string, target: T): boolean;
  /** The page lost the keyboard: what comes up elsewhere is never heard of here. */
  forget(): void;
}

export function createPressGate<T>(): PressGate<T> {
  /** Keys that are down, with where a press that was let through began (null: it was not). */
  const held = new Map<string, T | null>();
  return {
    down(key, repeat, target) {
      const fresh = !repeat && held.size === 0;
      if (!held.has(key)) held.set(key, fresh ? target : null);
      return fresh;
    },
    up(key, target) {
      const from = held.get(key);
      held.delete(key);
      return from !== undefined && from !== null && from === target;
    },
    forget: () => held.clear(),
  };
}
