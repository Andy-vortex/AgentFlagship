// A button that is disabled gives up the focus at once, on every page. A browser takes it away only when it draws the next
// frame. A button that could be pressed again before that kept the focus, and a new Enter pressed it although what
// stands around it had changed: 「确认方案，立即派发」 while the card asked its folder again (CI runs 51637888254, 51677216588).
// The focus goes to the place the button is in, never to another button: the nearest [data-focus-place] around it, else
// the nearest container with a name, which a screen reader reads out. From a place that was named for it, Tab goes through
// what is in it; from any other, on from where the button is, whether or not it is enabled again by then. In a modal dialog
// the dialog decides (Dialog.tsx, useDialogFocus.ts): there Tab goes from the place to its first control, Shift+Tab to its last.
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
  if (to.tabIndex < 0 && !to.hasAttribute('tabindex')) {
    to.setAttribute('tabindex', '-1');
    // It may be as large as a page of the settings: index.css draws it another way than a control.
    to.setAttribute('data-focus-landed', '');
  }
  to.focus({ preventScroll: true });
}

/** For a button that goes away with its press: its place has the focus before that, so that it is not at the top of the page. */
export function leaveForPlace(button: HTMLElement): void {
  if (document.activeElement === button) focusOrPlace(placeOf(button));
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

/** Focusable for one event, right before `button`, which cannot have the focus itself while it is off. */
function standIn(button: HTMLElement): HTMLElement {
  const mark = document.createElement('span');
  mark.setAttribute('tabindex', '-1');
  mark.style.position = 'fixed';
  mark.addEventListener('blur', () => mark.remove(), { once: true });
  button.parentNode?.insertBefore(mark, button);
  return mark;
}

/** Tab goes on from the button that was left: that place has the focus for this one event only, and the browser moves on from there. */
function onTab(e: KeyboardEvent): void {
  if (e.key !== 'Tab' || !left) return;
  const { button, place } = left;
  if (button.isConnected && document.activeElement === place) (button.closest(DISABLED) ? standIn(button) : button).focus({ preventScroll: true });
  left = null;
}

/** Watches the buttons of this page, and the fieldsets they are in. Observers are called before the next event or answer. */
export function followDisabledButtons(): void {
  new MutationObserver(onDisabled).observe(document, { subtree: true, attributes: true, attributeFilter: ['disabled'], attributeOldValue: true });
  // Last of all: a dialog that keeps Tab inside has decided by then.
  window.addEventListener('keydown', (e) => { if (!e.defaultPrevented) onTab(e); });
}
