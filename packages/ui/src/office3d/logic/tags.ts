// Name tags in screen space: move them apart so they never cover each other.
// Deterministic (same input, same output) and stable between frames: a tag keeps its previous lift
// while that still fits, and anchors are snapped to whole pixels so sub-pixel camera drift does not
// make tags hop.

export interface TagInput {
  id: string;
  /** Screen position of the point above the person's head, in CSS pixels of the view. */
  x: number;
  y: number;
  width: number;
  height: number;
  visible: boolean;
}

export interface TagPlacement {
  id: string;
  /** Top-left corner of the tag, in CSS pixels of the view. */
  left: number;
  top: number;
  /** How far the tag was lifted above its natural place (0 = right above the head). */
  lift: number;
  /** How far the tag was slid sideways from being centred over the head (positive = right). */
  shift: number;
  visible: boolean;
}

/** Where a tag sat last frame. A bare number is a lift with no sideways shift. */
export type PreviousTag = number | { lift: number; shift: number };

export interface TagLayoutOptions {
  viewWidth: number;
  viewHeight: number;
  /** Gap kept between two tags. */
  gap?: number;
  /** Margin kept from the edges of the view. */
  margin?: number;
  /** Previous placements by id, to keep tags where they were. */
  previous?: ReadonlyMap<string, PreviousTag>;
  /** Most whole-tag steps tried above (and then below) before giving up. */
  maxSteps?: number;
}

interface Rect { left: number; top: number; right: number; bottom: number }

function overlaps(a: Rect, b: Rect, gap: number): boolean {
  return a.left < b.right + gap && b.left < a.right + gap && a.top < b.bottom + gap && b.top < a.bottom + gap;
}

function prevOf(p: PreviousTag | undefined): { lift: number; shift: number } | null {
  if (p === undefined) return null;
  return typeof p === 'number' ? { lift: p, shift: 0 } : p;
}

/**
 * Places tags over their anchors so they never cover each other, moving each one as little as it can.
 * Tags are processed in a fixed order: tags that sat at their head last frame first, then lower on the
 * screen first (closer to the camera), then by id. Each tag keeps its place if nothing is in the way,
 * else its previous place if that still fits, else the cheapest free place among: slid sideways just
 * clear of a neighbour (up to 60% of its width), lifted just clear of a neighbour, or lifted by whole
 * tag heights; a sideways pixel costs less than a pixel of lift, so stems stay short.
 */
export function layoutTags(tags: readonly TagInput[], opts: TagLayoutOptions): TagPlacement[] {
  const gap = opts.gap ?? 4;
  const margin = opts.margin ?? 6;
  const maxSteps = opts.maxSteps ?? 8;
  const placed: Rect[] = [];
  const out = new Map<string, TagPlacement>();
  const liftRank = (id: string) => {
    const p = prevOf(opts.previous?.get(id));
    return p ? Math.abs(p.lift) + Math.abs(p.shift) : 0;
  };
  const order = tags
    .map(t => ({ ...t, x: Math.round(t.x), y: Math.round(t.y), width: Math.ceil(t.width), height: Math.ceil(t.height) }))
    .sort((a, b) => liftRank(a.id) - liftRank(b.id) || b.y - a.y || a.id.localeCompare(b.id));

  for (const t of order) {
    if (!t.visible) {
      out.set(t.id, { id: t.id, left: 0, top: 0, lift: 0, shift: 0, visible: false });
      continue;
    }
    const maxLeft = Math.max(margin, opts.viewWidth - margin - t.width);
    const centred = Math.min(maxLeft, Math.max(margin, t.x - t.width / 2));
    const baseTop = t.y - t.height;
    const rectAt = (lift: number, shift: number): Rect => {
      const left = Math.min(maxLeft, Math.max(margin, centred + shift));
      const top = baseTop - lift;
      return { left, top, right: left + t.width, bottom: top + t.height };
    };
    const fits = (r: Rect) => r.top >= margin && r.bottom <= opts.viewHeight - margin && !placed.some(p => overlaps(p, r, gap));

    // Candidate moves: exact sideways and upward moves that clear each tag already placed, and whole steps.
    const maxShift = Math.round(t.width * 0.6);
    const shifts = new Set<number>([0]);
    const lifts = new Set<number>([0]);
    const step = t.height + gap + 2;
    for (const p of placed) {
      const right = Math.ceil(p.right + gap - centred);
      const left = Math.floor(p.left - gap - (centred + t.width));
      if (Math.abs(right) <= maxShift) shifts.add(right);
      if (Math.abs(left) <= maxShift) shifts.add(left);
      const up = Math.ceil(baseTop + t.height - (p.top - gap));
      if (up > 0) lifts.add(up);
    }
    for (let i = 1; i <= maxSteps; i++) {
      lifts.add(i * step);
      lifts.add(-i * step);
    }
    const candidates: Array<{ lift: number; shift: number; cost: number }> = [];
    for (const lift of lifts) {
      for (const shift of shifts) candidates.push({ lift, shift, cost: Math.abs(shift) + 1.6 * Math.abs(lift) + (lift < 0 ? 1000 : 0) });
    }
    candidates.sort((a, b) => a.cost - b.cost || a.lift - b.lift || a.shift - b.shift);

    let choice: { lift: number; shift: number } | null = fits(rectAt(0, 0)) ? { lift: 0, shift: 0 } : null;
    const prev = prevOf(opts.previous?.get(t.id));
    if (!choice && prev && fits(rectAt(prev.lift, prev.shift))) choice = prev;
    if (!choice) choice = candidates.find(c => fits(rectAt(c.lift, c.shift))) ?? prev ?? { lift: 0, shift: 0 };
    const rect = rectAt(choice.lift, choice.shift);
    placed.push(rect);
    out.set(t.id, { id: t.id, left: rect.left, top: rect.top, lift: choice.lift, shift: Math.round(rect.left - centred), visible: true });
  }
  return tags.map(t => out.get(t.id)!);
}

/** True when no two visible placements overlap (used by tests and by a debug check). */
export function anyOverlap(placements: readonly TagPlacement[], sizes: ReadonlyMap<string, { width: number; height: number }>): boolean {
  const rects = placements.filter(p => p.visible).map(p => {
    const s = sizes.get(p.id)!;
    return { left: p.left, top: p.top, right: p.left + Math.ceil(s.width), bottom: p.top + Math.ceil(s.height) };
  });
  for (let i = 0; i < rects.length; i++) {
    for (let j = i + 1; j < rects.length; j++) if (overlaps(rects[i], rects[j], 0)) return true;
  }
  return false;
}
