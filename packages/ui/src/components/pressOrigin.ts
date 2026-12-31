// A press agrees to something only when the user saw it there and went to it. Buttons come and go under a pointer that
// rests or is on its way: a set of commands is refused, revoked or read again, the list moves, the page scrolls. Whoever
// presses then means what was there before (CMD-UI-R2: a list came back and 6 ms later 「允许执行」 of another set took the
// press). The browser does not tell, so this file watches every button that agrees, in every frame, and hears every press:
// - It has been to be seen for SEEN: what its place shows (its text), what it stands for (its name) and where it stands
//   have been the same since a frame that was drawn. Read again, moved, scrolled, a window of another size, covered and
//   free again: the time starts anew. That it was off for a moment does not count: what the user saw stayed.
// - The mouse went to it: when it last moved by itself, it pointed at this button. (A pen and a finger do not hover.)
// - The last press at this place was on this button too, or it stood here already at that press, or the pointer has been
//   away since (AWAY): a hand that rests, and trembles, means what it pressed before. Once a hand has pressed two things
//   at one place, no further press there makes it a new one: only going away does.
// - The window has been in front for SEEN. While it was behind another one nobody saw it, and the click that closed the other
//   one may be the first of two: what was seen is seen anew, the hand has to come anew, and a key or a button that was down
//   when the window went presses nothing. Where no event tells of it, the page is asked whether it has the focus.
// - What it agrees to can be read (readFirst, for a button that is not itself the text): some of the text is in sight at
//   the press, and its beginning, about three lines, has been in sight for SEEN at a stretch since the text is this one and
//   the window in front. So a long text may be scrolled through; its middle is not asked for.
// - The focus went to it by a key that moves the focus (Tab, the arrows), for a press of Enter or Space.
//   From the place a press that was not taken left it on, one Tab goes back to the button.
// - Between the press and the release none of this changed, and the release was on the button.
// - Assistive technology that presses it without a key (a click with `detail` 0 and no key down) needs only that what it
//   stands for and its text have been the same for SEEN: it reads them out wherever the page is scrolled to.
// A press that is not taken leaves the focus on the place the button is in (disabledFocus.ts), so that the next key does
// nothing, and the caller says why. Nothing here stops a key: which presses of a key count is heldKeys.ts, and it goes
// first. This file only has to hear the keys before heldKeys.ts takes them away, so main.tsx loads it before all else.
//
// To use it elsewhere: Never without secondPress.ts when anything agreed to may not have been seen in full (press-together.test.ts).
// Spread agreesTo(...) on the button (or the label of a checkbox), put `data-focus-place` on what it is
// about (the card, the row: its text is what the user agrees to), `...readFirst` on the button and `data-agreed-text` on the
// text when that can be out of sight, and show whyNot(...) there, below the button, in a place that is kept free for it
// (longestWhyNot): words that come or go must not move another button. While it is pressed it may shrink or grow around its
// middle (index.css), but not move: then it would take no press.
// What this cannot see: a layer over the button that lets the pointer through (`pointer-events: none`). The browser names
// what is under it, so the button counts as in sight. Never lay such a layer over a button that agrees unless one can see
// through it.
//
// Never put this guard on a brake — stopping, pausing, or cancelling work that is already running. A brake must take effect
// on the press: a stray stop can be run again, whereas a brake that will not press lets work keep spending and changing files.
import { useSyncExternalStore, type MouseEvent as ReactMouseEvent } from 'react';
import { focusOrPlace, placeOf } from './disabledFocus.ts';
import { pressesButtons } from './world/pressGate.ts';

/** How far away the pointer must have been, in CSS pixels: about the height of a button, more than a hand trembles. */
export const AWAY = 24;

/**
 * How long, in ms, before a press counts. A press that was on its way to something else comes within the time to react to
 * a change, a quarter of a second, and the time to stop the hand; the second of two quick clicks within half a second,
 * what systems take for a double click. Browsers guard their own questions with the same half second.
 */
export const SEEN = 500;

