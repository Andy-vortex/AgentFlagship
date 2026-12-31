// The four patterns of cloth (block U12b): how much of the second colour is where. Once for the office, whose shader
// (scene/palette.ts) is written from these numbers, and once for the pictures of the shop (offscreen/itemModel.ts), which
// have no shader. Places are those of scene/palette.ts clothCoordinates. Pure; test/office3d/cloth.test.ts.
import type { ClothPattern } from './appearance.ts';

export const CLOTH = {
  stripe: { period: { top: 0.044, bottom: 0.034 }, width: { top: 0.42, bottom: 0.36 } },
  dot: { period: 0.042, radius: 0.28 },
  plaid: { period: 0.062, width: 0.44, thread: 0.07, woven: 0.85, thin: 0.45 },
  gradient: { top: [0.185, 0.325], bottom: [0.05, 0.19] },
} as const;

const fract = (v: number) => v - Math.floor(v);
const band = (at: number, period: number, width: number) => (Math.abs(fract(at / period) - 0.5) <= width / 2 ? 1 : 0);

/**
 * How much of the second colour is at a place of a top or a bottom, 0..1; `x` across the face, `y` down from the
 * shoulders. The same as the shader's clothColor() seen from close by, with hard edges.
 */
export function accentAt(pattern: ClothPattern, part: 'top' | 'bottom', x: number, y: number): number {
  switch (pattern) {
    case 'stripe': return band(y, CLOTH.stripe.period[part], CLOTH.stripe.width[part]);
    case 'dot': {
      const row = y / CLOTH.dot.period;
      const col = x / CLOTH.dot.period + 0.5 * (((Math.floor(row) % 2) + 2) % 2);
      return Math.hypot(fract(col) - 0.5, fract(row) - 0.5) <= CLOTH.dot.radius ? 1 : 0;
    }
    case 'plaid': {
      const { period, width, thread, woven, thin } = CLOTH.plaid;
      const share = woven * 0.5 * (band(x, period, width) + band(y, period, width));
      return share + (1 - share) * thin * Math.max(band(x + period / 2, period, thread), band(y + period / 2, period, thread));
    }
    case 'gradient': {
      const [from, to] = CLOTH.gradient[part];
      const t = Math.min(1, Math.max(0, (y - from) / (to - from)));
      return 1 - t * t * (3 - 2 * t);
    }
  }
}
