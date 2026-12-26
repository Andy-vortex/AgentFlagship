// The second click of a double click presses nothing on the cards where a button gives way to another one in the same
// place. 「把意见交给它」 was refused, the form closed, and the second click fell on 「取消」, which cancelled the plan;
// 「写回文件夹」 gives way to its question, a plan that was dealt with to 「看完整方案」, 「重新想一次」 to 「确认方案」.
// The browser itself says which click of a burst it is (`detail`: 2 is the second at the same place, within the time
// that the user's system takes for a double click), also when the button under the pointer has changed meanwhile.
// A key press has detail 0 and is not concerned: its button is gone with the focus, and heldKeys.ts stops one that is held.
import { useRef, type MouseEvent } from 'react';

/** Whether the burst that goes on began on a button: that one may have gone or moved from under the pointer by now. */
let onButton = false;

function onLaterClick(e: MouseEvent): void {
  const button = e.target instanceof Element && !!e.target.closest('button');
  if (e.type === 'mousedown' && e.detail < 2) onButton = button;
  if (e.detail < 2 || !(button || onButton)) return;
  // Not the form of a submit button either; and nothing takes the focus from where the first click brought it.
  e.preventDefault();
  e.stopPropagation();
}

/** For the element around such buttons. */
export const oneClickPerBurst = { onMouseDownCapture: onLaterClick, onClickCapture: onLaterClick };

/**
 * For the element around buttons that agree to what stands beside them: a click counts only when that was the same as the
 * mouse or the finger went down. `showing` names it; `onChanged` tells the user that the click did nothing. A key needs
 * none of this: the button goes off for a moment when `showing` changes, which ends the press (disabledFocus.ts).
 */
export function useSamePress(showing: string, onChanged: () => void) {
  const pressed = useRef<string>();
  return {
    onPointerDownCapture: () => { pressed.current = showing; },
    onClickCapture: (e: MouseEvent) => {
      const was = pressed.current;
      pressed.current = undefined;
      if (!e.detail || was === undefined || was === showing || !(e.target instanceof Element) || !e.target.closest('button')) return;
      e.preventDefault();
      e.stopPropagation();
      onChanged();
    },
  };
}
