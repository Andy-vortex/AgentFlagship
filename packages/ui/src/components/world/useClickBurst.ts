import { useEffect, type RefObject } from 'react';
import { createClickBurst } from './clickBurst.ts';

/**
 * Inside `container`, what `within` matches takes only the first click of a burst (clickBurst.ts), before any button hears
 * of it. A burst that began there is over with that first click wherever the rest lands: the step closes, the panel gets
 * shorter, and a person in the picture, another panel or the top bar may lie under the pointer by then. The press of such a
 * click is stopped too, so that it does not take the focus along. The next burst is heard everywhere again.
 */
export function useClickBurst(container: RefObject<HTMLElement | null>, within: string): void {
  useEffect(() => {
    const goesOn = createClickBurst();
    /** The burst going on began inside. */
    let began = false;
    /** The container is gone: only the rest of a burst that began there is waited for. */
    let gone = false;
    let pointer = '';
    const inside = (e: MouseEvent) => e.target instanceof Element && !!container.current?.contains(e.target) && !!e.target.closest(within);
    const stop = (e: MouseEvent) => {
      e.preventDefault();
      e.stopPropagation();
    };
    // Only a click says itself what made it; the press before it does not.
    const onPointer = (e: PointerEvent) => { pointer = e.pointerType; };
    const onPress = (e: MouseEvent) => {
      if (e.button === 0 && goesOn({ detail: e.detail, pointer, x: e.clientX, y: e.clientY }, false) && (began || inside(e))) stop(e);
    };
    const onClick = (e: MouseEvent) => {
      // Every click of the page is counted, wherever it lands.
      if (goesOn({ detail: e.detail, pointer: (e as PointerEvent).pointerType ?? '', x: e.clientX, y: e.clientY })) {
        if (began || inside(e)) stop(e);
      } else if (e.detail > 0) {  // not a key or a screen reader, which are no part of any burst
        began = inside(e);
        if (gone) stopListening();
      }
    };
    const onDouble = (e: MouseEvent) => { if (began || inside(e)) stop(e); };
    const stopListening = () => {
      window.removeEventListener('pointerdown', onPointer, true);
      window.removeEventListener('mousedown', onPress, true);
      window.removeEventListener('click', onClick, true);
      window.removeEventListener('dblclick', onDouble, true);
    };
    window.addEventListener('pointerdown', onPointer, true);
    window.addEventListener('mousedown', onPress, true);
    window.addEventListener('click', onClick, true);
    window.addEventListener('dblclick', onDouble, true);
    return () => {
      // 去布置 closes the shop with the first click: the rest of that burst is still to come.
      gone = true;
      if (!began) stopListening();
    };
  }, [container, within]);
}
