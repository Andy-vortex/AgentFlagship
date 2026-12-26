// The keys that are down, for the whole page (block DM1). A key held on 「取消」 of a dialog went on repeating after the
// dialog closed and the focus went back, and so pressed what had opened it, 「确认方案，立即派发」 too. What a press may do
// is judged in one place, world/pressGate.ts; here it is put on the page, once, before anything else hears a key:
// - Enter, Space and Escape act only where they were pressed. When the focus moves on under a key that is still down (a
//   dialog, a menu or the browser's own <dialog> opened or closed), or a dialog closes (Dialog.tsx calls
//   spendHeldKeys), the key does nothing at all until it comes up: no button, no line in a text field, no form sent,
//   no further layer closed.
// - A button, a link or a summary is pressed once by a press, however long the key stays down.
// - Enter in a one-line field (an input of any kind, a select) sends its form, or runs what the field does with Enter, once
//   by a press, on every page and however soon it could be sent again: no form has to remember this (block HK1).
// - Everything else a field does with a key that was pressed in it repeats: letters, spaces, Backspace, the arrows. In a
//   field of several lines (a textarea, contenteditable) that is Enter too: a new line. One that sends on a chord calls
//   spendHeldKeys itself when it sends (Composer.tsx).
// - A key the input method is using (isComposing; 229 where the browser says so only that way, as Safari does for the
//   Enter that ends a composition) is no press at all: it neither sends, nor counts, nor stands in the way of the next one.
// - A shortcut of the whole page (appShortcuts.ts, Escape in App.tsx) acts once by a press too, whatever its key: isNewPress.
import { createPressGate, pressesButtons } from './world/pressGate.ts';

const gate = createPressGate<EventTarget | null>();
/** Every key by its place on the keyboard: what it writes changes when Shift is let go under it. */
const places = createPressGate<null>();
const place = (e: KeyboardEvent) => `at ${e.code || e.key.toLowerCase()}`;
let newPress: KeyboardEvent | null = null;
const strict = new Set<() => HTMLElement | null>();

const BUTTONS = 'button, a[href], summary, [role="button"]';

const followed = (key: string) => pressesButtons(key) || key === 'Escape';

function on(target: EventTarget | null, selector: string): boolean {
  return target instanceof Element && !!target.closest(selector);
}

const inStrict = (e: KeyboardEvent) => [...strict].some((container) => container()?.contains(e.target as Node));

/** Inside a container of oneStepPerPress, on what Enter or Space presses there: Enter an item of the list too. */
function strictOn(e: KeyboardEvent): boolean {
  return on(e.target, e.key === 'Enter' ? 'button, a[href], [role="gridcell"]' : 'button') && inStrict(e);
}

/** Enter in a one-line field sends its form. A select too: some browsers send it from there, Chromium 160 on Windows does not. */
const sendsForm = (e: KeyboardEvent) => e.key === 'Enter' && on(e.target, 'input, select');

/** The key belongs to the input method. Also for handlers of Enter of a component's own. */
export const composing = (e: { isComposing: boolean; keyCode: number }): boolean => e.isComposing || e.keyCode === 229;

function stop(e: KeyboardEvent): void {
  e.preventDefault();
  e.stopImmediatePropagation();
}

// Events made by a script (isTrusted false) are no key anybody holds: they come without the key ever going up.
function onDown(e: KeyboardEvent): void {
  if (!e.isTrusted || composing(e)) return;
  if (e.metaKey && !e.repeat) places.forget();
  newPress = places.down(place(e), e.repeat, null) ? e : null;
  if (!followed(e.key)) return;
  // macOS never says that a key came up while ⌘ was down.
  if (e.metaKey && !e.repeat) gate.forget();
  const fresh = gate.down(e.key, e.repeat, e.target);
  const state = gate.state(e.key);
  if (state === 'spent' || (pressesButtons(e.key) && ((state === 'again' && (on(e.target, BUTTONS) || sendsForm(e))) || (!fresh && strictOn(e))))) stop(e);
}

function onUp(e: KeyboardEvent): void {
  if (!e.isTrusted) return;
  places.up(place(e), null);
  if (e.key === 'Meta') forget();
  if (!followed(e.key)) return;
  const spent = gate.state(e.key) === 'spent';
  // Also while a composition is going on: it may have begun before the key of the last press came up.
  const pressed = gate.up(e.key, e.target);
  if (composing(e)) return;
  if (spent || (!pressed && pressesButtons(e.key) && strictOn(e))) stop(e);
}

function forget(): void {
  gate.forget();
  places.forget();
}

let followedIn: Window | null = null;

/** Hears the keys of this window, once. */
function followKeys(): void {
  if (typeof window === 'undefined' || window === followedIn) return;
  followedIn = window;
  window.addEventListener('keydown', onDown, true);
  window.addEventListener('keyup', onUp, true);
  window.addEventListener('blur', forget);
}

// When the page loads, so that a key already down when a dialog first appears is known.
followKeys();

/** A dialog closes, or a chord has sent something: a key that is down now does nothing more until it comes up. Nothing down: nothing happens. */
export function spendHeldKeys(): void {
  gate.spend();
}

/** This keydown began the press: false for every repeat, also one that does not say so. For shortcuts heard on the whole page. */
export function isNewPress(e: KeyboardEvent): boolean {
  return e.isTrusted ? e === newPress : !e.repeat;
}

/** Inside `container`, no button does anything either while another Enter or Space is down, and a held Enter opens an item of a list once. Returns how to end it. */
export function oneStepPerPress(container: () => HTMLElement | null): () => void {
  followKeys();
  strict.add(container);
  return () => { strict.delete(container); };
}
