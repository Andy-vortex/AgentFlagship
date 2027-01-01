// Name tags in screen space: keep them disjoint, off controls (toolbar, pending strip), inside the view
// margin, clear of other members' heads, close to their anchors, and within the 30% room coverage budget.
// Deterministic and stable across frames with size hysteresis so tags do not flicker near thresholds.
//
// Three sizes:
//   - 'full':    avatar + name + status + task line
//   - 'short':   avatar + name + status icon (one line)
//   - 'minimal': avatar + status icon circular badge (<= 32px)
//
// Urgent tags (focused by keyboard > selected > waitingUser/failed) resist degradation; normal tags degrade
// full -> short -> minimal when space, anchor distance, or room coverage requires it.

export type TagSize = 'full' | 'short' | 'minimal';

/** Priority levels for resisting degradation when space is tight. */
export const TAG_PRIORITY = {
  normal: 0,
  waiting: 1,
  selected: 2,
  active: 3,
} as const;

export type TagPriority = (typeof TAG_PRIORITY)[keyof typeof TAG_PRIORITY];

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
  /** Size of the minimal badge (<= 32px); defaults to the short size. */
  minimalWidth?: number;
  minimalHeight?: number;
  /** Height of the name row from the top of the full tag; the part other tags may never cover. Default: all of it. */
  nameHeight?: number;
  /** Space kept free right above the tag (the payday coin float sits there). */
  reserveTop?: number;
  /** Priority for keeping a tag larger: 0=normal, 1=waiting/error, 2=selected, 3=focused. */
  priority?: TagPriority;
  /** Where the head is drawn: while there is room no tag of any size covers it, their own included. */
  face?: Rect;
}

export interface TagLeader {
  x1: number;
  y1: number;
  x2: number;
  y2: number;
}

export interface TagPlacement {
  id: string;
  /** Top-left corner of the tag (not of its reserved band), in CSS pixels of the view. */
  left: number;
  top: number;
  /** Placed width and height of the tag in CSS pixels. */
  width: number;
  height: number;
  /** How far the tag was lifted above its natural place (0 = right above the head; negative = below). */
  lift: number;
  /** How far the tag was slid sideways from being centred over the head (positive = right). */
  shift: number;
  visible: boolean;
  /** Chosen display size. */
  size: TagSize;
  /** Drawn in a reduced form (short or minimal). Kept for compatibility. */
  compact: boolean;
  /** 0: normal layer. 1: elevated (focused, or fallback overlay above others' state line). */
  layer: 0 | 1;
  /** 1px leader line from tag center to anchor when center is > 28px from anchor (never for minimal). */
  leader: TagLeader | null;
}

/** Where a tag sat last frame. A bare number is a lift with no sideways shift. */
export type PreviousTag = number | { lift: number; shift: number; compact?: boolean; size?: TagSize };

export interface Rect { left: number; top: number; right: number; bottom: number }

export interface TagLayoutOptions {
  viewWidth: number;
  viewHeight: number;
  /** Gap kept between two tags, and between a tag and an obstacle. Default: 2. */
  gap?: number;
  /** Margin kept from all four edges of the view. Default: 8. */
  margin?: number;
  /** Previous placements by id, to keep tags where they were and apply size hysteresis. */
  previous?: ReadonlyMap<string, PreviousTag>;
  /** Most whole-tag steps tried above (and then below) before giving up. */
  maxSteps?: number;
  /** Controls over the view (toolbar rows, the pending strip): no tag ever covers them. */
  obstacles?: readonly Rect[];
  /** Projected bounding rectangle of the 3D room, used for the <= 30% coverage budget. */
  roomRect?: Rect;
  /** Maximum fraction of roomRect area that all visible tags may cover. Default: 0.30. */
  maxRoomCoverage?: number;
  /** Maximum distance from tag center to anchor per size before degrading. */
  maxAnchorDistance?: Partial<Record<TagSize, number>>;
  /**
   * Radius (CSS px) around each other member's head anchor that tags avoid.
   * Defaults to 16 when `roomRect` is provided (and 0 otherwise to preserve legacy no-room stacking).
   */
  headRadius?: number;
}

const DEFAULT_GAP = 2;
const DEFAULT_MARGIN = 8;
const DEFAULT_MAX_COVERAGE = 0.30;
const DEFAULT_HEAD_RADIUS = 16;
const ROOM_PAD_X = 20;
const ROOM_PAD_TOP = 28;
const ROOM_PAD_BOTTOM = 16;
const CROWD_NORMAL_THRESHOLD = 10;
const HYSTERESIS_COVERAGE_MARGIN = 0.08;
const LEADER_THRESHOLD = 28;
const DEFAULT_MAX_DIST: Record<TagSize, number> = { full: 96, short: 64, minimal: 24 };

/** How far a badge may go so that no head is covered. */
const FACE_DIST = 80;
/** Who waits for the user keeps their name, so it may go further; a line leads back to them. */
const FACE_DIST_URGENT = 150;
/** How often a layout is tried again for a head still covered, and how near a name has to be to make room for it. */
const FACE_ROUNDS = 6;
const FACE_NEAR = 200;

function isUrgent(priority: TagPriority): boolean {
  return priority >= TAG_PRIORITY.waiting;
}

/** True when rectangle `r` strictly enters the circle centered at `(cx, cy)` with `radius`. */
export function rectHitsCircle(r: Rect, cx: number, cy: number, radius: number): boolean {
  if (radius <= 0) return false;
  const closestX = cx < r.left ? r.left : cx > r.right ? r.right : cx;
  const closestY = cy < r.top ? r.top : cy > r.bottom ? r.bottom : cy;
  const dx = cx - closestX;
  const dy = cy - closestY;
  return dx * dx + dy * dy < radius * radius;
}

/**
 * Keepout rectangle for a member's head and face below their lifted tag anchor `(x, y)`.
 * Because TagLayer lifts `y` above the head top by HEAD_GAP (14px), the visible head/face extends
 * down to ~`y + headRadius * 3` (48px at the default 16px headRadius).
 */
export function headFaceRect(x: number, y: number, headRadius: number): Rect {
  return {
    left: x - headRadius,
    top: y,
    right: x + headRadius,
    bottom: y + headRadius * 3,
  };
}

/** Head, hair and hat below the anchor of TagProjector, in units of the room (measured on all the characters, sitting and standing). */
const HEAD = { side: 0.27, top: 0.08, bottom: 0.62 };

/** Where the head of somebody is drawn whose tag anchor is at `(x, y)`, `scale` pixels to the unit. */
export function headBox(x: number, y: number, scale: number): Rect {
  return { left: Math.floor(x - HEAD.side * scale), top: Math.floor(y + HEAD.top * scale), right: Math.ceil(x + HEAD.side * scale), bottom: Math.ceil(y + HEAD.bottom * scale) };
}

function overlaps(a: Rect, b: Rect, gap: number): boolean {
  return a.left < b.right + gap && b.left < a.right + gap && a.top < b.bottom + gap && b.top < a.bottom + gap;
}

function intersectionArea(a: Rect, b: Rect): number {
  const w = Math.min(a.right, b.right) - Math.max(a.left, b.left);
  const h = Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top);
  return w > 0 && h > 0 ? w * h : 0;
}

function rectOf(p: TagPlacement): Rect {
  return { left: p.left, top: p.top, right: p.left + p.width, bottom: p.top + p.height };
}

function rectArea(r: Rect): number {
  return Math.max(0, r.right - r.left) * Math.max(0, r.bottom - r.top);
}

/**
 * The place on screen of somebody shown from head to foot, below the top of their head at `(x, y)`: who is being dressed
 * is seen as large as the camera makes a person it looks at, and no tag may cover them.
 */
