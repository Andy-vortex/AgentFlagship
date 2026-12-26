import { useLayoutEffect, type RefObject } from 'react';
import { dialogStack } from '../dialogLogic.ts';
import { focusOrPlace } from '../disabledFocus.ts';
import { dialogKeyPlan, escapeFocusPlace, escapeReachesPanel, sidePanelYields, type FocusPlace } from './dialogKeys.ts';

const FOCUSABLE = 'button:not([disabled]), select:not([disabled]), input:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])';

/**
 * Another modal layer is open: a non-inert aria-modal element that is neither this panel nor around or
 * inside it. A closing shared Dialog stays in the DOM while fading out and is marked `inert` synchronously
 * in its layout cleanup, so it stops blocking the side panel immediately while any open modal always yields.
 */
function otherModalOpen(root: HTMLElement): boolean {
  return [...document.querySelectorAll<HTMLElement>('[aria-modal="true"]')].some(
    (el) => !el.inert && el !== root && !el.contains(root) && !root.contains(el),
  );
}

/** Elements that handle Esc themselves: dialogs, menus, open lists and comboboxes, the title being edited. */
const OWN_ESCAPE = '[role="dialog"], [role="alertdialog"], [role="menu"], [role="listbox"], [aria-expanded="true"], [data-handles-escape]';

function nowhere(active: Element | null): boolean {
  return !active || active === document.body || !active.isConnected;
}

/**
 * Focus for the 3D office's side panels (the shop, the wardrobe), which are not modal: the view next to
 * them stays usable. While open, focus moves in (to the element marked data-autofocus, else the first
 * focusable one, else the container), Tab and Shift+Tab cycle inside while focus is in the panel, Esc
 * calls onClose; when it closes focus goes back to `returnTo`. (The modal panels, the member profile,
 * the ledger and the wallet, use the shared components/Dialog.tsx.)
 *
 * Escape and App.tsx: App listens on window in the capture phase too, and was registered first,
 * so it sees the key before this hook does. It steps aside when the key comes from inside an
 * element marked data-handles-escape (HANDLES_ESCAPE_ATTR).
 *
 * Escape and the shared Dialog: the panel joins the page's stack of layers (components/dialogLogic.ts). A
 * modal dialog (settings, the command palette, the profile panel...) opened over it sits above it there,
 * and while anything is above it this hook leaves every key alone, so one Esc closes only that dialog,
 * even with focus on the page body. With the panel on top, App.tsx leaves Esc to it (it would otherwise
 * close the whole workspace), and Esc reaches it from anywhere but another element that handles Esc. The same
 * goes for a modal of the 3D view itself opened over the panel (the 「?」 shortcut list, any element with
 * aria-modal="true"): with the shared escapeScope the panel would otherwise take the Esc meant for it. When a control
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
  useLayoutEffect(() => {
    if (!open) return;
    const root = container.current;
    if (!root) return;
    const opener = returnTo;
    // Where Tab stops: of a row of tabs or a grid walked with the arrow keys only the one place that takes Tab.
    const items = () => [...root.querySelectorAll<HTMLElement>(FOCUSABLE)].filter((el) => el.tabIndex >= 0 && el.getClientRects().length > 0);
    const first = root.querySelector<HTMLElement>('[data-autofocus]') ?? items()[0] ?? root;
    first.focus({ preventScroll: true });
    const place = (): FocusPlace => {
      const active = document.activeElement;
      if (nowhere(active)) return 'nowhere';
      return root.contains(active) || active === opener.current ? 'inside' : 'elsewhere';
    };
    const onKey = (e: KeyboardEvent) => {
      if (sidePanelYields(dialogStack.isTop(stackId), otherModalOpen(root))) return;
      const list = e.key === 'Tab' ? items() : [];
      const scope = escapeScope ? root.parentElement?.closest(escapeScope) ?? null : null;
      const active = document.activeElement;
      const reaches = !!active && escapeReachesPanel(!!scope && scope.contains(active), !!active.closest(OWN_ESCAPE));
      const focus = e.key === 'Escape' && escapeScope ? escapeFocusPlace(place(), reaches) : place();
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
    // On the page's stack of layers: App.tsx leaves Esc alone while anything is on it (so it does not close the
    // whole workspace under the panel), and a dialog opened later sits above it.
    const stackId = 'side-panel:' + Math.random().toString(36).slice(2);
    dialogStack.open(stackId);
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
      dialogStack.close(stackId);
      guard.disconnect();
      root.removeEventListener('focusout', onFocusOut);
      // Next frame: the closing click or key may still be moving focus. Only take focus back when
      // it was left nowhere (on the page body or inside this dialog): a click on another control,
      // or a dialog opened from this one, keeps its focus.
      requestAnimationFrame(() => {
        const active = document.activeElement;
        if (nowhere(active) || root.contains(active)) focusOrPlace(opener.current);
      });
    };
  }, [container, open, onClose, returnTo, escapeScope]);
}
