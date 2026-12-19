// Name tags in screen space: move them apart so they never cover each other, the toolbar or the strip at the
// bottom. Deterministic (same input, same output) and stable between frames: a tag keeps its previous place
// while that still fits, and anchors are snapped to whole pixels so sub-pixel camera drift does not make
// tags hop.
//
// When the room is crowded (a narrow or short view, twenty people) a tag that has no free place at full size
// tries again as a short tag (name and state word on one line, logic in ui/TagLayer.tsx and office3d.css). A
// short tag that still finds no free place is laid over the other tags' lower line (the state line) and
// drawn above them (layer 1), but never over another tag's name row, a control (`obstacles`) or the edge of
// the view: every name stays readable. Only when even that is impossible does it go to the last resort,
// the cheapest place inside the view that is not on a control (it may then cover a name).

export interface TagInput {
  id: string;
  /** Screen position of the point above the person's head, in CSS pixels of the view. */
  x: number;
  y: number;
  width: number;
  height: number;
  visible: boolean;
  /** Size of the short form (one line); defaults to the full size. */
  compactWidth?: number;
  compactHeight?: number;
  /** Height of the name row from the top of the full tag; the part other tags may never cover. Default: all of it. */
  nameHeight?: number;
  /** Space kept free right above the tag (the payday coin float sits there). */
  reserveTop?: number;
}

export interface TagPlacement {
  id: string;
  /** Top-left corner of the tag (not of its reserved band), in CSS pixels of the view. */
  left: number;
  top: number;
  /** How far the tag was lifted above its natural place (0 = right above the head; negative = below). */
  lift: number;
  /** How far the tag was slid sideways from being centred over the head (positive = right). */
  shift: number;
  visible: boolean;
  /** Drawn in its short form. */
  compact: boolean;
  /** 0: covers nothing. 1: lies over other tags' state line (never their name) and is drawn above them. */
  layer: 0 | 1;
}

/** Where a tag sat last frame. A bare number is a lift with no sideways shift. */
export type PreviousTag = number | { lift: number; shift: number; compact?: boolean };

export interface Rect { left: number; top: number; right: number; bottom: number }

export interface TagLayoutOptions {
  viewWidth: number;
  viewHeight: number;
  /** Gap kept between two tags, and between a tag and an obstacle. */
  gap?: number;
  /** Margin kept from the edges of the view. */
  margin?: number;
  /** Previous placements by id, to keep tags where they were. */
  previous?: ReadonlyMap<string, PreviousTag>;
  /** Most whole-tag steps tried above (and then below) before giving up. */
  maxSteps?: number;
  /** Controls over the view (toolbar groups, the pending strip): no tag ever covers them. */
  obstacles?: readonly Rect[];
}

function overlaps(a: Rect, b: Rect, gap: number): boolean {
  return a.left < b.right + gap && b.left < a.right + gap && a.top < b.bottom + gap && b.top < a.bottom + gap;
}

function prevOf(p: PreviousTag | undefined): { lift: number; shift: number; compact: boolean } | null {
  if (p === undefined) return null;
  return typeof p === 'number' ? { lift: p, shift: 0, compact: false } : { lift: p.lift, shift: p.shift, compact: !!p.compact };
}

interface Placed { rect: Rect; name: Rect }
interface Move { lift: number; shift: number }

/**
 * Places tags over their anchors, moving each one as little as it can.
 * Tags are processed in a fixed order: tags that sat at their head last frame first, then lower on the
 * screen first (closer to the camera), then by id. Each tag keeps its place if nothing is in the way,
 * else its previous place if that still fits, else the cheapest free place among: slid sideways just
 * clear of a neighbour (up to 60% of its width), lifted just clear of a neighbour, or lifted by whole
 * tag heights; a sideways pixel costs less than a pixel of lift, so stems stay short. Then the same as a
 * short tag, then the overlay rules in the file comment.
 */
