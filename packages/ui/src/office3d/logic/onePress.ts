// One press does one thing (block ARR): 「收起」 takes its row away, and the next one slides under the pointer. The second half
// of a double click, or another press on the very same spot before the list has settled, was not meant for that one.
// Pure; test/office3d/arrangeSaid.test.ts.
import { CLICK_SLOP_PX } from './arrangePick.ts';

/** `detail`: which click of a burst at one place, as the browser counts them; 0 from the keyboard. */
export interface Press { key: string; detail: number; x: number; y: number }

export class OnePress {
  private last: Press | null = null;
  /** Whether this press counts; `settled`: what the one before it changed is stored. */
  counts(press: Press, settled: boolean): boolean {
    const { last } = this;
    const samePlace = !!last && (press.detail > 1 || (press.detail === 1 && !settled && Math.hypot(press.x - last.x, press.y - last.y) <= CLICK_SLOP_PX));
    if (samePlace && press.key !== last.key) return false;
    this.last = press.detail > 0 ? press : null;
    return true;
  }
  /** What it was that counted last. */
  get key(): string | null {
    return this.last?.key ?? null;
  }
}