export function figureRect(head: { x: number; y: number }): Rect {
  return { left: head.x - 60, top: head.y, right: head.x + 60, bottom: head.y + 150 };
}

/** Fraction of `roomRect` area covered by visible placements (exact when placements are disjoint). */
export function roomCoverage(placements: readonly TagPlacement[], roomRect: Rect): number {
  const total = rectArea(roomRect);
  if (total <= 0) return 0;
  let covered = 0;
  for (const p of placements) {
    if (!p.visible) continue;
    covered += intersectionArea({ left: p.left, top: p.top, right: p.left + p.width, bottom: p.top + p.height }, roomRect);
  }
  return covered / total;
}

/**
 * Estimates the projected room bounding rectangle inside the usable canvas region between top and bottom
 * obstacles, used when WebGL does not supply an explicit room projection.
 */
export function estimateRoomRect(
  viewWidth: number,
  viewHeight: number,
  obstacles: readonly Rect[],
  margin = DEFAULT_MARGIN,
): Rect {
  const midY = viewHeight / 2;
  let topBound = margin;
  let bottomBound = viewHeight - margin;
  for (const o of obstacles) {
    if (o.bottom <= midY && o.bottom > topBound) topBound = o.bottom;
    else if (o.top >= midY && o.top < bottomBound) bottomBound = o.top;
  }
  const usableW = Math.max(40, viewWidth - margin * 2);
  const usableH = Math.max(40, bottomBound - topBound);
  const roomW = usableW * 0.8;
  const roomH = usableH * 0.65;
  const left = Math.round(margin + (usableW - roomW) / 2);
  const top = Math.round(topBound + (usableH - roomH) * 0.58);
  return {
    left,
    top,
    right: Math.round(left + roomW),
    bottom: Math.min(Math.round(bottomBound), Math.round(top + roomH)),
  };
}

function prevOf(p: PreviousTag | undefined): { lift: number; shift: number; size: TagSize } | null {
  if (p === undefined) return null;
  if (typeof p === 'number') return { lift: p, shift: 0, size: 'full' };
  const size: TagSize = p.size ?? (p.compact ? 'short' : 'full');
  return { lift: p.lift, shift: p.shift, size };
}

/** One layout; `stuck` is who found no place (only while the others stay where they were). */
interface Attempt { placements: TagPlacement[]; covering: number; coverage: number; stuck: NormTag | null }
interface Placed { rect: Rect; name: Rect }
interface Move { lift: number; shift: number }

interface NormTag {
  id: string;
  x: number;
  y: number;
  width: number;
  height: number;
  compactWidth: number;
  compactHeight: number;
  minimalWidth: number;
  minimalHeight: number;
  nameHeight: number;
  reserve: number;
  visible: boolean;
  priority: TagPriority;
  face?: Rect;
}

function dimsOf(t: NormTag, size: TagSize): { width: number; height: number; nameHeight: number } {
  if (size === 'full') return { width: t.width, height: t.height, nameHeight: t.nameHeight };
  if (size === 'short') return { width: t.compactWidth, height: t.compactHeight, nameHeight: t.compactHeight };
  return { width: t.minimalWidth, height: t.minimalHeight, nameHeight: t.minimalHeight };
}

function canShrink(t: NormTag, from: TagSize, to: TagSize): boolean {
  const a = dimsOf(t, from);
  const b = dimsOf(t, to);
  return b.width < a.width || b.height < a.height;
}

function sizeChain(t: NormTag, start: TagSize): TagSize[] {
  const chain: TagSize[] = [start];
  if (start === 'full' && canShrink(t, 'full', 'short')) chain.push('short');
  const last = chain[chain.length - 1];
  // Urgent members (focused, selected, waiting/error) stop at 'short' in the normal chain so they
  // always keep a readable name + status; only genuine space exhaustion (overflow) can fall back to minimal.
  if (!isUrgent(t.priority) && last !== 'minimal' && canShrink(t, last, 'minimal')) chain.push('minimal');
  return chain;
}

function leaderFor(
  left: number,
  top: number,
  width: number,
  height: number,
  anchorX: number,
  anchorY: number,
  size: TagSize,
): TagLeader | null {
  if (size === 'minimal') return null;
  const cx = left + width / 2;
  const cy = top + height / 2;
  if (Math.hypot(cx - anchorX, cy - anchorY) <= LEADER_THRESHOLD) return null;
  return { x1: Math.round(cx), y1: Math.round(cy), x2: anchorX, y2: anchorY };
}

const SIZE_RANK: Record<TagSize, number> = { full: 0, short: 1, minimal: 2 };

/**
 * Places tags over their anchors, moving each one as little as it can while keeping tags disjoint,
 * off controls, within the view margin, close to their anchors, and within the room coverage cap.
 */