/** Put on a button that agrees, with a name for what it agrees to. */
const NAME = 'data-agrees-to';
/** Put on such a button whose text must be read first, and on that text. */
const READ = 'data-agrees-read', TEXT = 'data-agreed-text';
/** Put on what counts how much of the text was seen: it changes as one scrolls, and says nothing of what is agreed to. */
const COUNT = 'data-seen-count';
/** In CSS pixels: how far inside its edges a text is looked at, and how far down its beginning goes. */
const EDGE = 12, BEGINNING = 48;

/** Why a press was not taken. The last two are about a press that only asked (secondPress.ts). */
export type NotMeant = 'elsewhere' | 'came-under' | 'not-seen-moving' | 'just-changed' | 'just-changed-key' | 'focus' | 'away' | 'away-key' | 'unread' | 'not-all-seen' | 'changed';

/** What there is to see of a button, from when on; another object as soon as any of it changes. `told`: since when it says the same, in sight or not. */
interface Sight {
  name: string; text: string; at: number[]; open: boolean; frames: number; since: number | null; told: number | null;
  /** The text to be read first, whether any of it is in sight, since when its beginning is, and whether that has been for SEEN. */
  words: string; shown: boolean; begun: number | null; read: boolean;
}

const watched = new Map<HTMLElement, Sight>();
/** Where the mouse was when it last moved by itself, on the screen, and the button it pointed at. `moved`: false while only one place of it is known. */
let hand: { x: number; y: number; on: string | null; moved: boolean } | null = null;
/** Since when the window is in front; null: it is not. */
let front: number | null = null;
/**
 * The last press, until the pointer has been away. `on`: the button that every press at this place was on; null when one
 * was on anything else. `at`: the last time before a press there was on something else than the ones before it.
 */
let last: { x: number; y: number; at: number; on: string | null } | null = null;
/** When the last press anywhere on the page was made, on the clock of performance.now(). */
let lastPress = -Infinity;
/** A click with detail 0 and no key down (assistive technology), heard in capture before React. */
let bareClick: { event: Event; at: number | null; waited: boolean } | null = null;
let press: { el: HTMLElement; sight: Sight | undefined; why: NotMeant | null; waited: boolean } | null = null;
/** `gone`: the window went while it was down, so that nobody may hear it come up; `heard`: the last time it was. */
let key: { key: string; down: boolean; el: HTMLElement | null; sight?: Sight; why: NotMeant | null; gone?: boolean; heard: number; waited: boolean } | null = null;
/** What the focus is on, and what that stood for when the user moved it there; null: it came another way. */
let focus: { el: HTMLElement; name: string | null } | null = null;
let movesFocus = false;
let frame = 0;
const coolingListeners = new Map<string, Set<() => void>>();
const coolingState = new Map<string, boolean>();

function computeCooling(name: string, now = performance.now()): boolean {
  if (!name) return false;
  if (!longEnough(front, now)) return true;
  if (!longEnough(lastPress, now)) return true;
  for (const [el, sight] of watched) {
    if (el.isConnected && sight.name === name) return !hasBeenSeen(sight, now);
  }
  return true;
}

function notifyCooling(): void {
  if (!coolingListeners.size) return;
  const now = performance.now();
  for (const [name, listeners] of coolingListeners) {
    const next = computeCooling(name, now);
    if (coolingState.get(name) !== next) {
      coolingState.set(name, next);
      for (const fn of [...listeners]) fn();
    }
  }
}

/** Whether the guarded button `name` is currently within the SEEN cooldown (for aria-disabled and non-color visual cues; never used as the guard itself). */
export function useGuardCooling(name: string): boolean {
  return useSyncExternalStore(
    (onStoreChange) => {
      if (!name) return () => {};
      let set = coolingListeners.get(name);
      if (!set) { set = new Set(); coolingListeners.set(name, set); }
      set.add(onStoreChange);
      coolingState.set(name, computeCooling(name));
      return () => {
        set?.delete(onStoreChange);
        if (set && set.size === 0) { coolingListeners.delete(name); coolingState.delete(name); }
      };
    },
    () => (name ? (coolingState.get(name) ?? computeCooling(name)) : false),
    () => Boolean(name),
  );
}

