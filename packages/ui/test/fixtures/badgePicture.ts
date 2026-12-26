// What a badge looks like once it is drawn, as text: the rectangles of a mark (components/org/BadgeMark.tsx) or the
// squares on a chest (office3d/scene/chestBadge.ts) are painted one over the other and each cell says whether the
// top one is white. So a test compares pictures, not the numbers they were drawn from.

import type { BadgeShape } from '../../src/org/badgeShapes.ts';

export interface Painted { points: readonly (readonly [number, number])[]; white: boolean }

const isWhite = (color: string) => /^#(fff|ffffff|fbfbf8)$/i.test(color);

const inside = (points: Painted['points'], x: number, y: number) => {
  let sign = 0;
  for (let i = 0; i < points.length; i++) {
    const [ax, ay] = points[i];
    const [bx, by] = points[(i + 1) % points.length];
    const side = Math.sign((bx - ax) * (y - ay) - (by - ay) * (x - ax));
    if (side && sign && side !== sign) return false;
    sign ||= side;
  }
  return true;
};
/** Whether what is on top at (x, y), y up, is white. */
const whiteAt = (painted: readonly Painted[], x: number, y: number) => painted.findLast((p) => inside(p.points, x, y))?.white ?? false;

/** The square the shapes are drawn in, `n` by `n` cells, rows from the top joined by `/`; `#` is white. */
export function pictureOf(painted: readonly Painted[], n = 9): string {
  const middle = (i: number) => (i + 0.5) / n - 0.5;
  return Array.from({ length: n }, (_, row) => Array.from({ length: n }, (_, col) => (whiteAt(painted, middle(col), -middle(row)) ? '#' : '.')).join('')).join('/');
}

/** The whole mark on `n` by `n` pixels: how much of each is white, 0 to 1. */
export function pixelsOf(painted: readonly Painted[], n: number, half: number): number[] {
  const fine = 6;
  return Array.from({ length: n * n }, (_, i) => {
    let white = 0;
    for (let k = 0; k < fine * fine; k++) {
      const x = -half + (2 * half * ((i % n) + ((k % fine) + 0.5) / fine)) / n;
      const y = half - (2 * half * (Math.floor(i / n) + (Math.floor(k / fine) + 0.5) / fine)) / n;
      if (whiteAt(painted, x, y)) white++;
    }
    return white / (fine * fine);
  });
}

/** How many pixels two pictures differ by, wherever one is moved by at most a pixel to look most like the other. */
export function difference(a: readonly number[], b: readonly number[], n: number): number {
  let best = Infinity;
  for (const sy of [-1, 0, 1]) for (const sx of [-1, 0, 1]) {
    let sum = 0;
    for (let y = 0; y < n; y++) for (let x = 0; x < n; x++) {
      const [u, v] = [x + sx, y + sy];
      sum += Math.abs(a[y * n + x] - (u >= 0 && v >= 0 && u < n && v < n ? b[v * n + u] : 0));
    }
    best = Math.min(best, sum);
  }
  return best;
}

type Read = (name: string) => string | null;
/** The rectangles of a drawn mark, given how to read the attributes of each. */
export function paintedOf(rects: readonly Read[]): Painted[] {
  return rects.map((read) => {
    const [x, y, w, h] = ['x', 'y', 'width', 'height'].map((name) => Number(read(name)));
    const [, deg = 0, cx = 0, cy = 0] = (/^rotate\(([\d.e-]+) ([\d.e-]+) ([\d.e-]+)\)$/.exec(read('transform') ?? '') ?? []).map(Number);
    const [cos, sin] = [Math.cos((deg * Math.PI) / 180), Math.sin((deg * Math.PI) / 180)];
    const turned = ([px, py]: [number, number]): [number, number] => [cx + (px - cx) * cos - (py - cy) * sin, -(cy + (px - cx) * sin + (py - cy) * cos)];
    return { points: [turned([x, y]), turned([x + w, y]), turned([x + w, y + h]), turned([x, y + h])], white: isWhite(read('fill') ?? '') };
  });
}
/** The same from the HTML text of a mark. */
export const paintedOfHtml = (html: string): Painted[] =>
  paintedOf([...html.matchAll(/<rect ([^>]*)>/g)].map(([, attributes]) => (name) => new RegExp(`(?:^| )${name}="([^"]*)"`).exec(attributes)?.[1] ?? null));

/** What each shape must look like, checked by eye against its name (org-badges.test.ts, office3d/chestBadge.test.ts). */
export const PICTURES: Readonly<Record<BadgeShape, string>> = {
  peak: '........./........./...###.../..#####../.###.###./###...###/.#.....#./........./.........',
  diamond: '....#..../...###.../..#####../.#######./#########/.#######./..#####../...###.../....#....',
  bars3: '........./.#######./........./........./.#######./........./........./.#######./.........',
  bars2: '........./........./.#######./.#######./........./.#######./.#######./........./.........',
  bar: '........./........./........./.#######./.#######./.#######./........./........./.........',
  pillars: '........./..##.##../..##.##../..##.##../..##.##../..##.##../..##.##../..##.##../.........',
  pillars3: '........./.#..#..#./.#..#..#./.#..#..#./.#..#..#./.#..#..#./.#..#..#./.#..#..#./.........',
  dots: '........./.###...../.###...../.###...../........./.....###./.....###./.....###./.........',
  triangle: '........./...###.../...###.../..##.##../..##.##../.##...##./#########/#########/.........',
  step: '........./.....###./.....###./.....###./.....###./.###.###./.###.###./.###.###./.........',
  teeUp: '........./...###.../...###.../...###.../...###.../...###.../.#######./.#######./.........',
  tee: '........./.#######./.#######./...###.../...###.../...###.../...###.../...###.../.........',
  corner: '........./.#######./.#######./......##./......##./......##./......##./......##./.........',
  ell: '........./.##....../.##....../.##....../.##....../.##....../.#######./.#######./.........',
  right: '...#...../..###..../...###.../....###../.....##../....###../...###.../..###..../...#.....',
  left: '.....#.../....###../...###.../..###..../..##...../..###..../...###.../....###../.....#...',
  cross: '........./.##...##./.###.###./..#####../...###.../..#####../.###.###./.##...##./.........',
  aitch: '........./.##...##./.##...##./.##...##./.#######./.##...##./.##...##./.##...##./.........',
  slash: '........./......##./.....###./....###../...###.../..###..../.###...../.##....../.........',
  half: '........./.###...../.###...../.###...../.###...../.###...../.###...../.###...../.........',
  dots3: '........./...###.../...###.../...###.../........./.###.###./.###.###./.###.###./.........',
};
