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
  visible: boolean;
}

export interface TagLayoutOptions {
  viewWidth: number;
  viewHeight: number;
  /** Vertical gap kept between two tags. */
  gap?: number;
  /** Margin kept from the edges of the view. */
  margin?: number;
  /** Previous lifts by id, to keep tags where they were. */
  previous?: ReadonlyMap<string, number>;
  /** Most lifts tried above (and then below) before giving up. */
  maxSteps?: number;
}

interface Rect { left: number; top: number; right: number; bottom: number }

function overlaps(a: Rect, b: Rect, gap: number): boolean {
  return a.left < b.right + gap && b.left < a.right + gap && a.top < b.bottom + gap && b.top < a.bottom + gap;
}

/**
 * Places tags centred above their anchors. Tags are processed in a fixed order: smallest previous
 * lift first, then lower on the screen first (closer to the camera, so its tag stays at the head),
 * then by id. Each tag tries no lift, then its previous lift, then growing lifts upwards, then downwards.
 */
export function layoutTags(tags: readonly TagInput[], opts: TagLayoutOptions): TagPlacement[] {
  const gap = opts.gap ?? 4;
  const margin = opts.margin ?? 6;
  const maxSteps = opts.maxSteps ?? 8;
  const placed: Rect[] = [];
  const out = new Map<string, TagPlacement>();
  // Tags that sat at their head last frame are placed first, so two tags never swap places.
  const liftRank = (id: string) => Math.abs(opts.previous?.get(id) ?? 0);
  const order = tags
    .map(t => ({ ...t, x: Math.round(t.x), y: Math.round(t.y), width: Math.ceil(t.width), height: Math.ceil(t.height) }))
    .sort((a, b) => liftRank(a.id) - liftRank(b.id) || b.y - a.y || a.id.localeCompare(b.id));

  for (const t of order) {
    if (!t.visible) {
      out.set(t.id, { id: t.id, left: 0, top: 0, lift: 0, visible: false });
      continue;
    }
    const maxLeft = Math.max(margin, opts.viewWidth - margin - t.width);
    const left = Math.min(maxLeft, Math.max(margin, t.x - t.width / 2));
    const baseTop = t.y - t.height;
    // A few pixels of slack, so a lifted tag still fits when its person moves a little.
    const step = t.height + gap + 6;
    const rectAt = (lift: number): Rect => {
      const top = baseTop - lift;
      return { left, top, right: left + t.width, bottom: top + t.height };
    };
    const candidates: number[] = [0];
    const prev = opts.previous?.get(t.id);
    if (prev !== undefined && prev !== 0) candidates.push(prev);
    for (let i = 1; i <= maxSteps; i++) candidates.push(i * step);
    for (let i = 1; i <= maxSteps; i++) candidates.push(-i * step);
    let lift = 0;
    let found = false;
    for (const c of candidates) {
      const r = rectAt(c);
      if (r.top < margin || r.bottom > opts.viewHeight - margin) continue;
      if (!placed.some(p => overlaps(p, r, gap))) {
        lift = c;
        found = true;
        break;
      }
    }
    if (!found) lift = prev ?? 0;
    const rect = rectAt(lift);
    placed.push(rect);
    out.set(t.id, { id: t.id, left: rect.left, top: rect.top, lift, visible: true });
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