export function layoutTags(tags: readonly TagInput[], opts: TagLayoutOptions): TagPlacement[] {
  const gap = opts.gap ?? DEFAULT_GAP;
  const margin = opts.margin ?? DEFAULT_MARGIN;
  const maxSteps = opts.maxSteps ?? 8;
  const obstacles = opts.obstacles ?? [];
  const roomRect = opts.roomRect;
  const maxCoverage = opts.maxRoomCoverage ?? DEFAULT_MAX_COVERAGE;
  const headRadius = opts.headRadius ?? (roomRect ? DEFAULT_HEAD_RADIUS : 0);
  const maxDist: Record<TagSize, number> = {
    full: opts.maxAnchorDistance?.full ?? DEFAULT_MAX_DIST.full,
    short: opts.maxAnchorDistance?.short ?? DEFAULT_MAX_DIST.short,
    minimal: opts.maxAnchorDistance?.minimal ?? DEFAULT_MAX_DIST.minimal,
  };

  const norm: NormTag[] = tags.map(t => {
    const width = Math.ceil(t.width);
    const height = Math.ceil(t.height);
    const compactWidth = Math.ceil(t.compactWidth ?? width);
    const compactHeight = Math.ceil(t.compactHeight ?? height);
    const minimalWidth = Math.ceil(t.minimalWidth ?? compactWidth);
    const minimalHeight = Math.ceil(t.minimalHeight ?? compactHeight);
    return {
      id: t.id,
      x: Math.round(t.x),
      y: Math.round(t.y),
      width,
      height,
      compactWidth,
      compactHeight,
      minimalWidth,
      minimalHeight,
      nameHeight: Math.ceil(t.nameHeight ?? height),
      reserve: Math.max(0, Math.ceil(t.reserveTop ?? 0)),
      visible: t.visible,
      priority: t.priority ?? TAG_PRIORITY.normal,
      face: t.face,
    };
  });

  const liftRank = (id: string) => {
    const p = prevOf(opts.previous?.get(id));
    return p ? SIZE_RANK[p.size] * 10000 + Math.abs(p.lift) + Math.abs(p.shift) : 0;
  };

  const baseOrder = [...norm].sort(
    (a, b) => b.priority - a.priority || b.y - a.y || a.id.localeCompare(b.id),
  );
  const order = [...norm].sort(
    (a, b) => b.priority - a.priority || liftRank(a.id) - liftRank(b.id) || b.y - a.y || a.id.localeCompare(b.id),
  );
  const heads = norm.filter(t => t.visible);
  const faces = heads.flatMap(t => t.face ?? []);
  const narrowRoom = roomRect
    ? opts.viewWidth <= 420
      || (roomRect.right - roomRect.left) < 320
      || (roomRect.bottom - roomRect.top) < 240
    : false;
  const padX = narrowRoom ? 0 : ROOM_PAD_X;
  const padTop = narrowRoom ? 0 : ROOM_PAD_TOP;
  const padBottom = narrowRoom ? 0 : ROOM_PAD_BOTTOM;
  const roomBounds: Rect | null = roomRect
    ? {
        left: Math.max(margin, roomRect.left - padX),
        top: Math.max(margin, roomRect.top - padTop),
        right: Math.min(opts.viewWidth - margin, roomRect.right + padX),
        bottom: Math.min(opts.viewHeight - margin, roomRect.bottom + padBottom),
      }
    : null;

  /** How far from its head a tag of this size may be so that no head is covered. */
  const reachOf = (t: NormTag, size: TagSize) =>
    size === 'minimal' ? FACE_DIST : size === 'short' && isUrgent(t.priority) ? FACE_DIST_URGENT : maxDist[size];
  /** Where the tags were in the last frame, beside where their people are now. */
  const was = faces.length === 0 ? [] : heads.flatMap(t => {
    const p = prevOf(opts.previous?.get(t.id));
    if (!p) return [];
    const { width, height } = dimsOf(t, p.size);
    const left = Math.min(Math.max(margin, opts.viewWidth - margin - width), Math.max(margin, t.x - width / 2) + p.shift);
    const top = t.y - height - p.lift;
    return [{ id: t.id, size: p.size, rect: { left, top: top - t.reserve, right: left + width, bottom: top + height } }];
  });

  /** Who is placed before the others: their tag had no place left where it covers nobody. */
  const first = new Set<string>();
  const attempt = (startSizes: ReadonlyMap<string, TagSize>, distScale = 1, allowWideScan = false, ignorePrev = false, stay = false): Attempt => {
    const placed: Placed[] = [];
    let keepFaces = false;
    const out = new Map<string, TagPlacement>();
    let covering = 0;

    const usual = ignorePrev ? baseOrder : order;
    // `stay`: two rounds, first who can keep the place of the last frame, then the few who cannot.
    const turns = first.size > 0 ? [...usual.filter(t => first.has(t.id)), ...usual.filter(t => !first.has(t.id))] : [...usual];
    const settled = turns.length;
    for (let turn = 0; turn < turns.length; turn++) {
      const t = turns[turn];
      if (!t.visible) {
        out.set(t.id, {
          id: t.id, left: 0, top: 0, width: 0, height: 0, lift: 0, shift: 0,
          visible: false, size: 'full', compact: false, layer: 0, leader: null,
        });
        continue;
      }
      const prev = ignorePrev ? null : prevOf(opts.previous?.get(t.id));
      const baseLayer: 0 | 1 = t.priority === TAG_PRIORITY.active ? 1 : 0;

      const shape = (size: TagSize) => {
        const { width, height, nameHeight } = dimsOf(t, size);
        const maxLeft = Math.max(margin, opts.viewWidth - margin - width);
        const centred = Math.min(maxLeft, Math.max(margin, t.x - width / 2));
        const baseTop = t.y - height;
        const limit = maxDist[size] * distScale;

        const at = (m: Move) => {
          const left = Math.min(maxLeft, Math.max(margin, centred + m.shift));
          const top = baseTop - m.lift;
          return {
            tag: { left, top, right: left + width, bottom: top + height },
            box: { left, top: top - t.reserve, right: left + width, bottom: top + height },
            name: { left, top: top - t.reserve, right: left + width, bottom: top + Math.min(height, nameHeight) },
          };
        };
        const inView = (r: Rect) =>
          r.left >= margin && r.right <= opts.viewWidth - margin && r.top >= margin && r.bottom <= opts.viewHeight - margin;
        const inRoom = (tagRect: Rect) =>
          !roomBounds
          || (tagRect.left >= roomBounds.left
            && tagRect.right <= roomBounds.right
            && tagRect.top >= roomBounds.top
            && tagRect.bottom <= roomBounds.bottom);
        const clearOfControls = (r: Rect) => !obstacles.some(o => overlaps(o, r, gap));
        const withinDist = (tagRect: Rect, maxD = limit) => {
          const cx = (tagRect.left + tagRect.right) / 2;
          const cy = (tagRect.top + tagRect.bottom) / 2;
          return Math.hypot(cx - t.x, cy - t.y) <= maxD;
        };
        const clearOfFaces = (tagRect: Rect) => !faces.some(f => overlaps(tagRect, f, 0));
        const clearOfOwnFace = (tagRect: Rect) =>
          headRadius <= 0 || size === 'minimal' || !overlaps(tagRect, headFaceRect(t.x, t.y, headRadius), 0);
        const clearOfHeads = (tagRect: Rect) => {
          if (headRadius <= 0) return true;
          // Non-minimal tags never drop below their own head anchor onto their own head/face.
          if (size !== 'minimal' && overlaps(tagRect, headFaceRect(t.x, t.y, headRadius), 0)) return false;
          for (let i = 0; i < heads.length; i++) {
            const h = heads[i];
            if (h.id === t.id) continue;
            if (rectHitsCircle(tagRect, h.x, h.y, headRadius)) return false;
            if (size !== 'minimal' && overlaps(tagRect, headFaceRect(h.x, h.y, headRadius), 0)) return false;
          }
          return true;
        };
        const free = (m: Move, checkDist: boolean, checkHeads = true, checkRoom = true, maxD = limit, checkOwnFace = false) => {
          const r = at(m);
          return inView(r.box)
            && (!keepFaces || clearOfFaces(r.tag))
            && (!checkRoom || inRoom(r.tag))
            && clearOfControls(r.box)
            && (!checkDist || withinDist(r.tag, maxD))
            && (!checkHeads || clearOfHeads(r.tag))
            && (!checkOwnFace || clearOfOwnFace(r.tag))
            && !placed.some(p => overlaps(p.rect, r.box, gap));
        };
        const overLines = (m: Move) => {
          const r = at(m).box;
          return inView(r) && clearOfControls(r) && !placed.some(p => overlaps(p.name, r, 0));
        };
        const safe = (m: Move) => {
          const r = at(m).box;
          return inView(r) && clearOfControls(r);
        };

        let candidates: Array<Move & { cost: number }> | null = null;
        const allCandidates = () => {
          if (candidates) return candidates;
          const maxShift = Math.max(Math.round(width * 0.75), 64);
          const shifts = new Set<number>([0]);
          const lifts = new Set<number>([0]);
          const step = height + gap + 2;
          if (roomBounds) {
            const fitRight = Math.floor(roomBounds.right - width - centred);
            const fitLeft = Math.ceil(roomBounds.left - centred);
            if (Math.abs(fitRight) <= maxShift) shifts.add(fitRight);
            if (Math.abs(fitLeft) <= maxShift) shifts.add(fitLeft);
            const fitTop = Math.floor(baseTop - roomBounds.top);
            if (fitTop > 0 && fitTop <= maxSteps * step) lifts.add(fitTop);
            const fitBottom = Math.ceil(baseTop + height - roomBounds.bottom);
            if (fitBottom > 0 && fitBottom <= maxSteps * step) lifts.add(fitBottom);
          }
          for (let i = 0; i < placed.length; i++) {
            const p = placed[i].rect;
            const right = Math.ceil(p.right + gap - centred);
            const left = Math.floor(p.left - gap - (centred + width));
            if (Math.abs(right) <= maxShift) shifts.add(right);
            if (Math.abs(left) <= maxShift) shifts.add(left);
            const up = Math.ceil(baseTop + height - (p.top - gap));
            if (up > 0 && up <= maxSteps * step) lifts.add(up);
            const down = Math.floor(baseTop - t.reserve - (p.bottom + gap));
            if (down < 0 && -down <= maxSteps * step) lifts.add(down);
          }
          for (let i = 0; i < obstacles.length; i++) {
            const p = obstacles[i];
            const right = Math.ceil(p.right + gap - centred);
            const left = Math.floor(p.left - gap - (centred + width));
            if (Math.abs(right) <= maxShift) shifts.add(right);
            if (Math.abs(left) <= maxShift) shifts.add(left);
            const up = Math.ceil(baseTop + height - (p.top - gap));
            if (up > 0) lifts.add(up);
            const down = Math.floor(baseTop - t.reserve - (p.bottom + gap));
            if (down < 0) lifts.add(down);
          }
          for (const f of faces) {
            const right = Math.ceil(f.right - centred);
            const left = Math.floor(f.left - (centred + width));
            if (Math.abs(right) <= maxShift) shifts.add(right);
            if (Math.abs(left) <= maxShift) shifts.add(left);
            const up = Math.ceil(baseTop + height - f.top);
            if (up > 0 && up <= maxSteps * step) lifts.add(up);
            const down = Math.floor(baseTop - f.bottom);
            if (down < 0 && -down <= maxSteps * step) lifts.add(down);
          }
          if (headRadius > 0) {
            const reachX = width + limit + headRadius;
            const reachY = height + limit + headRadius * 2;
            for (let i = 0; i < heads.length; i++) {
              const h = heads[i];
              if (h.id === t.id) continue;
              if (Math.abs(h.x - t.x) > reachX || Math.abs(h.y - t.y) > reachY) continue;
              const right = Math.ceil(h.x + headRadius - centred);
              const left = Math.floor(h.x - headRadius - (centred + width));
              if (Math.abs(right) <= maxShift) shifts.add(right);
              if (Math.abs(left) <= maxShift) shifts.add(left);
              const up = Math.ceil(baseTop + height - (h.y - headRadius));
              if (up > 0 && up <= maxSteps * step) lifts.add(up);
              const down = Math.floor(baseTop - (h.y + headRadius * 3));
              if (down < 0 && -down <= maxSteps * step) lifts.add(down);
            }
          }
          for (let i = 1; i <= maxSteps; i++) {
            lifts.add(i * step);
            lifts.add(-i * step);
          }
          for (let i = 1; i <= 2; i++) {
            shifts.add(i * (width + gap));
            shifts.add(-i * (width + gap));
          }
          // Generate pure-axis moves plus bounded combinations (avoids O(n^2) candidate blowup).
          const list: Array<Move & { cost: number }> = [];
          const seen = new Set<number>();
          const push = (lift: number, shift: number) => {
            const key = (lift + 8192) * 16384 + (shift + 8192);
            if (seen.has(key)) return;
            seen.add(key);
            list.push({ lift, shift, cost: Math.abs(shift) + 1.6 * Math.abs(lift) + (lift < 0 ? 500 : 0) });
          };
          for (const shift of shifts) push(0, shift);
          for (const lift of lifts) push(lift, 0);
          const sortedShifts = [...shifts].sort((a, b) => Math.abs(a) - Math.abs(b)).slice(0, 8);
          const sortedLifts = [...lifts].sort((a, b) => Math.abs(a) - Math.abs(b)).slice(0, 10);
          for (const lift of sortedLifts) {
            for (const shift of sortedShifts) push(lift, shift);
          }
          list.sort((a, b) => a.cost - b.cost || a.lift - b.lift || a.shift - b.shift);
          candidates = list;
          return list;
        };

        const pick = (ok: (m: Move) => boolean): Move | null => {
          if (ok({ lift: 0, shift: 0 })) return { lift: 0, shift: 0 };
          if (prev && prev.size === size && ok(prev)) return { lift: prev.lift, shift: prev.shift };
          return allCandidates().find(ok) ?? null;
        };

        const scan = (ok: (m: Move) => boolean, bounded: boolean, insideRoom = false, reach = limit): Move | null => {
          const rTop = insideRoom && roomBounds ? roomBounds.top : margin;
          const rBottom = insideRoom && roomBounds ? roomBounds.bottom : opts.viewHeight - margin;
          const rLeft = insideRoom && roomBounds ? roomBounds.left : margin;
          const rRight = insideRoom && roomBounds ? roomBounds.right : opts.viewWidth - margin;
          const minTop = bounded ? Math.max(rTop + t.reserve, Math.floor(t.y - reach - height)) : rTop + t.reserve;
          const maxTop = bounded ? Math.min(rBottom - height, Math.ceil(t.y + reach)) : rBottom - height;
          const minLeft = bounded ? Math.max(rLeft, Math.floor(t.x - reach - width)) : rLeft;
          const maxL = bounded ? Math.min(rRight - width, Math.ceil(t.x + reach)) : rRight - width;
          const stepY = bounded || insideRoom ? 8 : 10;
          const stepX = bounded || insideRoom ? 10 : 12;
          let best: (Move & { cost: number }) | null = null;
          for (let top = minTop; top <= maxTop; top += stepY) {
            for (let left = minLeft; left <= maxL; left += stepX) {
              const m = { lift: baseTop - top, shift: left - centred };
              const cost = Math.abs(m.shift) + 1.6 * Math.abs(m.lift) + (m.lift < 0 ? 200 : 0);
              if (best && cost >= best.cost) continue;
              if (ok(m)) best = { ...m, cost };
            }
          }
          return best && { lift: best.lift, shift: best.shift };
        };

        return { size, width, height, at, centred, pick, scan, free, overLines, safe };
      };

      const start = startSizes.get(t.id) ?? 'full';
      const urgent = isUrgent(t.priority);
      const chain = sizeChain(t, start);
      let chosen: { s: ReturnType<typeof shape>; m: Move; layer: 0 | 1 } | null = null;

      if (stay && turn < settled) {
        keepFaces = true;
        // Back above the head in the wanted size as soon as that is in nobody's way, or where it was.
        const home = shape(start);
        const homeBox = home.at({ lift: 0, shift: 0 }).box;
        if (home.free({ lift: 0, shift: 0 }, true, false) && !was.some(o => o.id !== t.id && overlaps(o.rect, homeBox, gap))) {
          chosen = { s: home, m: { lift: 0, shift: 0 }, layer: baseLayer };
        } else if (prev && (prev.size !== 'minimal' || !urgent) && (prev.size === 'full' || t.priority !== TAG_PRIORITY.active) && SIZE_RANK[prev.size] >= SIZE_RANK[start]) {
          const s = shape(prev.size);
          if (s.free(prev, true, false, true, reachOf(t, prev.size))) chosen = { s, m: { lift: prev.lift, shift: prev.shift }, layer: baseLayer };
        }
        keepFaces = false;
        if (!chosen) {
          turns.push(t);
          continue;
        }
      }

      // Pass 0: where no head is covered at all, the smallest size a little further off if need be.
      // Heads are what this layout is about; the passes below give that up when there is no such place.
      if (faces.length > 0) {
        keepFaces = true;
        for (let idx = 0; idx < chain.length && !chosen; idx++) {
          const s = shape(chain[idx]);
          const far = reachOf(t, chain[idx]);
          const m = s.pick(mv => s.free(mv, true, false, true, far * distScale))
            ?? (idx === chain.length - 1 ? s.scan(mv => s.free(mv, true, false, true, far * distScale), true, false, far * distScale) : null);
          if (m) chosen = { s, m, layer: baseLayer };
        }
        keepFaces = false;
        if (!chosen && stay) return { placements: [], covering: Infinity, coverage: 1, stuck: t };
      }

      // Pass 1: try each size in the chain, keeping tags inside roomBounds, clear of heads/faces,
      // and within maxAnchorDistance.
      for (let idx = 0; idx < chain.length && !chosen; idx++) {
        const sz = chain[idx];
        const s = shape(sz);
        const isLast = idx === chain.length - 1;
        let m = s.pick(mv => s.free(mv, !isLast || headRadius > 0 || !!roomBounds, true, true));
        if (!m && sz === 'short' && !urgent && heads.length <= 8) {
          // In small/medium groups (e.g. 7-person mode), try scanning within short and full anchor
          // distance inside roomBounds before dropping a member to a nameless minimal badge.
          const expandedDist = Math.max(maxDist.full, maxDist.short) * distScale;
          m = s.scan(mv => s.free(mv, true, true, true), true)
            ?? s.pick(mv => s.free(mv, true, true, true, expandedDist))
            ?? s.scan(mv => s.free(mv, true, true, true, expandedDist), true);
        }
        if (!m && isLast && urgent) {
          // Urgent members keep at least 'short': relax distance up to full limit, then relax other-head
          // keepout (while still protecting own face), then roomBounds, before ever falling back to minimal.
          const expandedDist = Math.max(maxDist.full, maxDist[sz]) * distScale;
          m = s.pick(mv => s.free(mv, true, true, true, expandedDist))
            ?? s.pick(mv => s.free(mv, true, false, true, maxDist[sz] * distScale, true))
            ?? s.pick(mv => s.free(mv, true, false, true, expandedDist, true))
            ?? s.pick(mv => s.free(mv, false, false, true, expandedDist, true))
            ?? (narrowRoom ? s.scan(mv => s.free(mv, false, false, true, expandedDist, true), false, true) : null)
            ?? (narrowRoom ? null : s.pick(mv => s.free(mv, false, false, false, expandedDist, true)))
            ?? (narrowRoom ? null : s.pick(mv => s.free(mv, false, false, false)))
            ?? (narrowRoom ? null : s.scan(mv => s.free(mv, false, false, false), false));
        } else if (!m && isLast && headRadius > 0) {
          // Normal minimal badge that cannot clear surrounding heads within anchor distance keeps its natural place.
          m = s.pick(mv => s.free(mv, true, false, true))
            ?? (narrowRoom ? s.scan(mv => s.free(mv, false, false, true), false, true) : null)
            ?? (narrowRoom ? null : s.pick(mv => s.free(mv, true, false, false)));
        }
        if (m) chosen = { s, m, layer: baseLayer };
      }

      // Pass 2: if urgent overflow exhausted all space for 'short', allow falling back to 'minimal' for
      // lower-order urgent tags; for normal tags, try smallest size without distance/room caps.
      const fallbackSize: TagSize = urgent && canShrink(t, chain[chain.length - 1], 'minimal')
        ? 'minimal'
        : chain[chain.length - 1];
      const smallest = shape(fallbackSize);
      if (!chosen) {
        const m = smallest.pick(mv => smallest.free(mv, false, true, true))
          ?? smallest.pick(mv => smallest.free(mv, false, false, true))
          ?? (narrowRoom ? smallest.scan(mv => smallest.free(mv, false, false, true), false, true) : null)
          ?? smallest.pick(mv => smallest.free(mv, false, true, false))
          ?? smallest.pick(mv => smallest.free(mv, false, false, false))
          ?? smallest.scan(mv => smallest.free(mv, false, false, false), false);
        if (m) chosen = { s: smallest, m, layer: baseLayer };
      }

      // Pass 3: extreme fallback when even non-overlapping placement is impossible (e.g. tiny view without minimalWidth).
      if (!chosen) {
        const m = smallest.pick(smallest.overLines)
          ?? (allowWideScan ? smallest.scan(smallest.overLines, false) : null)
          ?? smallest.pick(smallest.safe);
        if (m) chosen = { s: smallest, m, layer: 1 };
      }

      if (!chosen) {
        covering += 1000;
        out.set(t.id, {
          id: t.id, left: 0, top: 0, width: 0, height: 0, lift: 0, shift: 0,
          visible: false, size: smallest.size, compact: smallest.size !== 'full', layer: 0, leader: null,
        });
        continue;
      }

      const { s, m, layer } = chosen;
      if (layer === 1 && baseLayer === 0) covering += 1;
      const r = s.at(m);
      placed.push({ rect: r.box, name: r.name });
      out.set(t.id, {
        id: t.id,
        left: r.tag.left,
        top: r.tag.top,
        width: s.width,
        height: s.height,
        lift: m.lift,
        shift: Math.round(r.tag.left - s.centred),
        visible: true,
        size: s.size,
        compact: s.size !== 'full',
        layer,
        leader: leaderFor(r.tag.left, r.tag.top, s.width, s.height, t.x, t.y, s.size),
      });
    }

    const placements = tags.map(t => out.get(t.id)!);
    const coverage = roomRect ? roomCoverage(placements, roomRect) : 0;
    return { placements, covering, coverage, stuck: null };
  };

  // Determine initial desired sizes with hysteresis.
  const allFull = new Map<string, TagSize>(norm.map(t => [t.id, 'full']));
  const rArea = roomRect ? rectArea(roomRect) : 0;
  let normalCount = 0;
  let fullArea = 0;
  for (const t of norm) {
    if (!t.visible) continue;
    fullArea += t.width * t.height;
    if (t.priority === TAG_PRIORITY.normal) normalCount++;
  }
  const crowdedNormals = !!roomRect && normalCount >= CROWD_NORMAL_THRESHOLD && rArea > 0 && fullArea > maxCoverage * rArea;

  // While people walk about everybody else's tag stays where it is, as long as that covers no head.
  if (was.length === heads.length && was.length > 0) {
    const wanted = new Map<string, TagSize>(norm.map(t => [t.id, crowdedNormals && t.priority === TAG_PRIORITY.normal ? 'minimal' : 'full']));
    const before = new Map(was.map(w => [w.id, w]));
    for (let round = 0; round < FACE_ROUNDS; round++) {
      const same = attempt(wanted, 1, false, false, true);
      if (same.covering === 0 && (!roomRect || same.coverage <= maxCoverage)) return same.placements;
      const { stuck } = same;
      if (!stuck) break;
      // The names around who found no place get shorter and make room.
      let shorter = false;
      for (const t of norm) {
        const box = before.get(t.id);
        if (!box || t.priority !== TAG_PRIORITY.normal || Math.hypot((box.rect.left + box.rect.right) / 2 - stuck.x, (box.rect.top + box.rect.bottom) / 2 - stuck.y) >= FACE_NEAR) continue;
        const now = SIZE_RANK[box.size] > SIZE_RANK[wanted.get(t.id)!] ? box.size : wanted.get(t.id)!;
        const next = now === 'full' && canShrink(t, 'full', 'short') ? 'short' : 'minimal';
        if (now === 'minimal' || !canShrink(t, now, next)) continue;
        wanted.set(t.id, next);
        shorter = true;
      }
      if (!shorter) break;
    }
  }

  const degradedPrevCount = norm.filter(t => {
    if (!t.visible || t.priority === TAG_PRIORITY.active) return false;
    const p = prevOf(opts.previous?.get(t.id));
    return p !== null && p.size !== 'full';
  }).length;

  const startSizes = new Map<string, TagSize>(allFull);
  if (degradedPrevCount > 0) {
    // Only upgrade everything back to full when there is comfortable margin below the coverage ceiling
    // and every tag fits within 85% of its anchor distance limit. Quick O(n) area pre-check skips
    // the full probe when full tags obviously cannot fit inside the hysteresis room budget.
    const upgradeCap = Math.max(0.05, maxCoverage - HYSTERESIS_COVERAGE_MARGIN);
    let canPossiblyUpgrade = true;
    if (roomRect) {
      let fullAreaInRoom = 0;
      for (const t of norm) {
        if (!t.visible) continue;
        if (t.x >= roomRect.left && t.x <= roomRect.right && t.y >= roomRect.top && t.y <= roomRect.bottom) {
          fullAreaInRoom += t.width * t.height;
        }
      }
      if (rArea > 0 && fullAreaInRoom > upgradeCap * rArea * 1.25) canPossiblyUpgrade = false;
    }
    if (canPossiblyUpgrade) {
      const probe = attempt(allFull, 0.85, false);
      const allStayedFull = probe.placements.every(p => !p.visible || p.size === 'full');
      if (probe.covering === 0 && allStayedFull && (!roomRect || probe.coverage <= upgradeCap)) {
        return probe.placements;
      }
    }

    // Keep previously degraded tags at their previous size to prevent threshold jitter,
    // EXCEPT when the viewport/room grew enough that the previous crowd degradation no longer applies
    // (e.g. transitioning from a small floating window to 1024-max where normal tags were locked at minimal).
    let prevNormalMinimal = 0;
    let prevNormalShort = 0;
    let prevUrgentDegraded = 0;
    for (const t of norm) {
      if (!t.visible) continue;
      const p = prevOf(opts.previous?.get(t.id));
      if (!p) continue;
      if (t.priority === TAG_PRIORITY.normal) {
        if (p.size === 'minimal') prevNormalMinimal++;
        else if (p.size === 'short') prevNormalShort++;
      } else if (t.priority !== TAG_PRIORITY.active && p.size !== 'full') {
        prevUrgentDegraded++;
      }
    }

    const shouldReevaluateFresh = (!crowdedNormals && prevNormalMinimal > 0)
      || (prevUrgentDegraded > 0 && rArea > 0 && norm.some(t => {
        const p = prevOf(opts.previous?.get(t.id));
        return t.visible && isUrgent(t.priority) && p !== null && p.size !== 'full';
      }) && (() => {
        // Only unlock urgent tags when a fresh layout actually places more urgent tags as full without
        // violating the coverage cap (prevents jitter in steady 19<->20 crowded views).
        const probeUrgent = new Map<string, TagSize>(allFull);
        for (const t of norm) {
          if (t.priority === TAG_PRIORITY.normal) {
            const p = prevOf(opts.previous?.get(t.id));
            if (p) probeUrgent.set(t.id, p.size);
          }
        }
        const probe = attempt(probeUrgent, 0.85, false);
        const upgradedUrgent = probe.placements.filter(p => {
          const t = norm.find(x => x.id === p.id)!;
          return p.visible && isUrgent(t.priority) && p.size === 'full';
        }).length;
        const prevFullUrgent = norm.filter(t => {
          const p = prevOf(opts.previous?.get(t.id));
          return t.visible && isUrgent(t.priority) && (p === null || p.size === 'full');
        }).length;
        return probe.covering === 0 && probe.coverage <= maxCoverage && upgradedUrgent > prevFullUrgent;
      })());

    const resetFromCrowd = shouldReevaluateFresh && !crowdedNormals && prevNormalMinimal > 0;
    if (resetFromCrowd) {
      // Viewport grew out of crowd mode: re-evaluate cleanly from allFull without stale small-window locks.
      for (const t of norm) startSizes.set(t.id, 'full');
    } else {
      const defaultNewNormal: TagSize = prevNormalMinimal > prevNormalShort ? 'minimal' : prevNormalShort > 0 ? 'short' : 'full';
      for (const t of norm) {
        if (t.priority === TAG_PRIORITY.active) {
          startSizes.set(t.id, 'full');
          continue;
        }
        if (shouldReevaluateFresh && isUrgent(t.priority)) {
          startSizes.set(t.id, 'full');
          continue;
        }
        const p = prevOf(opts.previous?.get(t.id));
        if (p) startSizes.set(t.id, isUrgent(t.priority) && p.size === 'minimal' ? 'short' : p.size);
        else if (t.priority === TAG_PRIORITY.normal) startSizes.set(t.id, defaultNewNormal);
      }
    }
    if (resetFromCrowd) {
      const freshRes = attempt(startSizes, 1, false, true);
      if (roomRect && freshRes.coverage > maxCoverage) {
        // Fall through to standard coverage degradation below if needed.
        const freshSizes = new Map<string, TagSize>(freshRes.placements.map(p => [p.id, p.size]));
        for (const [id, sz] of freshSizes) startSizes.set(id, sz);
      } else {
        return freshRes.placements;
      }
    }
  }

  let res = attempt(startSizes, 1, false);

  // If room coverage exceeds budget (or a large crowd's full tags exceed the room budget),
  // progressively degrade normal tags (full -> short -> minimal), then lower-priority urgent tags
  // (full -> short), never degrading focused tags.
  if (roomRect) {
    const byId = new Map(norm.map(t => [t.id, t]));
    const sizes = new Map<string, TagSize>(res.placements.map(p => [p.id, p.size]));
    if (crowdedNormals) {
      let changed = false;
      for (const p of res.placements) {
        if (!p.visible || p.size === 'minimal') continue;
        const t = byId.get(p.id)!;
        if (t.priority === TAG_PRIORITY.normal && canShrink(t, p.size, 'minimal')) {
          sizes.set(p.id, 'minimal');
          changed = true;
        }
      }
      if (changed) {
        res = attempt(sizes, 1, false);
        for (const p of res.placements) if (p.visible) sizes.set(p.id, p.size);
      }
    }

    if (res.coverage > maxCoverage) {
      const degradeGroup = (priorities: readonly TagPriority[], to: TagSize, allAtOnce = false) => {
        if (res.coverage <= maxCoverage) return;
        const toRank = SIZE_RANK[to];
        const candidates = res.placements
          .filter(p => {
            if (!p.visible || SIZE_RANK[p.size] >= toRank) return false;
            const t = byId.get(p.id)!;
            return priorities.includes(t.priority) && canShrink(t, p.size, to);
          })
          .map(p => {
            const t = byId.get(p.id)!;
            const overlap = intersectionArea(
              { left: p.left, top: p.top, right: p.left + p.width, bottom: p.top + p.height },
              roomRect,
            );
            const fromDims = dimsOf(t, p.size);
            const toDims = dimsOf(t, to);
            const ratio = 1 - (toDims.width * toDims.height) / Math.max(1, fromDims.width * fromDims.height);
            return { id: p.id, priority: t.priority, overlap, saving: Math.max(1, overlap * ratio) };
          })
          .filter(c => allAtOnce || c.overlap > 0)
          .sort((a, b) => a.priority - b.priority || b.overlap - a.overlap || a.id.localeCompare(b.id));

        if (candidates.length === 0) return;

        if (allAtOnce) {
          for (const c of candidates) sizes.set(c.id, to);
          res = attempt(sizes, 1, false);
          for (const p of res.placements) if (p.visible) sizes.set(p.id, p.size);
          return;
        }

        // First try degrading just enough tags to cover the excess area (keeps more full tags in wide views).
        const excess = (res.coverage - maxCoverage) * rArea;
        let saved = 0;
        let changed = false;
        for (const c of candidates) {
          sizes.set(c.id, to);
          saved += c.saving;
          changed = true;
          if (saved >= excess * 1.15) break;
        }
        if (changed) {
          res = attempt(sizes, 1, false);
          for (const p of res.placements) if (p.visible) sizes.set(p.id, p.size);
        }

        // If still over budget, degrade all remaining tags in this priority group at once.
        if (res.coverage > maxCoverage) {
          let more = false;
          for (const p of res.placements) {
            if (!p.visible || SIZE_RANK[p.size] >= toRank) continue;
            const t = byId.get(p.id)!;
            if (priorities.includes(t.priority) && canShrink(t, p.size, to)) {
              sizes.set(p.id, to);
              more = true;
            }
          }
          if (more) {
            res = attempt(sizes, 1, false);
            for (const p of res.placements) if (p.visible) sizes.set(p.id, p.size);
          }
        }
      };

      degradeGroup([TAG_PRIORITY.normal], 'short', false);
      degradeGroup([TAG_PRIORITY.normal], 'minimal', true);
      degradeGroup([TAG_PRIORITY.waiting], 'short', false);
      degradeGroup([TAG_PRIORITY.selected], 'short', false);
    }
  }

  // A tag still over somebody's head: it chooses before the others, and the names around it make room.
  if (faces.length > 0) {
    const over = (list: readonly TagPlacement[]) => list.filter(p => p.visible && faces.some(f => intersectionArea(rectOf(p), f) > 0));
    const sizes = new Map<string, TagSize>(res.placements.map(p => [p.id, p.size]));
    let left = over(res.placements);
    let now = left;
    for (let round = 0; round < FACE_ROUNDS && now.length > 0; round++) {
      for (const p of now) first.add(p.id);
      if (round > 0) {
        for (const t of norm) {
          const size = sizes.get(t.id)!;
          if (t.priority !== TAG_PRIORITY.normal || size === 'minimal' || !now.some(p => Math.hypot(p.left + p.width / 2 - t.x, p.top + p.height / 2 - t.y) < FACE_NEAR)) continue;
          sizes.set(t.id, size === 'full' && canShrink(t, 'full', 'short') ? 'short' : canShrink(t, size, 'minimal') ? 'minimal' : size);
        }
      }
      const last = round === FACE_ROUNDS - 1;
      if (last) for (const t of norm) if (t.priority === TAG_PRIORITY.normal && canShrink(t, sizes.get(t.id)!, 'minimal')) sizes.set(t.id, 'minimal');
      const next = attempt(sizes, 1, false, last);
      now = over(next.placements);
      if (now.length < left.length && next.covering <= res.covering && (!roomRect || next.coverage <= Math.max(maxCoverage, res.coverage))) {
        res = next;
        left = now;
      }
    }
    first.clear();
  }

  // Fallback when no minimal size was provided and tags still had to overlay (preserves legacy crowd behaviour).
  if (res.covering > 0) {
    const allShort = new Map<string, TagSize>(
      norm.map(t => [t.id, t.priority === TAG_PRIORITY.active ? 'full' : 'short']),
    );
    const alt = attempt(allShort, 1, true);
    if (alt.covering < res.covering && (!roomRect || alt.coverage <= maxCoverage || alt.coverage < res.coverage)) {
      res = alt;
    }
  }

  return res.placements;
}

