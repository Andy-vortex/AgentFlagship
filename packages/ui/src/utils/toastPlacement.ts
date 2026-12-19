// Where the toast stack (payroll toasts, the expansion note) sits so that it covers nothing the user works
// with: the 3D view's side panels (shop, arrange, wardrobe) reach down the right edge, dialogs sit in the
// middle and the message box at the bottom (these must never be covered: `avoid`); any other visible control
// (a toolbar button, a name tag, a link in the chat) is covered as little as possible (`soft`).
// Pure: the component measures the boxes, this picks the place.

export interface Box { left: number; top: number; right: number; bottom: number }

export interface ToastPlace {
  /** Distance of the stack's right edge from the window's right edge, px. */
  right: number;
  /** Distance of the stack's bottom edge from the window's bottom edge, px. */
  bottom: number;
}

/** The usual place: bottom right, above the message box (review round 3, N7). */
export const DEFAULT_TOAST_PLACE: ToastPlace = { right: 16, bottom: 144 };

/** Space kept free at the top for the top bar and the window and dock headers. */
const TOP_CLEAR = 96;
const GAP = 8;

const overlaps = (a: Box, b: Box) => a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;

export interface PlaceInput {
  viewport: { width: number; height: number };
  size: { width: number; height: number };
  /** Never covered (open panels, dialogs, the message box). */
  avoid: readonly Box[];
  /** Covered as little as possible (other controls on screen). */
  soft?: readonly Box[];
}

/**
 * The place that covers no `avoid` box and the fewest `soft` ones, nearest the usual spot. Candidates: the
 * usual spot, the left edge, left of / right of / above / below each box. With no place free of `avoid` boxes the usual spot stays,
 * so the stack never leaves the window.
 */
export function placeToasts(input: PlaceInput): ToastPlace {
  const { viewport: vw, size, avoid } = input;
  const soft = input.soft ?? [];
  const margin = DEFAULT_TOAST_PLACE.right;
  const all = [...avoid, ...soft];
  const rights = new Set<number>([margin, vw.width - margin - size.width]); // right edge, left edge
  const bottoms = new Set<number>([DEFAULT_TOAST_PLACE.bottom, margin]);
  for (const b of all) {
    rights.add(Math.round(vw.width - b.left + GAP)); // just left of it
    rights.add(Math.round(vw.width - b.right - GAP - size.width)); // just right of it
    bottoms.add(Math.round(vw.height - b.top + GAP)); // just above it
    bottoms.add(Math.round(vw.height - b.bottom - GAP - size.height)); // just below it
  }
  let best: { place: ToastPlace; score: [number, number, number] } | null = null;
  for (const bottom of bottoms) {
    for (const right of rights) {
      const box: Box = { left: vw.width - right - size.width, top: vw.height - bottom - size.height, right: vw.width - right, bottom: vw.height - bottom };
      if (right < margin || box.left < margin || box.top < TOP_CLEAR || box.bottom > vw.height - margin) continue;
      const hard = avoid.filter((b) => overlaps(box, b)).length;
      const covered = soft.filter((b) => overlaps(box, b)).length;
      const distance = Math.abs(right - DEFAULT_TOAST_PLACE.right) + Math.abs(bottom - DEFAULT_TOAST_PLACE.bottom);
      const score: [number, number, number] = [hard, covered, distance];
      if (!best || score[0] < best.score[0] || (score[0] === best.score[0] && (score[1] < best.score[1] || (score[1] === best.score[1] && score[2] < best.score[2])))) {
        best = { place: { right, bottom }, score };
      }
    }
  }
  return best && best.score[0] === 0 ? best.place : DEFAULT_TOAST_PLACE;
}

/** How many `avoid` and `soft` boxes the stack covers at `place`. */
export function coverAt(place: ToastPlace, input: PlaceInput): { hard: number; soft: number } {
  const { viewport: vw, size } = input;
  const box: Box = { left: vw.width - place.right - size.width, top: vw.height - place.bottom - size.height, right: vw.width - place.right, bottom: vw.height - place.bottom };
  return { hard: input.avoid.filter((b) => overlaps(box, b)).length, soft: (input.soft ?? []).filter((b) => overlaps(box, b)).length };
}

/**
 * Where the stack goes now, given where it is: it moves only when the new place covers strictly less, so it
 * does not hop around while it is read.
 */
export function nextToastPlace(current: ToastPlace, input: PlaceInput): ToastPlace {
  const best = placeToasts(input);
  const now = coverAt(current, input);
  const then = coverAt(best, input);
  if (then.hard < now.hard || (then.hard === now.hard && then.soft < now.soft)) return best;
  return current;
}
