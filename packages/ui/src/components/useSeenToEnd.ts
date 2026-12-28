import { useLayoutEffect, useState, type RefObject } from 'react';

/**
 * For a text the user agrees to in a box that scrolls. `below`: something in `body` is under its lower edge now.
 * `seen`: the end of the last line (`li`) of this very `text` has been in sight once; scrolling back does not undo it,
 * another text does. Measured before the first paint, and again when the box or what is in it changes its size, so a text
 * that fits is seen at once. `text` null: not watched. `more`: whatever else, besides the text, puts something into the box.
 */
export function useSeenToEnd(body: RefObject<HTMLElement | null>, text: string | null, more: unknown): { below: boolean; seen: boolean } {
  const [below, setBelow] = useState(false);
  const [seenText, setSeenText] = useState<string | null>(null);
  useLayoutEffect(() => {
    const el = body.current;
    if (text === null || !el) return;
    const look = () => {
      // One pixel for sizes that are not whole.
      const edge = el.getBoundingClientRect().bottom + 1;
      const under = (at: Element) => at.getBoundingClientRect().bottom > edge;
      const end = el.lastChild as Element | null;
      const last = [...el.querySelectorAll('li')].at(-1);
      setBelow(!!end && under(end));
      if (last && !under(last)) setSeenText(text);
    };
    look();
    el.addEventListener('scroll', look, { passive: true });
    const sizes = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(look);
    for (const at of [el, ...el.childNodes]) sizes?.observe(at as Element);
    return () => {
      el.removeEventListener('scroll', look);
      sizes?.disconnect();
    };
  }, [body, text, more]);
  return { below: text !== null && below, seen: text !== null && seenText === text };
}
