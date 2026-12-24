// What a position's badge looks like, so that a position is told by form and never by colour alone: the badge on the
// chest and over the head in the 3D office, and the mark next to the position's name everywhere else. One table:
// each shape is one to three bars, drawn here as SVG (components/org/BadgeMark.tsx) and there as flat squares
// (office3d/scene/chestBadge.ts). Which position has which is the kernel's: it gives every position a number of its own
// (OrgPosition.badgeShape) and this file says what the number looks like. For show only; a shape says nothing about
// what a member may do.
import { ORG_BADGE_SHAPE_NUMBERS } from '@agent-office/shared/org';

export type BadgeShape = 'peak' | 'diamond' | 'bars3' | 'bars2' | 'bar'
  | 'pillars' | 'pillars3' | 'dots' | 'triangle' | 'step' | 'teeUp' | 'tee' | 'corner' | 'ell' | 'right' | 'left' | 'cross' | 'aitch' | 'slash' | 'half' | 'dots3';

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
  pillars: { name: '两道竖杠', bars: [bar(-0.22, 0, 0.22, 0.86), bar(0.22, 0, 0.22, 0.86)] },
  pillars3: { name: '三道竖杠', bars: [bar(-0.33, 0, 0.18, 0.86), bar(0, 0, 0.18, 0.86), bar(0.33, 0, 0.18, 0.86)] },
  dots: { name: '斜着的两点', bars: [bar(-0.22, 0.22, 0.38, 0.38), bar(0.22, -0.22, 0.38, 0.38)] },
  triangle: { name: '三角框', bars: [bar(0, -0.32, 0.9, 0.2), bar(-0.205, 0.02, 0.86, 0.2, 1.07), bar(0.205, 0.02, 0.86, 0.2, -1.07)] },
  step: { name: '台阶', bars: [bar(-0.22, -0.22, 0.42, 0.42), bar(0.22, 0, 0.42, 0.86)] },
  teeUp: { name: '倒 T 形', bars: [bar(0, -0.31, 0.86, 0.24), bar(0, 0, 0.24, 0.86)] },
  tee: { name: 'T 形', bars: [bar(0, 0.31, 0.86, 0.24), bar(0, 0, 0.24, 0.86)] },
  corner: { name: '右上折角', bars: [bar(0.3, 0, 0.24, 0.86), bar(0, 0.31, 0.86, 0.24)] },
  ell: { name: 'L 形', bars: [bar(-0.3, 0, 0.24, 0.86), bar(0, -0.31, 0.86, 0.24)] },
  right: { name: '向右的尖角', bars: [bar(0.02, 0.2, 0.6, 0.24, -QUARTER), bar(0.02, -0.2, 0.6, 0.24, QUARTER)] },
  left: { name: '向左的尖角', bars: [bar(-0.02, 0.2, 0.6, 0.24, QUARTER), bar(-0.02, -0.2, 0.6, 0.24, -QUARTER)] },
  cross: { name: '叉', bars: [bar(0, 0, 1, 0.24, QUARTER), bar(0, 0, 1, 0.24, -QUARTER)] },
  aitch: { name: 'H 形', bars: [bar(-0.31, 0, 0.22, 0.86), bar(0.31, 0, 0.22, 0.86), bar(0, 0, 0.62, 0.22)] },
  slash: { name: '斜杠', bars: [bar(0, 0, 1.05, 0.26, QUARTER)] },
  half: { name: '左半块', bars: [bar(-0.22, 0, 0.42, 0.86)] },
  dots3: { name: '三个点', bars: [bar(0, 0.27, 0.32, 0.32), bar(-0.27, -0.24, 0.32, 0.32), bar(0.27, -0.24, 0.32, 0.32)] },
};

/** The built-in positions (ORG_PRESET_POSITION_IDS), each its own; fewer bars further down. */
const PRESETS: readonly BadgeShape[] = ['peak', 'diamond', 'bars3', 'bars2', 'bar'];
/**
 * For the positions the user makes: none of the built-in ones, so the two are never mixed up. The first are the ones
 * easiest to tell from all others at a glance, since most people make few. Never change the order: saved numbers count on it.
 */
const OWN: readonly BadgeShape[] = [
  'dots', 'triangle', 'cross', 'step', 'tee', 'pillars', 'right', 'corner', 'pillars3', 'teeUp', 'left', 'ell', 'aitch', 'slash', 'half', 'dots3',
];
/** How many positions of the user's own have a shape to themselves. */
export const OWN_SHAPES = OWN.length;

/** `inverse`: the shape in the badge's colour on white with an edge, instead of white on the colour. */
export interface BadgeLook { shape: BadgeShape; inverse: boolean }

/**
 * What the number of a position (OrgPosition.badgeShape) looks like. Once the user's own positions have used every
 * shape, the shapes come a second time as `inverse`; that covers every number there is, so no two positions of an
 * organization look the same, whatever their colours.
 */
export function badgeLook(number: number): BadgeLook {
  if (number < ORG_BADGE_SHAPE_NUMBERS.ownFirst) return { shape: PRESETS[number], inverse: false };
  const own = number - ORG_BADGE_SHAPE_NUMBERS.ownFirst;
  return { shape: OWN[own % OWN.length], inverse: own >= OWN.length };
}
