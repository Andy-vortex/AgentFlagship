// A button that is disabled gives up the focus at once, on every page. A browser takes it away only when it draws the next
// frame. A button that could be pressed again before that kept the focus, and a new Enter pressed it although what
// stands around it had changed: 「确认方案，立即派发」 while the card asked its folder again (CI runs 51637888254, 51677216588).
// The focus goes to the place the button is in, never to another button: the nearest [data-focus-place] around it, else
// the nearest container with a name, which a screen reader reads out. From a place that was named for it, Tab goes through
// what is in it; from any other, on from the button, as it did before.
// heldKeys.ts does the rest: a key that is down when the focus moves does nothing more until it comes up.
const NAMED = '[data-focus-place], [aria-label], [aria-labelledby], dialog';

let left: { button: HTMLElement; place: HTMLElement } | null = null;

const DISABLED = 'button[disabled], input[disabled], select[disabled], textarea[disabled], fieldset[disabled]';

/** Where the focus goes instead of `button`: never another button. */
export function placeOf(button: HTMLElement): HTMLElement | null {
  // Nothing in a disabled fieldset, nor itself, is a place to be.
  const from = button.closest('fieldset[disabled]') ?? button;
  return button.closest<HTMLElement>('[data-focus-place]') ?? from.parentElement?.closest<HTMLElement>(NAMED) ?? null;
}

/** Gives the focus back to `el` (what opened a dialog that closes); when that is disabled, to its place, not to nowhere. */
export function focusOrPlace(el: HTMLElement | null | undefined): void {
  const to = el?.closest(DISABLED) ? placeOf(el) : el;
  if (!to) return;
  if (to.tabIndex < 0 && !to.hasAttribute('tabindex')) to.setAttribute('tabindex', '-1');
  to.focus({ preventScroll: true });
}

function giveUp(button: HTMLElement): void {
  const place = placeOf(button);
  if (place) {
    focusOrPlace(place);
    left = place.hasAttribute('data-focus-place') ? null : { button, place };
  }
  if (document.activeElement === button) button.blur();
}

/** What was just disabled, whether or not it is enabled again by now: `disabled` was not there before. */
function onDisabled(changes: MutationRecord[]): void {
  const active = document.activeElement;
  if (!(active instanceof HTMLElement) || active.tagName !== 'BUTTON') return;
  if (changes.some(({ oldValue, target }) => oldValue === null && target.contains(active))) giveUp(active);
}

/** Tab goes on from the button that was left: it has the focus for this one event only, and the browser moves on from there. */
function onTab(e: KeyboardEvent): void {
  if (e.key !== 'Tab' || !left) return;
  if (left.button.isConnected && document.activeElement === left.place) left.button.focus({ preventScroll: true });
  left = null;
}

/** Watches the buttons of this page, and the fieldsets they are in. Observers are called before the next event or answer. */
export function followDisabledButtons(): void {
  new MutationObserver(onDisabled).observe(document, { subtree: true, attributes: true, attributeFilter: ['disabled'], attributeOldValue: true });
  // Last of all: a dialog that keeps Tab inside has decided by then.
  window.addEventListener('keydown', (e) => { if (!e.defaultPrevented) onTab(e); });
}
