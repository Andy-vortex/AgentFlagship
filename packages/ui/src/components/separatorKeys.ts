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
  /** Which side of the edge the panel is on: 'right' (the inspector) grows when the edge moves left. */
  panel: 'left' | 'right';
}

/** The new width for a key press on the separator, or null when the key does nothing there. */
export function separatorWidthForKey(key: string, shift: boolean, width: number, range: SeparatorRange): number | null {
  const step = (range.step ?? 16) * (shift ? 4 : 1);
  const grow = range.panel === 'right' ? 'ArrowLeft' : 'ArrowRight';
  const shrink = range.panel === 'right' ? 'ArrowRight' : 'ArrowLeft';
  let next: number;
  if (key === grow) next = width + step;
  else if (key === shrink) next = width - step;
  else if (key === 'Home') next = range.min;
  else if (key === 'End') next = range.max;
  else if (key === 'Enter') next = range.reset;
  else return null;
  return Math.min(range.max, Math.max(range.min, Math.round(next)));
}
