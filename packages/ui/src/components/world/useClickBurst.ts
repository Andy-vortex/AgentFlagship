import { useEffect, type RefObject } from 'react';
import { createClickBurst } from './clickBurst.ts';

/** Inside `container`, what `within` matches takes only the first click of a burst (clickBurst.ts), before any button hears of it. */
export function useClickBurst(container: RefObject<HTMLElement | null>, within: string): void {
  useEffect(() => {
    const goesOn = createClickBurst();
    const onClick = (e: MouseEvent) => {
      // Every click of the page is counted, wherever it lands.
      if (!goesOn({ detail: e.detail, pointer: (e as PointerEvent).pointerType ?? '', x: e.clientX, y: e.clientY })) return;
      if (!(e.target instanceof Element) || !container.current?.contains(e.target) || !e.target.closest(within)) return;
      e.preventDefault();
      e.stopPropagation();
    };
    window.addEventListener('click', onClick, true);
    return () => window.removeEventListener('click', onClick, true);
  }, [container, within]);
}
