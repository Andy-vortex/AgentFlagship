import React, { useEffect, useRef, useState } from 'react';
import { Eye, EyeOff } from 'lucide-react';
import { SEEN, frontSince } from './pressOrigin.ts';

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

/** In CSS pixels: how far apart the first places are where the edge of something is looked for that lies over the top or the end of the text. */
const STEP = 8;

/** From where to where the text can be seen, from its own top; null: nowhere, or something lies over its middle. */
function inSight(text: HTMLElement, box: DOMRect, around: readonly HTMLElement[]): [number, number] | null {
  const [from, to] = clipOf(around), x = box.left + box.width / 2;
  const has = (y: number) => text.contains(document.elementFromPoint(x, y));
  let top = Math.max(box.top, from), bottom = Math.min(box.bottom, to);
  if (bottom > top && !has(top + 1)) {
    while (bottom > top && !has(top + 1)) top += STEP;
    while (bottom > top && has(top)) top -= 1;
  }
  if (bottom > top && !has(bottom - 1)) {
    while (bottom > top && !has(bottom - 1)) bottom -= STEP;
    while (bottom > top && has(bottom)) bottom += 1;
  }
  return bottom > top && has((top + bottom) / 2) ? [top - box.top, bottom - box.top] : null;
}

/** Looks at the commands in `text`: the answer says how many of them have not been in sight, every part of them for SEEN at a stretch. */
function follow(text: HTMLElement): () => number {
  let left = [...text.querySelectorAll<HTMLElement>('[data-one-command]')].map((el) => ({ el, seen: [] as Stretch[] }));
  const around = clippers(text);
  /** What was in sight, from when on, the last SEEN long. */
  let drawn: { at: number; from: number; to: number }[] = [];
  let size = '', done = '';
  return () => {
    if (!left.length) return 0;
    const now = performance.now(), front = frontSince(), box = text.getBoundingClientRect(), sight = inSight(text, box, around);
    if (size !== `${box.width} ${box.height}`) { drawn = []; done = ''; size = `${box.width} ${box.height}`; }
    if (front === null || !sight) { drawn = []; return left.length; }
    drawn.push({ at: now, from: sight[0], to: sight[1] });
    drawn = drawn.filter(({ at }, i) => at >= front && (at > now - SEEN || (drawn[i + 1]?.at ?? now) > now - SEEN));
    if ((drawn[0]?.at ?? now) > now - SEEN) return left.length;
    // What stayed in sight all that time.
    const from = Math.max(...drawn.map((d) => d.from)), to = Math.min(...drawn.map((d) => d.to));
    if (!(to > from) || done === `${from} ${to}`) return left.length;
    done = `${from} ${to}`;
    left = left.filter((one) => {
      const own = one.el.getBoundingClientRect(), first = own.top - box.top, last = own.bottom - box.top;
      const a = Math.max(first, from), b = Math.min(last, to);
      if (!(b > a)) return true;
      // By a pixel, so that two halves of a row that were drawn apart meet.
      one.seen = withStretch(one.seen, (a - 1 - first) / own.height, (b + 1 - first) / own.height);
      return !(one.seen[0][0] <= 0 && one.seen[0][1] >= 1);
    });
    return left.length;
  };
}

/** Which commands are followed now. Asked before there are any: nothing is known to have been seen. */
class Followed {
  private look: (() => number) | null = null;
  begin(text: HTMLElement): void { this.look = follow(text); }
  end(): void { this.look = null; }
  left(): number { return this.look?.() ?? Infinity; }
}

/** Of `count` commands, `left` have not been seen. */
export function countWords(count: number, left: number): string {
  if (count === 1) return left ? '这条命令还没看完' : '这条命令看完了';
  return left ? `共 ${count} 条，其中 ${left} 条还没看过` : `共 ${count} 条，都看过了`;
}

/**
 * The button that allows a set of commands and, right beside it, how many there are and how many of them have not been seen:
 * every part of one, for SEEN at a stretch, though never all of it at once. Nobody is made to scroll there. Looks in every
 * frame, until all have been seen. `words`: the commands; with other ones it starts anew. `button` is told how many are
 * left, as the line says, and how to ask again at the press. `asked`: the user was just asked about them.
 */
export const CommandCount: React.FC<{
  count: number; words: string; asked: boolean; button: (left: number, leftNow: () => number) => React.ReactNode;
}> = ({ count, words, asked, button }) => {
  const line = useRef<HTMLDivElement>(null);
  const [unseen, setUnseen] = useState({ words, left: count });
  const [followed] = useState(() => new Followed());

  useEffect(() => {
    const text = line.current?.closest('[data-focus-place]')?.querySelector<HTMLElement>('[data-agreed-text]');
    if (!text) return;
    followed.begin(text);
    let frame = 0;
    const everyFrame = () => {
      const left = followed.left();
      setUnseen((before) => (before.words === words && before.left === left ? before : { words, left }));
      if (left) frame = requestAnimationFrame(everyFrame);
    };
    frame = requestAnimationFrame(everyFrame);
    return () => { cancelAnimationFrame(frame); followed.end(); };
  }, [words, followed]);

  const left = unseen.words === words ? unseen.left : count, Icon = left ? EyeOff : Eye;
  // The place is kept for the longer words, as below the buttons: when they change, no button moves.
  return (
    <div ref={line} className="min-w-0 flex-[1_1_17rem] flex items-center gap-2">
      {button(left, () => followed.left())}
      <div
        // It changes as one scrolls: that is no change of what the button stands for (pressOrigin.ts).
        data-seen-count
        data-testid="workspace-command-count"
        className={`min-w-0 flex items-center gap-1 px-1 rounded border text-ao-caption ${
          left ? 'text-amber-700 dark:text-amber-300 font-medium' : 'text-ao-secondary'} ${asked ? 'border-current' : 'border-transparent'}`}
      >
        <Icon aria-hidden="true" className="w-3.5 h-3.5 shrink-0" />
        <span
          data-room={countWords(count, count)}
          className="grid [&>*]:[grid-area:1/1] before:[grid-area:1/1] before:invisible before:font-medium before:content-[attr(data-room)]"
        >
          <span>{countWords(count, left)}</span>
        </span>
      </div>
    </div>
  );
};