const agreeing = (target: EventTarget | null) => (target instanceof Element ? target.closest<HTMLElement>(`[${NAME}]`) : null);
const nameOf = (el: HTMLElement | null) => el?.getAttribute(NAME) ?? null;

/** Whether the button can be seen at one of three points: not scrolled out, not under anything. One that is off lets the pointer through. */
function isOpen(el: HTMLElement, box: DOMRect): boolean {
  const place = placeOf(el);
  return [box.left + 3, box.left + box.width / 2, box.right - 3].some((x) => {
    const hit = document.elementFromPoint(x, box.top + box.height / 2);
    return !!hit && (el.contains(hit) || (hit.contains(el) && !!place?.contains(hit)));
  });
}

/** What the place of the button says, without what only counts. */
const wordsIn = (el: HTMLElement) =>
  [...el.querySelectorAll(`[${COUNT}]`)].reduce((text, count) => text.replace(count.textContent ?? '', ''), el.textContent ?? '');

/** The text that is to be read before the button counts, null: it is not there. */
const textFor = (el: HTMLElement) => placeOf(el)?.querySelector<HTMLElement>(`[${TEXT}]`) ?? null;

/** Whether the beginning of the text, or any of it, can be seen: at its left, middle and right, not scrolled out, not under anything. */
function textInSight(text: HTMLElement | null): { beginning: boolean; any: boolean } {
  if (!text) return { beginning: false, any: false };
  const box = text.getBoundingClientRect();
  const row = (y: number) => [box.left + EDGE, box.left + box.width / 2, box.right - EDGE].map((x) => {
    const hit = document.elementFromPoint(x, y);
    return !!hit && text.contains(hit);
  });
  const first = row(box.top + EDGE), third = row(Math.min(box.top + BEGINNING, box.bottom - EDGE)), end = row(box.bottom - EDGE);
  // The button is below the text: what is in sight of a long one is its end.
  return { beginning: [...first, ...third].every(Boolean), any: [...first, ...end].some(Boolean) };
}

/** Notes what every button shows and where it is. In a frame that is drawn now, what has been drawn before can be seen. */
function look(drawing = false): void {
  for (const [el, was] of watched) {
    const name = nameOf(el);
    if (!el.isConnected || name === null) { watched.delete(el); continue; }
    const place = placeOf(el), box = el.getBoundingClientRect(), around = place?.getBoundingClientRect() ?? box;
    // Its middle and its size without a transform: index.css draws every button a little smaller while it is pressed.
    const at = [box.left + box.width / 2, box.top + box.height / 2, el.offsetWidth, el.offsetHeight, around.left, around.top];
    const text = wordsIn(place ?? el), open = isOpen(el, box);
    const readsFirst = el.hasAttribute(READ), toRead = readsFirst ? textFor(el) : null, words = toRead?.textContent ?? '';
    const { beginning, any: shown } = readsFirst ? textInSight(toRead) : { beginning: true, any: true };
    let sight = was;
    // `text` has the words in it. Measured from where it was first seen, so that something that creeps is not at rest.
    if (was.name !== name || was.text !== text || was.open !== open || was.shown !== shown || was.at.length !== at.length || at.some((n, i) => Math.abs(n - was.at[i]) > 1)) {
      const same = was.name === name && was.words === words;
      sight = {
        name, text, at, open, frames: 0, since: null, told: was.name === name && was.text === text ? was.told : null,
        words, shown, begun: same ? was.begun : null, read: same && was.read,
      };
      watched.set(el, sight);
    }
    if (drawing) {
      sight.begun = beginning ? sight.begun ?? performance.now() : null;
      sight.read ||= longEnough(sight.begun);
    }
    if (!drawing || sight.since !== null || ++sight.frames < 2) continue;
    sight.told ??= performance.now();
    if (open) sight.since = performance.now();
  }
}

const inFront = () => document.hasFocus() && document.visibilityState !== 'hidden';

/** What is in sight has to be seen anew: the window is another one, or was away. */
function startAnew(): void {
  for (const [el, was] of watched) watched.set(el, { ...was, frames: 0, since: null, told: null, begun: null });
  notifyCooling();
}