export function layoutTags(tags: readonly TagInput[], opts: TagLayoutOptions): TagPlacement[] {
  const gap = opts.gap ?? 4;
  const margin = opts.margin ?? 6;
  const maxSteps = opts.maxSteps ?? 8;
  const obstacles = opts.obstacles ?? [];
  const liftRank = (id: string) => {
    const p = prevOf(opts.previous?.get(id));
    return p ? Math.abs(p.lift) + Math.abs(p.shift) + (p.compact ? 1 : 0) : 0;
  };
  const order = tags
    .map(t => ({ ...t, x: Math.round(t.x), y: Math.round(t.y), width: Math.ceil(t.width), height: Math.ceil(t.height) }))
    .sort((a, b) => liftRank(a.id) - liftRank(b.id) || b.y - a.y || a.id.localeCompare(b.id));

  // First every tag at full size where it fits (short where it does not); when that leaves any tag without a
  // free place, the whole crowd again in the short form, and the run that covers less wins.
  const run = (allShort: boolean) => {
  const placed: Placed[] = [];
  const out = new Map<string, TagPlacement>();
  let covering = 0;
  for (const t of order) {
    if (!t.visible) {
      out.set(t.id, { id: t.id, left: 0, top: 0, lift: 0, shift: 0, visible: false, compact: false, layer: 0 });
      continue;
    }
    const reserve = Math.max(0, Math.ceil(t.reserveTop ?? 0));
    const prev = prevOf(opts.previous?.get(t.id));

    /** Everything about one size of the tag: where it can go and how it is checked. */
    const shape = (width: number, height: number, nameHeight: number) => {
      const maxLeft = Math.max(margin, opts.viewWidth - margin - width);
      const centred = Math.min(maxLeft, Math.max(margin, t.x - width / 2));
      const baseTop = t.y - height;
      const at = (m: Move) => {
        const left = Math.min(maxLeft, Math.max(margin, centred + m.shift));
        const top = baseTop - m.lift;
        // The tag itself, the tag with its reserved band, and the part no other tag may cover.
        return {
          tag: { left, top, right: left + width, bottom: top + height },
          box: { left, top: top - reserve, right: left + width, bottom: top + height },
          name: { left, top: top - reserve, right: left + width, bottom: top + Math.min(height, nameHeight) },
        };
      };
      const inView = (r: Rect) => r.top >= margin && r.bottom <= opts.viewHeight - margin;
      const clearOfControls = (r: Rect) => !obstacles.some(o => overlaps(o, r, gap));
      const free = (m: Move) => {
        const r = at(m).box;
        return inView(r) && clearOfControls(r) && !placed.some(p => overlaps(p.rect, r, gap));
      };
      // Over others' state lines only, never their names; its own name is on top (layer 1).
      const overLines = (m: Move) => {
        const r = at(m).box;
        return inView(r) && clearOfControls(r) && !placed.some(p => overlaps(p.name, r, 0));
      };
      const safe = (m: Move) => {
        const r = at(m).box;
        return inView(r) && clearOfControls(r);
      };
      // Candidate moves: exact sideways, upward and downward moves that clear each tag or control, and whole
      // steps. Built only when the tag cannot stay at its head or where it was.
      let candidates: Array<Move & { cost: number }> | null = null;
      const allCandidates = () => {
        if (candidates) return candidates;
        const maxShift = Math.round(width * 0.6);
        const shifts = new Set<number>([0]);
        const lifts = new Set<number>([0]);
        const step = height + gap + 2;
        for (const p of [...placed.map(q => q.rect), ...obstacles]) {
          const right = Math.ceil(p.right + gap - centred);
          const left = Math.floor(p.left - gap - (centred + width));
          if (Math.abs(right) <= maxShift) shifts.add(right);
          if (Math.abs(left) <= maxShift) shifts.add(left);
          const up = Math.ceil(baseTop + height - (p.top - gap));
          if (up > 0) lifts.add(up);
          const down = Math.floor(baseTop - reserve - (p.bottom + gap));
          if (down < 0) lifts.add(down);
        }
        for (let i = 1; i <= maxSteps; i++) {
          lifts.add(i * step);
          lifts.add(-i * step);
        }
        // Whole tag widths sideways too: in a crowd the free place is often a column over.
        for (let i = 1; i <= 3; i++) {
          shifts.add(i * (width + gap));
          shifts.add(-i * (width + gap));
        }
        const list: Array<Move & { cost: number }> = [];
        for (const lift of lifts) {
          for (const shift of shifts) list.push({ lift, shift, cost: Math.abs(shift) + 1.6 * Math.abs(lift) + (lift < 0 ? 1000 : 0) });
        }
        list.sort((a, b) => a.cost - b.cost || a.lift - b.lift || a.shift - b.shift);
        candidates = list;
        return list;
      };
      /** The tag at its head, else where it was, else the cheapest candidate that passes `ok`. */
      const pick = (ok: (m: Move) => boolean): Move | null => {
        if (ok({ lift: 0, shift: 0 })) return { lift: 0, shift: 0 };
        if (prev && ok(prev)) return { lift: prev.lift, shift: prev.shift };
        return allCandidates().find(ok) ?? null;
      };
      /** Every place in the view on a fine raster, nearest to the head first: for a crowd the moves above miss. */
      const scan = (ok: (m: Move) => boolean): Move | null => {
        let best: (Move & { cost: number }) | null = null;
        for (let top = margin + reserve; top + height <= opts.viewHeight - margin; top += 6) {
          for (let left = margin; left + width <= opts.viewWidth - margin; left += 8) {
            const m = { lift: baseTop - top, shift: left - centred };
            const cost = Math.abs(m.shift) + 1.6 * Math.abs(m.lift) + (m.lift < 0 ? 200 : 0);
            if (best && cost >= best.cost) continue;
            if (ok(m)) best = { ...m, cost };
          }
        }
        return best && { lift: best.lift, shift: best.shift };
      };
      return { at, centred, pick, scan, free, overLines, safe };
    };

    const full = shape(t.width, t.height, t.nameHeight ?? t.height);
    const cw = Math.ceil(t.compactWidth ?? t.width);
    const ch = Math.ceil(t.compactHeight ?? t.height);
    const short = shape(cw, ch, ch);
    let chosen: { s: typeof full; m: Move; compact: boolean; layer: 0 | 1 } | null = null;
    const tryWith = (s: typeof full, compact: boolean, layer: 0 | 1, ok: (m: Move) => boolean, wide = false) => {
      if (chosen) return;
      const m = wide ? s.scan(ok) : s.pick(ok);
      if (m) chosen = { s, m, compact, layer };
    };
    if (!allShort) tryWith(full, false, 0, full.free);
    tryWith(short, true, 0, short.free);
    if (allShort) tryWith(short, true, 0, short.free, true);
    tryWith(short, true, 1, short.overLines);
    if (allShort) tryWith(short, true, 1, short.overLines, true);
    tryWith(short, true, 1, short.safe);
    if (!chosen) {
      covering += 1000;
      out.set(t.id, { id: t.id, left: 0, top: 0, lift: 0, shift: 0, visible: false, compact: true, layer: 0 });
      continue;
    }
    const { s, m, compact, layer } = chosen as { s: typeof full; m: Move; compact: boolean; layer: 0 | 1 };
    if (layer) covering += 1;
    const r = s.at(m);
    placed.push({ rect: r.box, name: r.name });
    out.set(t.id, { id: t.id, left: r.tag.left, top: r.tag.top, lift: m.lift, shift: Math.round(r.tag.left - s.centred), visible: true, compact, layer });
  }
  return { placements: tags.map(t => out.get(t.id)!), covering };
  };
  const mixed = run(false);
  if (mixed.covering === 0) return mixed.placements;
  const short = run(true);
  return short.covering < mixed.covering ? short.placements : mixed.placements;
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
