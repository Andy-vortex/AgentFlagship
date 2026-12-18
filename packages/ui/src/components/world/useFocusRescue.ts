import { useEffect, type RefObject } from 'react';

/**
 * Keeps keyboard focus in a panel when the control that had it goes away or is disabled (a 「买」 button
 * that turns into a confirmation, a button disabled while a request runs). Without this, focus falls
 * to the page body, the next Esc no longer reaches the panel, and the app closes the whole workspace.
 * After any change inside the panel, if focus was inside and is now nowhere, it goes to `preferred()`
 * (when given and present), else to the panel itself (which needs tabIndex = -1).
 */
export function useFocusRescue(container: RefObject<HTMLElement | null>, preferred?: () => HTMLElement | null): void {
  useEffect(() => {
    const root = container.current;
    if (!root || typeof MutationObserver === 'undefined') return;
    let inside = root.contains(document.activeElement);
    let frame = 0;
    const check = () => {
      frame = 0;
      const active = document.activeElement;
      if (!inside || (active && active !== document.body && active.isConnected)) return;
      const target = preferred?.();
      (target && root.contains(target) ? target : root).focus({ preventScroll: true });
    };
    const schedule = () => { if (!frame) frame = requestAnimationFrame(check); };
    const onIn = () => { inside = true; };
    const onOut = (e: FocusEvent) => {
      const next = e.relatedTarget as Node | null;
      // Focus moving to another control outside: the user went elsewhere on purpose.
      if (next && !root.contains(next)) inside = false;
      else schedule();
    };
    root.addEventListener('focusin', onIn);
    root.addEventListener('focusout', onOut);
    const observer = new MutationObserver(schedule);
    observer.observe(root, { subtree: true, childList: true, attributes: true, attributeFilter: ['disabled'] });
    return () => {
      root.removeEventListener('focusin', onIn);
      root.removeEventListener('focusout', onOut);
      observer.disconnect();
      if (frame) cancelAnimationFrame(frame);
    };
  }, [container, preferred]);
}