/** The window is in front again. Where the hand was before says nothing: it did something else meanwhile. */
function comeBack(): void {
  hand = null;
  front = performance.now();
  startAnew();
}

/** Some ways to the front and back tell of no event. */
function checkFront(): void {
  if (!inFront()) front = null;
  else if (front === null) comeBack();
}

/** Since when the window is in front, null: it is not. */
export function frontSince(): number | null {
  checkFront();
  return front;
}

function everyFrame(): void {
  checkFront();
  look(front !== null);
  notifyCooling();
  frame = watched.size ? requestAnimationFrame(everyFrame) : 0;
}

function watch(el: HTMLElement | null): void {
  if (!el || watched.has(el)) return;
  watched.set(el, { name: '', text: '', at: [], open: false, frames: 0, since: null, told: null, words: '', shown: false, begun: null, read: false });
  if (!frame) frame = requestAnimationFrame(everyFrame);
  notifyCooling();
}

/** When `e` was made, on the clock of performance.now(); null when it does not say, or says something impossible. */
function madeAt(e: { timeStamp?: number }, now = performance.now()): number | null {
  const t = e.timeStamp;
  return typeof t === 'number' && Number.isFinite(t) && t > 0 && t <= now + 5 ? t : null;
}

/** Notes any press anywhere on the page and answers whether it came at least SEEN after the last one. */
function notePress(at: number | null, now: number): boolean {
  const waited = at !== null && at - lastPress >= SEEN;
  const stamp = at ?? now;
  if (stamp > lastPress) lastPress = stamp;
  notifyCooling();
  return waited;
}

const longEnough = (since: number | null | undefined, at: number | null = performance.now()) =>
  typeof since === 'number' && at !== null && at - since >= SEEN;
const hasBeenSeen = (sight: Sight | undefined, at: number | null = performance.now()) => longEnough(sight?.since, at);
const canBeRead = (sight: Sight | undefined, at: number | null = performance.now()) =>
  !!sight?.shown && (sight.read || longEnough(sight.begun, at));

const near = (e: { clientX: number; clientY: number }) => !!last && Math.hypot(e.clientX - last.x, e.clientY - last.y) <= AWAY;

function within(el: HTMLElement, e: PointerEvent): boolean {
  // A finger is as large as the browser says, and the browser takes it for the button it touches with any part.
  const box = el.getBoundingClientRect(), x = (e.width || 1) / 2, y = (e.height || 1) / 2;
  return e.clientX >= box.left - x && e.clientX <= box.right + x && e.clientY >= box.top - y && e.clientY <= box.bottom + y;
}

/** The button the pointer is at, also one that is off at the moment. */
function pointedAt(e: PointerEvent): string | null {
  const el = agreeing(e.target);
  if (el) return nameOf(el);
  const off = [...watched.keys()].find((b) => e.target instanceof Node && placeOf(b)?.contains(e.target) && within(b, e));
  return off ? nameOf(off) : null;
}

/** The button whose press was not taken, and what it stood for: Tab goes back to it. */
let left: { el: HTMLElement; name: string | null } | null = null;

/** The focus goes from the button, or from any other one, to the place that `el` is in. */
function leave(el: HTMLElement): void {
  const active = document.activeElement;
  if (!el.contains(active) && !active?.closest('button')) return;
  focusOrPlace(placeOf(el));
  left = { el, name: nameOf(el) };
}

/**
 * The words say to go there by Tab. In a dialog Tab would go from the place to the first control of the dialog, up to
 * twenty away. That the button has the focus allows nothing: the next press is judged as any other.
 */
function goBack(e: KeyboardEvent): void {
  const to = left;
  left = null;
  if (!to || e.shiftKey || e.ctrlKey || e.altKey || e.metaKey || nameOf(to.el) !== to.name || !to.el.isConnected) return;
  // Of a label, what has the focus is the box in it.
  const at = to.el.localName === 'label' ? to.el.querySelector('input') : to.el;
  if (!at || at.hasAttribute('disabled') || document.activeElement !== placeOf(to.el)) return;
  e.preventDefault();
  e.stopImmediatePropagation();
  at.focus();
}

