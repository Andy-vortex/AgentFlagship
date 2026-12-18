import { useEffect, type RefObject } from 'react';
import { dialogKeyPlan, escapeFocusPlace, type FocusPlace } from './dialogKeys.ts';

const FOCUSABLE = 'button:not([disabled]), select:not([disabled]), input:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])';

function nowhere(active: Element | null): boolean {
  return !active || active === document.body || !active.isConnected;
}

/**
 * Dialog focus for the wallet popover and the ledger drawer: while open, focus moves in (to the
 * element marked data-autofocus, else the first focusable one, else the container), Tab and
 * Shift+Tab stay inside, Esc calls onClose; when it closes focus goes back to `returnTo`.
 *
 * Escape and App.tsx: App listens on window in the capture phase too, and was registered first,
 * so it sees the key before this hook does. It steps aside when the key comes from inside an
 * element marked data-handles-escape (HANDLES_ESCAPE_ATTR): the dialog carries that marker, and
 * this hook keeps focus inside the dialog, so the key always comes from there. When a control
 * that had focus disappears (focus falls to the page body), focus is put back on the container
 * (or when focus is blurred away to nowhere) before any next key, and Tab from the body re-enters the
 * dialog.
 */
export function useDialogFocus(
  container: RefObject<HTMLElement | null>,
  open: boolean,
  onClose: () => void,
  returnTo: RefObject<HTMLElement | null>,
  /**
   * Optional: a selector for an ancestor the dialog shares with other controls (the 3D office '.o3d' for its
   * side panels). Escape with focus anywhere inside it still closes this dialog (escapeFocusPlace).
   */
  escapeScope?: string,
): void {
  useEffect(() => {
    if (!open) return;
    const root = container.current;
    if (!root) return;
    const opener = returnTo;
    const items = () => [...root.querySelectorAll<HTMLElement>(FOCUSABLE)].filter((el) => el.getClientRects().length > 0);
    const first = root.querySelector<HTMLElement>('[data-autofocus]') ?? items()[0] ?? root;
    first.focus({ preventScroll: true });
    const place = (): FocusPlace => {
      const active = document.activeElement;
      if (nowhere(active)) return 'nowhere';
      return root.contains(active) || active === opener.current ? 'inside' : 'elsewhere';
    };
    const onKey = (e: KeyboardEvent) => {
      const list = e.key === 'Tab' ? items() : [];
      const scope = escapeScope ? root.parentElement?.closest(escapeScope) ?? null : null;
      const active = document.activeElement;
      const focus = e.key === 'Escape' ? escapeFocusPlace(place(), !!scope && !!active && scope.contains(active)) : place();
      const plan = dialogKeyPlan({
        key: e.key, shift: e.shiftKey, focus, count: list.length,
        index: list.indexOf(document.activeElement as HTMLElement),
      });
      if (!plan) return;
      e.preventDefault();
      if (plan.action === 'close') {
        e.stopImmediatePropagation();
        onClose();
      } else if (plan.action === 'focus') {
        list[plan.index].focus();
      }
    };
    window.addEventListener('keydown', onKey, true);
    // A focused control removed from the dialog (a 重试 that turns into a spinner) leaves focus on
    // the body; take it back to the container right after the DOM change.
    const reclaim = () => {
      if (nowhere(document.activeElement) && root.isConnected) root.focus({ preventScroll: true });
    };
    const guard = new MutationObserver(reclaim);
    guard.observe(root, { childList: true, subtree: true });
    // Focus leaving for nowhere (blur(), a click on a non-focusable spot that is not ours) comes
    // back too; focus moving to another control (relatedTarget set) is left alone.
    const onFocusOut = (e: FocusEvent) => {
      if (e.relatedTarget === null) queueMicrotask(reclaim);
    };
    root.addEventListener('focusout', onFocusOut);
    return () => {
      window.removeEventListener('keydown', onKey, true);
      guard.disconnect();
      root.removeEventListener('focusout', onFocusOut);
      // Next frame: the closing click or key may still be moving focus. Only take focus back when
      // it was left nowhere (on the page body or inside this dialog): a click on another control,
      // or a dialog opened from this one, keeps its focus.
      requestAnimationFrame(() => {
        const active = document.activeElement;
        if (nowhere(active) || root.contains(active)) opener.current?.focus({ preventScroll: true });
      });
    };
  }, [container, open, onClose, returnTo, escapeScope]);
}
