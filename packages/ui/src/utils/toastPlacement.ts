// Where the toast stack (payroll toasts, the expansion note) sits so that it covers nothing the user works
// with. `avoid` boxes are never covered: the 3D view's side panels (shop, arrange, wardrobe) that reach down
// the right edge, its name tags, coins, toolbar and the 「等你处理」 bar, dialogs and the message box. Any other
// visible control (a link in the chat, a rail button) is covered as little as possible (`soft`). When no
// place is free at the full width, a narrower stack is tried (the text wraps to one more line).
// Pure: the component measures the boxes, this picks the place.

export interface Box { left: number; top: number; right: number; bottom: number }

export interface ToastPlace {
  /** Distance of the stack's right edge from the window's right edge, px. */
  right: number;
  /** Distance of the stack's bottom edge from the window's bottom edge, px. */
  bottom: number;
  /** Narrower than the usual width, px; absent = the usual width. */
  width?: number;
}

/** The usual place: bottom right, above the message box (review round 3, N7). */
export const DEFAULT_TOAST_PLACE: ToastPlace = { right: 16, bottom: 144 };

/** Narrower widths tried, in order, when nothing is free at the usual width. */
export const NARROW_TOAST_WIDTHS = [340, 280] as const;
/** What one more line of wrapped text adds to a narrower stack, px. */
const EXTRA_LINE = 22;

/** Space kept free at the top for the top bar and the window and dock headers. */
const TOP_CLEAR = 96;
const GAP = 8;

const overlaps = (a: Box, b: Box) => a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;

export interface PlaceInput {
  viewport: { width: number; height: number };
  /** The stack at its usual width. */
  size: { width: number; height: number };
  /** Never covered. */
  avoid: readonly Box[];
  /** Covered as little as possible. */
  soft?: readonly Box[];
}

function sizeAt(place: ToastPlace, input: PlaceInput): { width: number; height: number } {
  const w = place.width;
  return w && w < input.size.width ? { width: w, height: input.size.height + EXTRA_LINE } : input.size;
}

function boxAt(place: ToastPlace, input: PlaceInput): Box {
  const { viewport: vw } = input;
  const size = sizeAt(place, input);
  return { left: vw.width - place.right - size.width, top: vw.height - place.bottom - size.height, right: vw.width - place.right, bottom: vw.height - place.bottom };
}

/** The best place at one width: no `avoid` box if possible, then the fewest `soft`, then nearest the usual spot. */
function bestAt(input: PlaceInput, width: number | undefined): { place: ToastPlace; hard: number; soft: number } | null {
  const { viewport: vw, avoid } = input;
  const soft = input.soft ?? [];
  const size = sizeAt({ ...DEFAULT_TOAST_PLACE, width }, input);
  const margin = DEFAULT_TOAST_PLACE.right;
  const rights = new Set<number>([margin, vw.width - margin - size.width]); // right edge, left edge
  const bottoms = new Set<number>([DEFAULT_TOAST_PLACE.bottom, margin]);
  for (const b of [...avoid, ...soft]) {
    rights.add(Math.round(vw.width - b.left + GAP)); // just left of it
    rights.add(Math.round(vw.width - b.right - GAP - size.width)); // just right of it
    bottoms.add(Math.round(vw.height - b.top + GAP)); // just above it
    bottoms.add(Math.round(vw.height - b.bottom - GAP - size.height)); // just below it
  }
  let best: { place: ToastPlace; hard: number; soft: number; distance: number } | null = null;
  for (const bottom of bottoms) {
    for (const right of rights) {
      const place: ToastPlace = width === undefined ? { right, bottom } : { right, bottom, width };
      const box = boxAt(place, input);
      if (right < margin || box.left < margin || box.top < TOP_CLEAR || box.bottom > vw.height - margin) continue;
      const hard = avoid.filter((b) => overlaps(box, b)).length;
      const covered = soft.filter((b) => overlaps(box, b)).length;
      const distance = Math.abs(right - DEFAULT_TOAST_PLACE.right) + Math.abs(bottom - DEFAULT_TOAST_PLACE.bottom);
      if (!best || hard < best.hard || (hard === best.hard && (covered < best.soft || (covered === best.soft && distance < best.distance)))) {
        best = { place, hard, soft: covered, distance };
      }
    }
  }
  return best;
}

/**
 * The place that covers no `avoid` box and the fewest `soft` ones, nearest the usual spot, at the usual width
 * or else a narrower one. Candidates: the usual spot, the left edge, left of / right of / above / below each
 * box. With no place free of `avoid` boxes the usual spot stays, so the stack never leaves the window.
 */
export function placeToasts(input: PlaceInput): ToastPlace {
  for (const width of [undefined, ...NARROW_TOAST_WIDTHS.filter((w) => w < input.size.width)]) {
    const best = bestAt(input, width);
    if (best && best.hard === 0) return best.place;
  }
  return DEFAULT_TOAST_PLACE;
}

/** How many `avoid` and `soft` boxes the stack covers at `place`. */
export function coverAt(place: ToastPlace, input: PlaceInput): { hard: number; soft: number } {
  const box = boxAt(place, input);
  return { hard: input.avoid.filter((b) => overlaps(box, b)).length, soft: (input.soft ?? []).filter((b) => overlaps(box, b)).length };
}

export const samePlace = (a: ToastPlace, b: ToastPlace) => a.right === b.right && a.bottom === b.bottom && a.width === b.width;

/**
 * Where the stack goes now, given where it is: it moves only when the new place covers strictly less, so it
 * does not hop around while it is read.
 */
export function nextToastPlace(current: ToastPlace, input: PlaceInput): ToastPlace {
  const best = placeToasts(input);
  if (samePlace(best, current)) return current;
  const now = coverAt(current, input);
  const then = coverAt(best, input);
  if (then.hard < now.hard || (then.hard === now.hard && then.soft < now.soft)) return best;
  return current;
}