function onMove(e: PointerEvent): void {
  if (e.pointerType !== 'touch' && e.pointerType !== 'pen') {
    checkFront();
    // A browser also tells of a move when the page moved under a mouse that rests. Of the first one nobody can say.
    if (!hand || e.screenX !== hand.x || e.screenY !== hand.y) hand = { x: e.screenX, y: e.screenY, on: hand && pointedAt(e), moved: !!hand };
  }
  if (e.buttons === 0 && !near(e)) last = null;
}

function onDown(e: PointerEvent): void {
  const el = agreeing(e.target), on = nameOf(el);
  checkFront();
  look();
  const sight = el ? watched.get(el) : undefined, now = performance.now(), at = madeAt(e, now);
  const waited = notePress(at, now);
  const hovers = e.pointerType !== 'touch' && e.pointerType !== 'pen';
  const before = near(e) && last!.on !== on && !(sight && sight.since !== null && last!.at >= sight.since);
  const why = (): NotMeant | null => {
    if (!longEnough(front, at)) return 'away';
    if (before) return 'elsewhere';
    if (hovers && hand?.on !== on) return hand?.moved ? 'came-under' : 'not-seen-moving';
    if (!hasBeenSeen(sight, at)) return 'just-changed';
    return canBeRead(sight, at) ? null : 'unread';
  };
  press = el && { el, sight, why: why(), waited };
  // One place of the mouse is known now: the next move is one.
  if (hovers) hand ??= { x: e.screenX, y: e.screenY, on: null, moved: false };
  if (!last || !near(e)) last = { x: e.clientX, y: e.clientY, at: now, on };
  else if (last.on !== on) last.on = null;
  else if (on !== null) last.at = now;
}

/** A press that was drawn to somewhere else (a selection of text) leaves the pointer there. */
function onUp(e: PointerEvent): void {
  const on = press && within(press.el, e) ? nameOf(press.el) : null;
  if (!near(e)) last = { x: e.clientX, y: e.clientY, at: performance.now(), on };
  if (press && !on) { leave(press.el); press = null; }
}

function onCancel(): void {
  if (press) leave(press.el);
  press = null;
}

const movesTheFocus = (e: KeyboardEvent) => e.key === 'Tab' || e.key.startsWith('Arrow');

function onKeyDown(e: KeyboardEvent): void {
  if (!e.isTrusted) return;
  if (movesTheFocus(e)) movesFocus = true;
  if (e.key === 'Tab') goBack(e);
  if (!pressesButtons(e.key)) return;
  const now = performance.now(), at = madeAt(e, now);
  const el = agreeing(e.target);
  // One that was down when the window went may have come up elsewhere: only the browser's own word makes it a repeat.
  if (e.repeat || (key?.down && !key.gone && key.key === e.key)) {
    notePress(at, now);
    // A key that was pressed elsewhere is still down: heldKeys.ts lets it do nothing here, and the next one should not either.
    if (el && key?.el !== el) leave(el);
    key ??= { key: e.key, down: true, el: null, why: null, heard: 0, waited: false };
    key.heard = now;
    return;
  }
  const waited = notePress(at, now);
  checkFront();
  look();
  const sight = el ? watched.get(el) : undefined;
  const why = (): NotMeant | null => {
    if (!longEnough(front, at)) return 'away-key';
    if (!el || focus?.el !== el || focus.name !== nameOf(el)) return 'focus';
    if (!hasBeenSeen(sight, at)) return 'just-changed-key';
    return canBeRead(sight, at) ? null : 'unread';
  };
  key = { key: e.key, down: true, el, sight, why: why(), heard: now, waited };
}

function onKeyUp(e: KeyboardEvent): void {
  if (!e.isTrusted) return;
  if (movesTheFocus(e)) movesFocus = false;
  const up = key;
  // Space presses the button right after this.
  if (up?.key !== e.key) return;
  up.down = false;
  if (up.el === null || e.key !== ' ') { key = null; return; }
  setTimeout(() => { if (key === up) key = null; });
}

