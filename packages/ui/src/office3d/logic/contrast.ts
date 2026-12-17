// WCAG contrast of the name-tag text against the tag surface, composited over whatever is behind it.

export type Rgb = [number, number, number];

export function hexToRgb(hex: string): Rgb {
  const v = parseInt(hex.replace('#', ''), 16);
  return [(v >> 16) & 255, (v >> 8) & 255, v & 255];
}

function channel(c: number): number {
  const s = c / 255;
  return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
}

export function luminance([r, g, b]: Rgb): number {
  return 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b);
}

export function contrastRatio(a: Rgb, b: Rgb): number {
  const la = luminance(a);
  const lb = luminance(b);
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
}

/** Colour of a translucent surface (`alpha` of `top`) over `bottom`. */
export function over(top: Rgb, alpha: number, bottom: Rgb): Rgb {
  return [0, 1, 2].map(i => Math.round(top[i] * alpha + bottom[i] * (1 - alpha))) as Rgb;
}

/** Lowest contrast of `text` on a tag of colour `surface` at `alpha`, over any of the given backgrounds. */
export function worstContrast(text: string, surface: string, alpha: number, backgrounds: readonly string[]): number {
  const t = hexToRgb(text);
  return Math.min(...backgrounds.map(bg => contrastRatio(t, over(hexToRgb(surface), alpha, hexToRgb(bg)))));
}