/** True when no two visible placements overlap (used by tests and by a debug check). */
export function anyOverlap(
  placements: readonly TagPlacement[],
  sizes?: ReadonlyMap<string, { width: number; height: number }>,
  gap = 0,
): boolean {
  const rects = placements.filter(p => p.visible).map(p => {
    const s = sizes?.get(p.id);
    const w = s ? Math.ceil(s.width) : p.width;
    const h = s ? Math.ceil(s.height) : p.height;
    return { left: p.left, top: p.top, right: p.left + w, bottom: p.top + h };
  });
  for (let i = 0; i < rects.length; i++) {
    for (let j = i + 1; j < rects.length; j++) if (overlaps(rects[i], rects[j], gap)) return true;
  }
  return false;
}

/**
 * Where the whole tag of the hovered member is drawn: always over all of `rest`, the place their own tag keeps
 * meanwhile, and as far as that allows inside the view and off the controls. It grows upwards, away from the face,
 * or `down` where something sits right above the tag.
 */
export function raisedPlace(
  rest: { left: number; top: number; width: number; height: number },
  size: { width: number; height: number },
  opts: { viewWidth: number; viewHeight: number; obstacles?: readonly Rect[]; margin?: number; down?: boolean },
): { left: number; top: number } {
  const margin = opts.margin ?? DEFAULT_MARGIN;
  // From the lowest to the highest start that covers `at`..`at + length` within the margins; in a view too small, one that covers.
  const range = (at: number, length: number, whole: number, view: number): [number, number] => {
    const least = Math.min(at, at + length - whole);
    const low = Math.max(least, margin);
    const high = Math.min(at, view - margin - whole);
    if (low <= high) return [low, high];
    const start = Math.max(least, Math.min(at, margin));
    return [start, start];
  };
  const [left, right] = range(rest.left, rest.width, size.width, opts.viewWidth);
  const [up, down] = range(rest.top, rest.height, size.height, opts.viewHeight);
  const middle = Math.min(right, Math.max(left, Math.round(rest.left + (rest.width - size.width) / 2)));
  const tries = (opts.down ? [down, up] : [up, down]).flatMap(y => [middle, left, right].map(x => ({ left: x, top: y })));
  const clear = (p: { left: number; top: number }) => !opts.obstacles?.some(o =>
    overlaps(o, { left: p.left, top: p.top, right: p.left + size.width, bottom: p.top + size.height }, 0));
  return tries.find(clear) ?? tries[0];
}