function onFocus(e: FocusEvent): void {
  const el = agreeing(e.target);
  // The window came back to the front: the focus is where the user left it.
  if (el && focus?.el === el) return;
  focus = el && { el, name: movesFocus ? nameOf(el) : null };
}

function onFocusGone(): void {
  if (document.hasFocus()) focus = null;
}

function onClick(e: MouseEvent): void {
  bareClick = null;
  if (e.detail > 0) return;
  // A key that nobody heard come up elsewhere must not stand in the way of a screen reader for ever.
  if (key?.gone && key.down && longEnough(key.heard)) key = null;
  if (key) return;
  const now = performance.now(), at = madeAt(e, now);
  bareClick = { event: e, at, waited: notePress(at, now) };
}

/** Whatever was down when the window went presses nothing, also when it is let go here later. */
function onWindowGone(): void {
  front = null;
  movesFocus = false;
  if (press) press.why = 'away';
  if (key) Object.assign(key, { gone: true, why: 'away-key', heard: performance.now(), waited: false });
  notifyCooling();
}

function onWindowBack(): void {
  if (inFront()) comeBack();
  else onWindowGone();
}

let followedIn: Window | null = null;

/** Watches the presses of this page from the start, so that the one that opened a panel is known in it. */
export function followPresses(): void {
  if (typeof window === 'undefined' || window === followedIn) return;
  followedIn = window;
  window.addEventListener('pointerdown', onDown, true);
  window.addEventListener('pointerup', onUp, true);
  window.addEventListener('pointercancel', onCancel, true);
  window.addEventListener('pointermove', onMove, true);
  window.addEventListener('keydown', onKeyDown, true);
  window.addEventListener('keyup', onKeyUp, true);
  window.addEventListener('click', onClick, true);
  window.addEventListener('focusout', onFocusGone, true);
  window.addEventListener('focusin', onFocus, true);
  window.addEventListener('blur', onWindowGone);
  window.addEventListener('focus', onWindowBack);
  window.addEventListener('pageshow', onWindowBack);
  document.addEventListener('visibilitychange', onWindowBack);
  document.addEventListener('fullscreenchange', onWindowBack);
  // Also from and to the whole screen by the window's own button.
  window.addEventListener('resize', startAnew);
}

followPresses();

/** Why the click on `el` that is heard now is not taken, and whether it came at least SEEN after the last press. */
function judge(el: HTMLElement, e: ReactMouseEvent<HTMLElement>): { why: NotMeant | null; waited: boolean } {
  look();
  const sight = watched.get(el);
  if (e.detail > 0) {
    const mine = press?.el === el ? press : null;
    press = null;
    if (!mine) return { why: 'elsewhere', waited: false };
    return { why: mine.why ?? (mine.sight === sight ? null : 'just-changed'), waited: mine.waited };
  }
  // A key that nobody heard come up elsewhere must not stand in the way of a screen reader for ever.
  if (key?.gone && key.down && longEnough(key.heard)) key = null;
  if (key) return { why: key.el !== el ? 'focus' : key.why ?? (key.sight === sight ? null : 'just-changed-key'), waited: key.waited };
  const bare = bareClick?.event === e.nativeEvent ? bareClick : null;
  bareClick = null;
  const at = bare ? bare.at : madeAt(e.nativeEvent);
  return { why: longEnough(sight?.told, at) ? null : 'just-changed', waited: bare ? bare.waited : false };
}

/** Also on a button that stands apart from what it agrees to: some of that text must be in sight, and its beginning have been. */
export const readFirst = { [READ]: '' };

/**
 * For a button that agrees to `name`: `agree` runs only on a press that was meant for it, `notMeant` on any other. `waited`
 * says whether the press came at least SEEN after the last press anywhere on the page, measured by the event's own time.
 * When `agree` answers false it has only asked (secondPress.ts): the focus leaves the button, as after a press that was not taken.
 */
export function agreesTo(name: string, agree: (waited: boolean) => boolean | void, notMeant: (why: NotMeant) => void) {
  const heard = (e: ReactMouseEvent<HTMLElement>) => {
    const { why, waited } = judge(e.currentTarget, e);
    const button = e.currentTarget;
    if (!why && agree(waited) !== false) return;
    leave(button);
    if (why) notMeant(why);
  };
  return { [NAME]: name, ref: watch, onClick: heard };
}

