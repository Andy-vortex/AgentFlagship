// The parts of the shared dialog shell (Dialog.tsx) that do not need React or a real page, so the unit
// tests can run them under node: which dialog is on top, where Tab wraps, which element gets focus back,
// and whether an Escape belongs to something nested inside the dialog.

/** What Tab can land on inside a dialog (hidden ones are filtered out by the caller). */
export const FOCUSABLE_SELECTOR = [
  'button:not([disabled])',
  'a[href]',
  'input:not([disabled]):not([type="hidden"])',
  'select:not([disabled])',
  'textarea:not([disabled])',
  'summary',
  '[contenteditable="true"]',
  '[tabindex]:not([tabindex="-1"])',
].join(', ');

/**
 * Where Tab should move inside the dialog, or null to let the browser move focus as usual.
 * Only the edges are handled: from the last control Tab goes to the first, from the first Shift+Tab goes
 * to the last, and from anywhere outside the list (the dialog itself, or something that slipped out)
 * focus comes back in at the first (or, with Shift, the last) control.
 */
export function tabWrapTarget(count: number, current: number, shift: boolean): number | null {
  if (count <= 0) return null;
  if (current < 0) return shift ? count - 1 : 0;
  if (shift && current === 0) return count - 1;
  if (!shift && current === count - 1) return 0;
  return null;
}

/**
 * The open dialogs, oldest first. Only the one on top answers Escape; the app's own Escape handling
 * (closing the floating workspace, the side panel) waits while any of them is open.
 */
export interface DialogStack {
  open(id: string): void;
  close(id: string): void;
  isTop(id: string): boolean;
  size(): number;
}

export function createDialogStack(): DialogStack {
  const ids: string[] = [];
  return {
    open(id) {
      const at = ids.indexOf(id);
      if (at >= 0) ids.splice(at, 1);
      ids.push(id);
    },
    close(id) {
      const at = ids.indexOf(id);
      if (at >= 0) ids.splice(at, 1);
    },
    isTop: (id) => ids.length > 0 && ids[ids.length - 1] === id,
    size: () => ids.length,
  };
}

/** The one stack the whole page shares. */
export const dialogStack = createDialogStack();

/** True while any shared-shell dialog is open (App.tsx leaves Escape to it then). */
export function hasOpenDialog(): boolean {
  return dialogStack.size() > 0;
}

/**
 * Where focus goes back when a dialog closes: the first element of the chain that is still usable.
 * The chain starts with what had focus when the dialog opened; when that was inside another dialog,
 * that dialog's own chain follows, so closing a dialog opened from a dialog that has since closed
 * (settings opened from the command palette) still lands on something sensible. `fallback` comes last.
 */
export function pickReturnTarget<T>(chain: readonly (T | null | undefined)[], usable: (el: T) => boolean, fallback?: T | null): T | null {
  for (const el of chain) if (el && usable(el)) return el;
  return fallback && usable(fallback) ? fallback : null;
}

/** Just enough of an element for escapeBelongsToInner (a real Element fits). */
export interface EscapeNode {
  closest(selector: string): EscapeNode | null;
  contains(other: unknown): boolean;
}

/** Something inside a dialog that handles Escape itself: a nested dialog, or a field that cancels its edit. */
export const INNER_ESCAPE_SELECTOR = '[role="dialog"], [role="alertdialog"], [data-handles-escape]';

/**
 * True when Escape was pressed inside something nested in `panel` that closes itself on Escape (a small
 * dialog inside settings, the title editor in the history drawer). That one goes first; the dialog stays.
 */
export function escapeBelongsToInner(target: EscapeNode | null, panel: EscapeNode): boolean {
  const inner = target?.closest(INNER_ESCAPE_SELECTOR) ?? null;
  return inner !== null && inner !== panel && panel.contains(inner);
}

/**
 * Arrow-key movement in a list of tabs or similar (roving focus): Up/Left go back, Down/Right forward,
 * both wrapping; Home and End jump to the ends. Returns null for any other key.
 */
export function rovingIndex(count: number, current: number, key: string): number | null {
  if (count <= 0) return null;
  const at = current < 0 ? 0 : current;
  switch (key) {
    case 'ArrowDown':
    case 'ArrowRight':
      return (at + 1) % count;
    case 'ArrowUp':
    case 'ArrowLeft':
      return (at - 1 + count) % count;
    case 'Home':
      return 0;
    case 'End':
      return count - 1;
    default:
      return null;
  }
}

/**
 * The chain of places focus may go back to on close: an element named explicitly by the caller first
 * (Dialog's `returnFocus`), then whatever opened the dialog. The explicit one is not listed twice.
 */
export function returnChain<T>(explicit: T | null | undefined | readonly T[], openers: readonly T[]): T[] {
  const first: T[] = Array.isArray(explicit) ? [...(explicit as readonly T[])] : explicit ? [explicit as T] : [];
  return [...first, ...openers.filter((el) => !first.includes(el))];
}

/** An element focus may go back to, or a getter asked when the dialog closes (the element may be gone by then). */
export type ReturnTarget = HTMLElement | null | undefined | (() => HTMLElement | null | undefined);
type Getter<T> = T | null | undefined | (() => T | null | undefined);

/**
 * Dialog's `returnFocus` as a list, in order: elements as they are, getters asked now, empty ones dropped.
 * Several entries let a caller name a sure place after a likely one (the member card's button, then the
 * member's row in the 3D view's keyboard list).
 */
export function resolveReturnTargets<T extends object>(spec: Getter<T> | readonly Getter<T>[] | undefined): T[] {
  const list = Array.isArray(spec) ? (spec as readonly Getter<T>[]) : [spec as Getter<T>];
  const out: T[] = [];
  for (const item of list) {
    const el = typeof item === 'function' ? (item as () => T | null | undefined)() : item;
    if (el && !out.includes(el)) out.push(el);
  }
  return out;
}

/**
 * A key pressed while focus is outside the open dialog on top (the page body, the top bar): Escape closes
 * that dialog and Tab brings focus back into it. Keys inside the panel are the panel's own (null).
 */
export function outsideKeyPlan(key: string, insidePanel: boolean, composing: boolean): 'close' | 'focus' | null {
  if (insidePanel || composing) return null;
  if (key === 'Escape') return 'close';
  if (key === 'Tab') return 'focus';
  return null;
}

/** Where a dialog with `portal` set is mounted: the document's body; without it, in place (null). */
export function portalTarget<B>(portal: boolean, doc: { body: B | null } | undefined): B | null {
  return portal && doc ? doc.body : null;
}

/**
 * Whether the shared dialog layer should stay mounted when its exit animation finishes:
 * keep it whenever `openNow` is true (reopened on or before the last frame of the fade-out),
 * and unmount only when it is still closed.
 */
export function keepLayerAfterExit(openNow: boolean): boolean {
  return openNow;
}

/**
 * React.memo comparison for a dialog's content: while the dialog is closing (`open` false) the
 * content on screen is kept as it was, so a dialog whose subject is cleared on close (an attachment
 * preview) fades out with its picture instead of going blank first.
 */
export function keepContentWhileClosing(_shown: { open: boolean }, next: { open: boolean }): boolean {
  return !next.open;
}
