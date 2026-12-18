// Keyboard for the drag handles that resize a side panel (role=separator): the arrow keys move the
// edge by a small step (a larger one with Shift), Home and End go to the narrowest and widest, Enter
// puts the default width back. Pure, so the unit tests can run it.

export interface SeparatorRange {
  min: number;
  max: number;
  /** The width Enter (and a double-click) restores. */
  reset: number;
  /** Pixels per arrow press; Shift moves four times as far. */
  step?: number;
  /**
   * Which side of the edge the panel is on: 'right' (the inspector) grows when the edge moves left,
   * 'left' grows with →. For an edge that resizes a height: 'top' grows with ↓, 'bottom' with ↑.
   */
  panel: 'left' | 'right' | 'top' | 'bottom';
}

/** The new width for a key press on the separator, or null when the key does nothing there. */
export function separatorWidthForKey(key: string, shift: boolean, width: number, range: SeparatorRange): number | null {
  const step = (range.step ?? 16) * (shift ? 4 : 1);
  const [grow, shrink] = {
    right: ['ArrowLeft', 'ArrowRight'],
    left: ['ArrowRight', 'ArrowLeft'],
    top: ['ArrowDown', 'ArrowUp'],
    bottom: ['ArrowUp', 'ArrowDown'],
  }[range.panel];
  let next: number;
  if (key === grow) next = width + step;
  else if (key === shrink) next = width - step;
  else if (key === 'Home') next = range.min;
  else if (key === 'End') next = range.max;
  else if (key === 'Enter') next = range.reset;
  else return null;
  return Math.min(range.max, Math.max(range.min, Math.round(next)));
}

export interface Size {
  width: number;
  height: number;
}

/**
 * The corner handle that resizes a window in both directions: ← → change the width, ↑ ↓ the height
 * (Shift for big steps), Home and End go to the smallest and largest, Enter back to the default size.
 * Returns null for any other key.
 */
export function cornerSizeForKey(key: string, shift: boolean, size: Size, width: Omit<SeparatorRange, 'panel'>, height: Omit<SeparatorRange, 'panel'>): Size | null {
  if (key === 'ArrowLeft' || key === 'ArrowRight') {
    const w = separatorWidthForKey(key, shift, size.width, { ...width, panel: 'left' });
    return w === null ? null : { ...size, width: w };
  }
  if (key === 'ArrowUp' || key === 'ArrowDown') {
    const h = separatorWidthForKey(key, shift, size.height, { ...height, panel: 'top' });
    return h === null ? null : { ...size, height: h };
  }
  const w = separatorWidthForKey(key, shift, size.width, { ...width, panel: 'left' });
  const h = separatorWidthForKey(key, shift, size.height, { ...height, panel: 'top' });
  return w === null || h === null ? null : { width: w, height: h };
}