/** The same for the <label> around a checkbox: a click in it ticks nothing by itself, `agree` does. */
export function labelAgreesTo(name: string, agree: () => void, notMeant: (why: NotMeant) => void) {
  const { onClick, ...rest } = agreesTo(name, agree, notMeant);
  return { ...rest, onClickCapture: (e: ReactMouseEvent<HTMLElement>) => { e.preventDefault(); e.stopPropagation(); onClick(e); } };
}

/** Action scene for `whyNot`, so delete/remove/overwrite/import/clear/strike buttons never say "允许" or "要执行的". */
export type WhyNotScene = 'allow' | 'delete' | 'remove' | 'overwrite' | 'import' | 'clear' | 'strike';

const WHY_NOT_SCENE_VERBS: Record<WhyNotScene, { target: string; still: string }> = {
  allow: { target: '要执行的', still: '允许' },
  delete: { target: '要删除的', still: '删除' },
  remove: { target: '要移除的', still: '移除' },
  overwrite: { target: '要覆盖的', still: '覆盖' },
  import: { target: '要导入的', still: '导入' },
  clear: { target: '要清空的', still: '清空' },
  strike: { target: '要划掉的', still: '划掉' },
};

/** What to tell the user about a press that was not taken. `not`: what did not happen; `what` stands there; `button`: its words. */
export function whyNot(why: NotMeant, not: string, what: string, button: string, scene: WhyNotScene = 'allow'): string {
  const verbs = WHY_NOT_SCENE_VERBS[scene];
  const said: Record<NotMeant, string> = {
    elsewhere: `指针刚在这里点过别的，这一下不算。把指针移开一个按钮那么远再回来（触屏先点一下远处的空白），看清${what}再点「${button}」。`,
    'came-under': `「${button}」是自己来到指针底下的，不是指针移过去的，这一下不算。看清${what}，动一下指针再点。`,
    'not-seen-moving': `还没看到指针移动过，分不清它是不是冲着「${button}」来的，这一下不算。看清${what}，动一下指针再点。`,
    'just-changed': `这里刚刚变了或移动过，这一下不算。请再看一眼${what}，然后重新点「${button}」。`,
    'just-changed-key': `这里刚刚变了或移动过，这一下不算。请再看一眼${what}，然后按 Tab 移到「${button}」上重新按。`,
    focus: `焦点不是用 Tab 键移到「${button}」上的，这一下不算。看清${what}，按 Tab 移过去再按。`,
    away: `这个窗口刚刚才回到前面，这一下不算。请再看一眼${what}，动一下指针，再点「${button}」。`,
    'away-key': `这个窗口刚刚才回到前面，这一下不算。请再看一眼${what}，然后按 Tab 移到「${button}」上重新按。`,
    unread: `先看一眼${what.startsWith('要') ? what : `${verbs.target}${what}`}，这一下不算。滚动到${what}的开头看过，再点「${button}」（键盘：按上箭头滚过去看，再按 Tab 回到按钮上，停一下再按）。`,
    'not-all-seen': `还有没看过的${what}，第一下不算。可以先滚动去看完；不看完也要${verbs.still}，就停一下再点「${button}」（键盘：按 Tab 回到这个按钮上，停一下再按）。`,
    changed: `${what.endsWith('内容') ? what : `${what}的内容`}变了，刚才那一下作废。请重新看过${what}，再点「${button}」。`,
  };
  return `${not}：${said[why]}`;
}

/** The longest of these words, to keep the place free where they come. */
export function longestWhyNot(not: string, what: string, button: string, scene: WhyNotScene = 'allow'): string {
  const all = (['elsewhere', 'came-under', 'not-seen-moving', 'just-changed', 'just-changed-key', 'focus', 'away', 'away-key', 'unread', 'not-all-seen', 'changed'] as const).map((why) => whyNot(why, not, what, button, scene));
  return all.reduce((a, b) => (b.length > a.length ? b : a));
}
