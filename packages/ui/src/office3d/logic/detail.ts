// Which people (and desk ornaments) are drawn in full and which in their simple version. The usual view of the
// room always shows the simple ones: at that size a head is some 40 pixels. Coming closer brings out the full
// version of the few people nearest to the camera, so a close view stays about as cheap as the whole room.
// Pure; covered by test/office3d/detail.test.ts, applied by scene/DetailDriver.tsx.

export type Detail = 'near' | 'far';

/** Closer than this share of the default camera distance … */
export const NEAR_SHARE = 0.75;
/** … and at least this many CSS pixels tall. */
export const NEAR_PX = 64;
/**
 * How many people, and how many desk ornaments (much lighter), are drawn in full at a time. The larger offices have
 * less of the triangle budget to spare (scripts/verify-office3d-perf.mjs measures both close by).
 */
export function mostNear(level: number): { people: number; ornaments: number } {
  return level < 3 ? { people: 6, ornaments: 12 } : { people: 4, ornaments: 6 };
}
/** Who is drawn in full stays so until a little further away, so nobody flickers at the limit. */
const STAY = 1.08;

/** `seen`: inside the picture (what is beside or behind the camera takes nobody's place). */
export interface DetailPoint { id: string; distance: number; seen: boolean }

export interface DetailView {
  /** Camera distance of the default view of this room and window; 0 while it is not known. */
  home: number;
  /** Pixels a person is tall at distance 1. */
  pxAtOne: number;
}

/** The ids drawn in full: the nearest ones within the limits. `before` is the last answer. */
export function nearIds(points: readonly DetailPoint[], view: DetailView, before: ReadonlySet<string>, most: number): Set<string> {
  if (!(view.home > 0) || !(view.pxAtOne > 0)) return new Set();
  const limit = Math.min(view.home * NEAR_SHARE, view.pxAtOne / NEAR_PX);
  const effective = (p: DetailPoint) => (before.has(p.id) ? p.distance / STAY : p.distance);
  return new Set(points
    .filter(p => p.seen && effective(p) < limit)
    .sort((a, b) => effective(a) - effective(b) || (a.id < b.id ? -1 : 1))
    .slice(0, most)
    .map(p => p.id));
}
