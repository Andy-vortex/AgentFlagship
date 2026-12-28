import React, { useEffect, useRef, useState } from 'react';

/** Put on each command, inside the text of a set (`data-agreed-text`). */
export const oneCommand = { 'data-one-command': '' };

/** What has been in sight of a command: stretches of its height, from 0 to 1, in order and apart. */
export type Stretch = readonly [number, number];

/** `seen` and one more stretch. */
export function withStretch(seen: readonly Stretch[], from: number, to: number): Stretch[] {
  const apart = seen.filter(([a, b]) => b < from || a > to), met = seen.filter(([a, b]) => b >= from && a <= to);
  return [...apart, [Math.min(from, ...met.map(([a]) => a)), Math.max(to, ...met.map(([, b]) => b))] as const].sort(([a], [b]) => a - b);
}

/** From where to where, on the screen, one can see what is in `el`: the window, less what every scrolling place around it cuts off. */
function clipOf(around: readonly HTMLElement[]): [number, number] {
  return around.reduce<[number, number]>(([from, to], el) => {
    const box = el.getBoundingClientRect();
    return [Math.max(from, box.top), Math.min(to, box.bottom)];
  }, [0, window.innerHeight]);
}

function clippers(el: HTMLElement): HTMLElement[] {
  const all: HTMLElement[] = [];
  for (let p = el.parentElement; p && p !== document.body; p = p.parentElement) if (getComputedStyle(p).overflowY !== 'visible') all.push(p);
  return all;
}

/**
 * Beside the button that allows a set of commands: how many there are, and how many of them have not been in sight from
 * their first row to their last. All of them are allowed, also those further up or down; nobody is made to scroll there.
 * Looks in every frame, until all have been in sight. `words`: the commands; with other ones it starts anew.
 */
export const CommandCount: React.FC<{ count: number; words: string }> = ({ count, words }) => {
  const line = useRef<HTMLDivElement>(null);
  const [unseen, setUnseen] = useState({ words, left: count });

  useEffect(() => {
    const text = line.current?.closest('[data-focus-place]')?.querySelector<HTMLElement>('[data-agreed-text]');
    if (!text) return;
    let left = [...text.querySelectorAll<HTMLElement>('[data-one-command]')].map((el) => ({ el, seen: [] as Stretch[] }));
    const around = clippers(text);
    let was = '', frame = 0;
    const look = () => {
      frame = requestAnimationFrame(look);
      const box = text.getBoundingClientRect(), [from, to] = clipOf(around);
      const now = [box.top, box.left, box.width, box.height, from, to].join();
      const top = Math.max(box.top, from), bottom = Math.min(box.bottom, to);
      if (now === was || document.visibilityState === 'hidden' || !(bottom > top)) return;
      // Something else may lie over it.
      if (!text.contains(document.elementFromPoint(box.left + box.width / 2, (top + bottom) / 2))) return;
      was = now;
      left = left.filter((one) => {
        const { top: first, bottom: last, height } = one.el.getBoundingClientRect();
        const a = Math.max(first, from), b = Math.min(last, to);
        if (!(b > a)) return true;
        // By a pixel, so that two halves of a row that were drawn apart meet.
        one.seen = withStretch(one.seen, (a - 1 - first) / height, (b + 1 - first) / height);
        return !(one.seen[0][0] <= 0 && one.seen[0][1] >= 1);
      });
      setUnseen((before) => (before.words === words && before.left === left.length ? before : { words, left: left.length }));
      if (!left.length) cancelAnimationFrame(frame);
    };
    frame = requestAnimationFrame(look);
    return () => cancelAnimationFrame(frame);
  }, [words]);

  const say = (left: number) => (left ? `共 ${count} 条命令，还有 ${left} 条没完整滚到过。` : `共 ${count} 条命令，都完整露出过了。`);
  // The place is kept for the longer words, as below the buttons: when they change, no button moves.
  return (
    <div
      ref={line}
      // It changes as one scrolls: that is no change of what the button stands for (pressOrigin.ts).
      data-seen-count
      data-room={say(count)}
      data-testid="workspace-command-count"
      className="grid text-ao-caption text-ao-secondary [&>*]:[grid-area:1/1] before:[grid-area:1/1] before:invisible before:content-[attr(data-room)]"
    >
      <span>{say(unseen.words === words ? unseen.left : count)}</span>
    </div>
  );
};
