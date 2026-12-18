import { useEffect, type RefObject } from 'react';

const FOCUSABLE = 'button:not([disabled]), select:not([disabled]), input:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])';

/**
 * Dialog focus for the wallet popover and the ledger drawer: while open, focus moves in (to the
 * element marked data-autofocus, else the first focusable one, else the container), Tab and
 * Shift+Tab stay inside, Esc calls onClose; when it closes focus goes back to `returnTo`.
 */
export function useDialogFocus(
  container: RefObject<HTMLElement | null>,
  open: boolean,
  onClose: () => void,
  returnTo: RefObject<HTMLElement | null>,
): void {
  useEffect(() => {
    if (!open) return;
    const root = container.current;
    if (!root) return;
    const opener = returnTo;
    const items = () => [...root.querySelectorAll<HTMLElement>(FOCUSABLE)].filter((el) => el.getClientRects().length > 0);
    const first = root.querySelector<HTMLElement>('[data-autofocus]') ?? items()[0] ?? root;
    first.focus({ preventScroll: true });
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        onClose();
        return;
      }
      if (e.key !== 'Tab' || !root.contains(document.activeElement)) return;
      const list = items();
      if (!list.length) {
        e.preventDefault();
        return;
      }
      const at = list.indexOf(document.activeElement as HTMLElement);
      const next = e.shiftKey ? (at <= 0 ? list[list.length - 1] : list[at - 1]) : at === list.length - 1 || at < 0 ? list[0] : list[at + 1];
      e.preventDefault();
      next.focus();
    };
    // Capture on window so Esc closes this dialog before the app's own Esc handling sees it.
    window.addEventListener('keydown', onKey, true);
    return () => {
      window.removeEventListener('keydown', onKey, true);
      // Next frame: the closing click or key may still be moving focus. Only take focus back when
      // it was left nowhere (on the page body or inside this dialog): a click on another control,
      // or a dialog opened from this one, keeps its focus.
      requestAnimationFrame(() => {
        const active = document.activeElement;
        if (!active || active === document.body || !active.isConnected || root.contains(active)) opener.current?.focus({ preventScroll: true });
      });
    };
  }, [container, open, onClose, returnTo]);
}