/**
 * Where the small chip of a mood stands at its member's own tag: on the upper right corner, always the same, unless it would
 * lie on another name tag there. Only then it moves: beside the tag, on its upper left corner or under it, where it covers
 * no name tag (nor the words of its own), and as little as can be of `rest`, the controls and the other chips. With no such
 * place it stays on its corner.
 */
export function chipPlace(
  tag: { left: number; top: number; width: number; height: number },
  size: { width: number; height: number },
  tags: readonly Rect[],
  rest: readonly Rect[],
  view: { width: number; height: number },
): { left: number; top: number; moved: boolean } {
  const overlap = 6;
  const margin = DEFAULT_MARGIN;
  const right = tag.left + tag.width;
  const above = tag.top - size.height + overlap;
  const beside = tag.top + (tag.height - size.height) / 2;
  const below = tag.top + tag.height + DEFAULT_GAP;
  const at = (x: number, y: number): Rect => {
    const left = Math.max(margin, Math.min(Math.max(margin, view.width - margin - size.width), Math.round(x)));
    const top = Math.max(margin, Math.min(Math.max(margin, view.height - margin - size.height), Math.round(y)));
    return { left, top, right: left + size.width, bottom: top + size.height };
  };
  const covered = (chip: Rect, rects: readonly Rect[]) => rects.reduce((sum, r) => sum + intersectionArea(chip, r), 0);
  const corner = at(right - size.width + overlap, above);
  const stay = { left: corner.left, top: corner.top, moved: false };
  if (covered(corner, tags) === 0) return stay;
  // Pushed back from the edge of the view it may come to lie on its own words: no better than on another tag.
  const edge = 3; // the words begin that far inside the tag (.o3d-tag, office3d.css)
  const kept = [{ left: tag.left + edge, top: tag.top + edge, right: right - edge, bottom: tag.top + tag.height - edge }, ...tags];
  const free = [
    at(right + DEFAULT_GAP, beside),
    at(tag.left - size.width - DEFAULT_GAP, beside),
    at(tag.left - overlap, tag.top - size.height + DEFAULT_GAP), // the name begins on this side: only the edge of the tag is touched
    at(right - size.width, below),
    at(tag.left, below),
  ].filter(chip => covered(chip, kept) === 0);
  if (free.length === 0) return stay;
  const best = free.reduce((a, b) => (covered(b, rest) < covered(a, rest) ? b : a));
  return { left: best.left, top: best.top, moved: true };
}

