import { useEffect, useId, useRef } from 'react';
import { dialogStack } from '../../components/dialogLogic.ts';

/**
 * Escape closes the open card or panel, wherever focus is inside the view's window. The card (or the
 * arrange panel) is on the page's stack of layers (components/dialogLogic.ts): App.tsx then leaves Esc to it
 * instead of closing the whole workspace, even with focus outside the view (the wallet button a closed
 * popover handed focus back to), and a layer opened on top of it (a dialog, the 「?」 list) goes first.
 * Call it only from a component that is mounted while it is open (the card, the arrange panel): mounted, it
 * is on the stack, so with nothing open nothing of it is there and the app's Esc closes the workspace.
 */
export function useEscape(onEscape: () => void): void {
  const latest = useRef(onEscape);
  const id = useId();
  useEffect(() => {
    latest.current = onEscape;
  }, [onEscape]);
  useEffect(() => {
    dialogStack.open(id);
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.defaultPrevented || !dialogStack.isTop(id)) return;
      e.preventDefault();
      latest.current();
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
      dialogStack.close(id);
    };
  }, [id]);
}
