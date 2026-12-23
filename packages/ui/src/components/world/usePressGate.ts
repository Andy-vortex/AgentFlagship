import { useEffect, type RefObject } from 'react';
import { createPressGate, pressesButtons } from './pressGate.ts';

/** What Enter or Space presses: a button or a link; Enter an item of the list too. Fields keep all their keys. */
function pressed(target: EventTarget | null, key: string): boolean {
  return target instanceof Element && !!target.closest(key === 'Enter' ? 'button, a[href], [role="gridcell"]' : 'button');
}

/**
 * Inside `container` every Enter and every Space does one step at most (pressGate.ts). Keys are followed on the whole
 * page, so one already down when the focus comes in counts as down.
 */
export function usePressGate(container: RefObject<HTMLElement | null>): void {
  useEffect(() => {
    const gate = createPressGate<EventTarget | null>();
    const stop = (e: KeyboardEvent) => {
      if (!container.current?.contains(e.target as Node | null) || !pressed(e.target, e.key)) return;
      e.preventDefault();
      e.stopPropagation();
    };
    const onDown = (e: KeyboardEvent) => {
      if (!e.isComposing && pressesButtons(e.key) && !gate.down(e.key, e.repeat, e.target)) stop(e);
    };
    const onUp = (e: KeyboardEvent) => {
      if (!e.isComposing && pressesButtons(e.key) && !gate.up(e.key, e.target)) stop(e);
    };
    window.addEventListener('keydown', onDown, true);
    window.addEventListener('keyup', onUp, true);
    window.addEventListener('blur', gate.forget);
    return () => {
      window.removeEventListener('keydown', onDown, true);
      window.removeEventListener('keyup', onUp, true);
      window.removeEventListener('blur', gate.forget);
    };
  }, [container]);
}