export interface BubbleBox {
  id: string;
  memberId: string;
  width: number;
  height: number;
}

export interface BubblePlacement {
  left: number;
  top: number;
  tier: 1 | 2;
}

export interface BubbleLayoutOptions {
  viewWidth: number;
  viewHeight: number;
  obstacles?: readonly Rect[];
  coinBands?: ReadonlyMap<string, number>;
  gap?: number;
  margin?: number;
}

const BUBBLE_MAX_LIFT = 24;
const BUBBLE_BOTTOM_SLACK = 2;
const BUBBLE_TAIL_INSET = 12;
const BUBBLE_CORRIDOR_HALF = 6;

/**
 * Places speech bubbles directly above their own visible name tag in two strict tiers:
 * - Tier 1: right above the speaker's anchor, clear of all name tags, coin bands, UI obstacles,
 *   other bubbles, and with a clear vertical corridor from bubble bottom to own anchor.
 * - Tier 2: same vertical/horizontal anchor bounds right above the speaker's own tag, allowed to
 *   cover other members' name tags (painted above tags with pointer-events: none), but never
 *   covering own tag, own coin band, UI obstacles, mood chips, or another bubble.
 * Any bubble that fits neither tier is omitted rather than drifted onto someone else's tag.
 */
export function layoutBubbles(
  boxes: readonly BubbleBox[],
  tags: readonly TagPlacement[],
  opts: BubbleLayoutOptions,
): Map<string, BubblePlacement> {
  const gap = opts.gap ?? DEFAULT_GAP;
  const margin = opts.margin ?? DEFAULT_MARGIN;
  const uiObstacles: readonly Rect[] = opts.obstacles ?? [];
  const visibleTags = new Map<string, TagPlacement>();
  const tagRects = new Map<string, Rect>();
  const coinRects = new Map<string, Rect>();

  for (const t of tags) {
    if (!t.visible) continue;
    visibleTags.set(t.id, t);
    tagRects.set(t.id, { left: t.left, top: t.top, right: t.left + t.width, bottom: t.top + t.height });
    const band = opts.coinBands?.get(t.id) ?? 0;
    if (band > 0) {
      coinRects.set(t.id, { left: t.left, top: t.top - band, right: t.left + t.width, bottom: t.top });
    }
  }

  const out = new Map<string, BubblePlacement>();
  const kept: Rect[] = [];

  for (const b of boxes) {
    const tag = visibleTags.get(b.memberId);
    if (!tag) continue;
    const band = opts.coinBands?.get(b.memberId) ?? 0;
    const anchorX = tag.left + tag.width / 2;
    const anchorY = tag.top - band - 2;
    const ownTagRect = tagRects.get(b.memberId)!;
    const ownCoinRect = coinRects.get(b.memberId) ?? null;

    const minLeft = Math.ceil(Math.max(margin, anchorX + BUBBLE_TAIL_INSET - b.width));
    const maxLeft = Math.floor(Math.min(opts.viewWidth - margin - b.width, anchorX - BUBBLE_TAIL_INSET));
    const minBottom = Math.ceil(Math.max(margin + b.height, anchorY - BUBBLE_MAX_LIFT));
    const maxBottom = Math.floor(Math.min(opts.viewHeight - margin, anchorY + BUBBLE_BOTTOM_SLACK, tag.top - band - gap));
    if (minLeft > maxLeft || minBottom > maxBottom) continue;

    const otherTags: Rect[] = [];
    const otherCoins: Rect[] = [];
    for (const [id, r] of tagRects) {
      if (id !== b.memberId) otherTags.push(r);
    }
    for (const [id, r] of coinRects) {
      if (id !== b.memberId) otherCoins.push(r);
    }

    const centred = Math.round(anchorX - b.width / 2);
    const idealLeft = Math.max(minLeft, Math.min(maxLeft, centred));
    const idealTop = Math.round(anchorY - b.height);
    const baseTop = Math.min(maxBottom - b.height, Math.max(minBottom - b.height, idealTop));

    const tops: number[] = [baseTop];
    for (let bottom = maxBottom; bottom >= minBottom; bottom -= 2) {
      const top = bottom - b.height;
      if (top !== baseTop) tops.push(top);
    }
    const minTop = minBottom - b.height;
    if (!tops.includes(minTop)) tops.push(minTop);

    const lefts: number[] = [idealLeft];
    for (let delta = 4; idealLeft - delta >= minLeft || idealLeft + delta <= maxLeft; delta += 4) {
      if (idealLeft - delta >= minLeft) lefts.push(idealLeft - delta);
      if (idealLeft + delta <= maxLeft) lefts.push(idealLeft + delta);
    }
    if (!lefts.includes(minLeft)) lefts.push(minLeft);
    if (!lefts.includes(maxLeft)) lefts.push(maxLeft);

    const fits = (left: number, top: number, tier: 1 | 2): boolean => {
      const rect: Rect = { left, top, right: left + b.width, bottom: top + b.height };
      if (
        rect.left < margin
        || rect.top < margin
        || rect.right > opts.viewWidth - margin
        || rect.bottom > opts.viewHeight - margin
      ) {
        return false;
      }
      if (rect.bottom > anchorY + BUBBLE_BOTTOM_SLACK) return false;
      if (anchorY - rect.bottom > BUBBLE_MAX_LIFT) return false;
      if (anchorX < rect.left + BUBBLE_TAIL_INSET || anchorX > rect.right - BUBBLE_TAIL_INSET) return false;
      if (overlaps(ownTagRect, rect, gap)) return false;
      if (ownCoinRect && overlaps(ownCoinRect, rect, gap)) return false;
      if (uiObstacles.some(o => overlaps(o, rect, gap))) return false;
      if (kept.some(k => overlaps(k, rect, gap))) return false;
      if (tier === 1) {
        if (otherTags.some(o => overlaps(o, rect, gap))) return false;
        if (otherCoins.some(o => overlaps(o, rect, gap))) return false;
        if (rect.bottom < anchorY) {
          const corridor: Rect = {
            left: anchorX - BUBBLE_CORRIDOR_HALF,
            top: rect.bottom,
            right: anchorX + BUBBLE_CORRIDOR_HALF,
            bottom: anchorY,
          };
          if (otherTags.some(o => overlaps(o, corridor, 0))) return false;
        }
      }
      return true;
    };

    const pick = (tier: 1 | 2): { left: number; top: number } | null => {
      let best: { left: number; top: number; cost: number; lift: number } | null = null;
      for (const top of tops) {
        const lift = idealTop - top;
        for (const left of lefts) {
          const cost = Math.abs(left - centred) + 1.6 * Math.abs(lift);
          if (best && (cost > best.cost || (cost === best.cost && (lift > best.lift || (lift === best.lift && left >= best.left))))) {
            continue;
          }
          if (fits(left, top, tier)) best = { left, top, cost, lift };
        }
      }
      return best ? { left: best.left, top: best.top } : null;
    };

    const chosenTier1 = pick(1);
    const chosen = chosenTier1 ? { ...chosenTier1, tier: 1 as const } : (() => {
      const t2 = pick(2);
      return t2 ? { ...t2, tier: 2 as const } : null;
    })();
    if (!chosen) continue;

    kept.push({ left: chosen.left, top: chosen.top, right: chosen.left + b.width, bottom: chosen.top + b.height });
    out.set(b.id, chosen);
  }

  return out;
}
