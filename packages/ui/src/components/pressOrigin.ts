// A press agrees to something only when the hand went to that button. Buttons come and go under a pointer that rests: a
// set of commands is refused, revoked or read again, the list moves, a message appears above it. Whoever then presses once
// more, soon or late, means what was there before. The browser does not tell: its count of clicks (oneClick.ts) starts
// anew after half a second or a few pixels. So the place of the last press is kept until the pointer has been away from
// it, and there a button that agrees takes a press only if that last press was on it already.
// A key needs none of this: where the focus goes when a button is gone is decided in disabledFocus.ts.
import type { MouseEvent } from 'react';

/** How far away the pointer must have been, in CSS pixels: about the height of a button, more than a hand trembles. */
export const AWAY = 24;

/** Put on a button that agrees, with a name for what it agrees to. */
const NAME = 'data-agrees-to';

/** `on`: the name of the button that every press at this place was on; null when one was on anything else. */
let last: { x: number; y: number; on: string | null } | null = null;

const near = (e: { clientX: number; clientY: number }) => !!last && Math.hypot(e.clientX - last.x, e.clientY - last.y) <= AWAY;

function onDown(e: PointerEvent): void {
  const on = e.target instanceof Element ? e.target.closest(`[${NAME}]`)?.getAttribute(NAME) ?? null : null;
  if (last && near(e)) last.on = last.on === on ? on : null;
  else last = { x: e.clientX, y: e.clientY, on };
}

/** A press that was drawn to somewhere else (a selection of text) leaves the pointer there. */
function onUp(e: PointerEvent): void {
  if (!near(e)) last = { x: e.clientX, y: e.clientY, on: null };
}

function onMove(e: PointerEvent): void {
  if (e.buttons === 0 && !near(e)) last = null;
}

/** Watches the presses of this page from the start, so that the one that opened a panel is known in it. */
export function followPresses(): void {
  window.addEventListener('pointerdown', onDown, true);
  window.addEventListener('pointerup', onUp, true);
  window.addEventListener('pointermove', onMove, true);
}

/** For a button that agrees to `name`: `agree` runs only on a press that was meant for it, `notMeant` on any other. */
export function agreesTo(name: string, agree: () => void, notMeant: () => void) {
  return {
    [NAME]: name,
    // `detail` is 0 for a key and for assistive technology, which press what has the focus.
    onClick: (e: MouseEvent) => (e.detail === 0 || last?.on === name ? agree : notMeant)(),
  };
}
