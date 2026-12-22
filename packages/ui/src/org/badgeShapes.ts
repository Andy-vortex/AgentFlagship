// The shape of a position's badge, so that a position is told by form and never by colour alone: the badge on the
// chest and over the head in the 3D office, and the mark next to the position's name everywhere else. One table:
// each shape is one to three bars, drawn here as SVG (components/org/BadgeMark.tsx) and there as boxes
// (office3d/scene/chestBadge.ts). For show only; a shape says nothing about what a member may do.

export type BadgeShape = 'peak' | 'diamond' | 'bars3' | 'bars2' | 'bar' | 'plus' | 'cross' | 'pillars' | 'square';

/** Middle, size and turn (radians, counter-clockwise) in a square from -0.5 to 0.5, y up. */
export interface ShapeBar { x: number; y: number; w: number; h: number; turn: number }

const bar = (x: number, y: number, w: number, h: number, turn = 0): ShapeBar => ({ x, y, w, h, turn });
const QUARTER = Math.PI / 4;

export const BADGE_SHAPES: Readonly<Record<BadgeShape, { name: string; bars: readonly ShapeBar[] }>> = {
  peak: { name: '尖顶', bars: [bar(-0.2, 0.02, 0.6, 0.24, QUARTER), bar(0.2, 0.02, 0.6, 0.24, -QUARTER)] },
  diamond: { name: '菱形', bars: [bar(0, 0, 0.64, 0.64, QUARTER)] },
  bars3: { name: '三道杠', bars: [bar(0, 0.33, 0.86, 0.18), bar(0, 0, 0.86, 0.18), bar(0, -0.33, 0.86, 0.18)] },
  bars2: { name: '两道杠', bars: [bar(0, 0.22, 0.86, 0.22), bar(0, -0.22, 0.86, 0.22)] },
  bar: { name: '一道杠', bars: [bar(0, 0, 0.86, 0.26)] },
  plus: { name: '十字', bars: [bar(0, 0, 0.86, 0.26), bar(0, 0, 0.26, 0.86)] },
  cross: { name: '叉', bars: [bar(0, 0, 1, 0.24, QUARTER), bar(0, 0, 1, 0.24, -QUARTER)] },
  pillars: { name: '两道竖杠', bars: [bar(-0.22, 0, 0.22, 0.86), bar(0.22, 0, 0.22, 0.86)] },
  square: { name: '方块', bars: [bar(0, 0, 0.6, 0.6)] },
};

/** The built-in positions, each its own; fewer bars further down. */
const BUILT_IN: Readonly<Record<string, BadgeShape>> = {
  'pos.chairman': 'peak', 'pos.gm': 'diamond', 'pos.director': 'bars3', 'pos.manager': 'bars2', 'pos.staff': 'bar',
};
/** For the positions the user makes: none of the built-in ones, so the two are never mixed up. */
const OWN: readonly BadgeShape[] = ['plus', 'cross', 'pillars', 'square'];

/** By the position's id, which never changes: renaming, recolouring or moving a position keeps its shape. */
export function badgeShape(positionId: string): BadgeShape {
  if (Object.hasOwn(BUILT_IN, positionId)) return BUILT_IN[positionId];
  let hash = 0;
  for (const c of positionId) hash = (hash * 31 + c.codePointAt(0)!) >>> 0;
  return OWN[hash % OWN.length];
}
