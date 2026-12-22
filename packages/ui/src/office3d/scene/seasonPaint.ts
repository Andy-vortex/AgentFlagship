// Decor of a time of the year (block SW-E): a beach for a floor, a wall of snowflakes and three views out of the
// windows. scene/decorPaint.ts hands these on to here and lends its brushes; the same rules hold (a fixed seed, no
// words, no files). Covered by test/office3d/decor.test.ts.
import { hexToRgb, luminance } from '../logic/contrast.ts';
import type { FloorShades, SeasonWindowScene, WallDecor } from '../logic/decor.ts';
import { mixHex, type SkyState } from '../logic/lighting.ts';
import { blob, cloud, flower, hills, line, moon, night, paintedWall, poly, rect, roundRect, seeded, skyFill, star, stars, wrapX, type Paint } from './decorPaint.ts';

/** Sand with ripples, grains, shells and starfish; repeats in both directions, `s` pixels square. */
export function paintSand(c: Paint, s: number, d: FloorShades): void {
  const rnd = seeded(2027);
  const [a, b, e] = d.tones;
  /** Everything near an edge is drawn on the other side too. */
  const around = (x: number, y: number, reach: number, draw: (x: number, y: number) => void) => {
    for (const dx of [-s, 0, s]) for (const dy of [-s, 0, s]) {
      if (x + dx > -reach && x + dx < s + reach && y + dy > -reach && y + dy < s + reach) draw(x + dx, y + dy);
    }
  };
  for (let i = 0; i < 26; i++) {
    const [x, y, r] = [rnd() * s, rnd() * s, 40 + rnd() * 50];
    c.globalAlpha = 0.28;
    around(x, y, r * 1.6, (px, py) => blob(c, i % 2 ? b : e, px, py, r * 1.5, r * 0.6));
  }
  // Ripples the water left: whole waves across the picture, so it repeats.
  for (let i = 0; i < 8; i++) {
    const y = (i + 0.5) * (s / 8);
    c.globalAlpha = 0.5;
    line(c, i % 2 ? e : d.line, 2.6, Array.from({ length: 33 }, (_, k) => [(k / 32) * s, y + Math.sin((k / 32) * Math.PI * 4 + i * 1.3) * 7] as const));
    c.globalAlpha = 0.7;
    line(c, mixHex(a, d.shine, 0.45), 2, Array.from({ length: 33 }, (_, k) => [(k / 32) * s, y + 4 + Math.sin((k / 32) * Math.PI * 4 + i * 1.3) * 7] as const));
  }
  c.globalAlpha = 0.75;
  for (let i = 0; i < 240; i++) blob(c, [d.line, e, d.shine][i % 3], rnd() * s, rnd() * s, 1 + rnd() * 0.9);
  c.globalAlpha = 1;
  // Coral starfish by day; nothing on a dark floor may glare, so there they are the lightest sand.
  const [coral, dots] = luminance(hexToRgb(a)) > 0.2 ? [mixHex(d.line, '#f08a7a', 0.55), mixHex(d.line, '#ffe9e2', 0.7)] : [d.shine, d.line];
  for (const [x, y, r, t] of [[0.2, 0.3, 15, 0.3], [0.72, 0.82, 17, 1.1]] as const) around(x * s, y * s, 22, (px, py) => starfish(c, coral, dots, px, py, r, t));
  for (const [x, y, t] of [[0.62, 0.22, 0.4], [0.3, 0.74, -0.5], [0.9, 0.5, 0.1]] as const) around(x * s, y * s, 18, (px, py) => shell(c, mixHex(a, d.shine, 0.6), d.line, px, py, 12, t));
}

function starfish(c: Paint, color: string, dot: string, x: number, y: number, r: number, turn: number): void {
  for (let k = 0; k < 5; k++) {
    const t = turn + (k / 5) * Math.PI * 2;
    blob(c, color, x + Math.cos(t) * r * 0.52, y + Math.sin(t) * r * 0.52, r * 0.56, r * 0.24, t);
    blob(c, dot, x + Math.cos(t) * r * 0.55, y + Math.sin(t) * r * 0.55, 1.7);
  }
  blob(c, color, x, y, r * 0.36);
}

function shell(c: Paint, color: string, rib: string, x: number, y: number, r: number, turn: number): void {
  const at = (t: number, k: number) => [x + Math.cos(t + turn - Math.PI / 2) * r * k, y + Math.sin(t + turn - Math.PI / 2) * r * k] as const;
  const root = at(Math.PI, 0.75);
  poly(c, color, [root, ...Array.from({ length: 9 }, (_, i) => at(-1.25 + (i / 8) * 2.5, i % 2 ? 1 : 0.88))]);
  for (const t of [-0.8, -0.27, 0.27, 0.8]) line(c, rib, 1.4, [root, at(t, 0.82)]);
}

/** A snow crystal with six arms. */
function crystal(c: Paint, color: string, x: number, y: number, r: number, turn: number): void {
  for (let k = 0; k < 6; k++) {
    const t = turn + (k / 6) * Math.PI * 2;
    const [dx, dy] = [Math.cos(t), Math.sin(t)];
    line(c, color, 3, [[x, y], [x + dx * r, y + dy * r]]);
    for (const s of [-1, 1]) line(c, color, 2.4, [[x + dx * r * 0.55, y + dy * r * 0.55], [x + Math.cos(t + s * 0.55) * r * 0.86, y + Math.sin(t + s * 0.55) * r * 0.86]]);
  }
}

/** Snowflakes over the upper wall, and a drift of snow with little firs on the panelling. */
export function snowflakeWall(c: Paint, w: number, h: number, d: WallDecor): void {
  const [, light, accent] = d.tones;
  const rnd = seeded(1225);
  paintedWall(c, w, h, d, () => {
    for (let i = 0; i < 21; i++) {
      const [x, y] = [((i % 7) + (Math.floor(i / 7) % 2 ? 0.8 : 0.3)) * (w / 7), 44 + Math.floor(i / 7) * 92 + (rnd() - 0.5) * 26];
      wrapX(w, x, 30, px => crystal(c, i % 3 === 1 ? accent : light, px, y, 17 + (i % 4) * 3.5, i * 0.4));
    }
    for (let i = 0; i < 46; i++) {
      const [x, y, r] = [rnd() * w, rnd() * h * 0.62, 2.5 + rnd() * 2.5];
      wrapX(w, x, 6, px => blob(c, light, px, y, r));
    }
    for (let i = 0; i < 9; i++) {
      const [x, y, s] = [(i + 0.3 + rnd() * 0.4) * (w / 9), h * 0.695, 34 + rnd() * 20];
      wrapX(w, x, s * 0.4, px => {
        for (const k of [0, 0.3, 0.58]) poly(c, accent, [[px - s * (0.36 - k * 0.32), y - s * k], [px + s * (0.36 - k * 0.32), y - s * k], [px, y - s * (k + 0.42)]]);
        poly(c, light, [[px - s * 0.1, y - s * 0.8], [px + s * 0.1, y - s * 0.8], [px, y - s]]);
      });
    }
  });
}

/** Houses with lit windows along the bottom of a night view. */
function village(c: Paint, w: number, h: number, wall: string, roof: string, seed: number): void {
  const rnd = seeded(seed);
  for (let x = -4; x < w;) {
    const [bw, y] = [20 + rnd() * 16, h * (0.8 + 0.07 * rnd())];
    rect(c, wall, x, y, bw - 2, h - y);
    poly(c, roof, [[x - 4, y + 1], [x + bw + 2, y + 1], [x + bw - 4, y - 7], [x + 2, y - 7]]);
    for (let wx = x + 4; wx < x + bw - 7; wx += 8) rect(c, rnd() < 0.7 ? '#ffd98a' : '#4a4f82', wx, y + 5, 4.4, 5);
    x += bw + 3;
  }
}

/** One firework: rays with a bright tip, thinner towards the middle. */
function burst(c: Paint, x: number, y: number, r: number, color: string, turn: number): void {
  c.globalAlpha = 0.16;
  blob(c, color, x, y, r * 1.15);
  for (let k = 0; k < 14; k++) {
    const t = turn + (k / 14) * Math.PI * 2;
    const far = k % 2 ? 1 : 0.74;
    c.globalAlpha = 0.95;
    line(c, color, 1.5, [[x + Math.cos(t) * r * 0.24, y + Math.sin(t) * r * 0.24], [x + Math.cos(t) * r * far, y + Math.sin(t) * r * far + r * 0.05]]);
    blob(c, k % 2 ? '#fffbe6' : color, x + Math.cos(t) * r * far, y + Math.sin(t) * r * far + r * 0.05, 1.7);
  }
  blob(c, '#fffbe6', x, y, 2.2);
  c.globalAlpha = 1;
}

/** Paints a seasonal view for all windows side by side; `n` panes, each `w / n` wide. */
export function paintSeasonView(c: Paint, w: number, h: number, n: number, scene: SeasonWindowScene, sky: SkyState): void {
  const pane = w / n;
  const paneAt = (i: number, x: number) => (Math.min(i, n - 1) + x) * pane;
  switch (scene) {
    case 'fireworks': {
      // Always the night of the new year, whatever the hour.
      skyFill(c, w, h, '#141a44', '#4a3f7d');
      stars(c, w, h, 0.8, 61, n * 14);
      const colors = ['#ff7f73', '#ffd667', '#7fdcc2', '#f79ad0', '#8fc4ff'];
      for (let i = 0; i < n; i++) {
        burst(c, paneAt(i, 0.3), h * (0.34 + ((i * 0.17) % 0.14)), 24 + (i % 3) * 3, colors[i % 5], i * 0.2);
        burst(c, paneAt(i, 0.76), h * (0.26 + ((i * 0.23) % 0.2)), 17 + ((i + 1) % 3) * 3, colors[(i + 2) % 5], i * 0.3);
        line(c, '#ffe9b8', 1.4, [[paneAt(i, 0.52), h * 0.8], [paneAt(i, 0.54), h * 0.62], [paneAt(i, 0.55), h * 0.55]]);
      }
      hills(c, w, h, '#2b2a5e', h * 0.9, h * 0.1, n * 0.8, 0.9);
      village(c, w, h, '#383a70', '#232454', 19);
      break;
    }
    case 'full-moon': {
      // Always the night of the full moon.
      skyFill(c, w, h, '#1b2456', '#6a6aa8');
      stars(c, w, h, 0.75, 77, n * 12);
      const [x, y, r] = [paneAt(1, 0.5), h * 0.4, 25];
      for (const k of [1.9, 1.55, 1.25]) {
        c.globalAlpha = 0.12;
        blob(c, '#fff0b8', x, y, r * k);
      }
      c.globalAlpha = 1;
      blob(c, '#ffeaa6', x, y, r);
      // The rabbit in the moon, pounding.
      const shade = '#f0cf7c';
      blob(c, shade, x - 5, y + 8, 7, 8);
      blob(c, shade, x - 4, y - 3, 5, 4.6);
      blob(c, shade, x - 7, y - 11, 1.9, 5.5, -0.25);
      blob(c, shade, x - 2.5, y - 11.5, 1.9, 5.5, 0.15);
      line(c, shade, 2.4, [[x, y + 3], [x + 7, y - 1]]);
      line(c, shade, 2.6, [[x + 8, y - 9], [x + 8, y + 7]]);
      poly(c, shade, [[x + 3, y + 8], [x + 13, y + 8], [x + 11, y + 16], [x + 5, y + 16]]);
      for (let i = 0; i < n * 2; i++) {
        c.globalAlpha = 0.5;
        cloud(c, '#c9c6ea', ((i + 0.25) / (n * 2)) * w, h * (0.62 + ((i * 0.31) % 0.1)), 8 + ((i * 3) % 5));
      }
      c.globalAlpha = 1;
      // Sky lanterns.
      for (let i = 0; i < n; i++) for (const [fx, fy, s] of [[0.14, 0.24, 1], [0.84, 0.46, 0.75]] as const) {
        if (i === Math.min(1, n - 1) && fx < 0.5) continue;
        const [lx, ly] = [paneAt(i, fx), h * (fy + ((i * 0.13) % 0.16))];
        c.globalAlpha = 0.25;
        blob(c, '#ffb765', lx, ly, 11 * s);
        c.globalAlpha = 1;
        roundRect(c, '#ff9d5c', lx - 5 * s, ly - 7 * s, 10 * s, 13 * s, 3.5 * s);
        rect(c, '#ffe3a3', lx - 3 * s, ly + 2 * s, 6 * s, 4 * s);
      }
      hills(c, w, h, '#4b4d8c', h * 0.88, h * 0.14, n * 0.7, 2);
      village(c, w, h, '#41437c', '#2b2d60', 27);
      break;
    }
    case 'blossom': {
      const dark = night(sky);
      const shade = (hex: string) => mixHex(hex, '#1d2750', dark * 0.62);
      skyFill(c, w, h, sky.top, sky.bottom);
      stars(c, w, h, sky.stars, 53, n * 12);
      if (dark < 0.35) {
        c.globalAlpha = 0.8;
        for (let i = 0; i < n; i++) cloud(c, '#ffffff', paneAt(i, 0.5 + ((i * 0.31) % 0.3)), h * (0.18 + ((i * 0.29) % 0.14)), 8 + ((i * 5) % 5));
        c.globalAlpha = 1;
      } else moon(c, paneAt(1, 0.5), h * 0.24, 10);
      // A mountain with a white top, meadows and a stream.
      const mx = paneAt(1, 0.62);
      poly(c, shade('#a9bfe0'), [[mx - 74, h * 0.84], [mx - 12, h * 0.36], [mx + 12, h * 0.36], [mx + 74, h * 0.84]]);
      poly(c, shade('#ffffff'), [[mx - 25, h * 0.46], [mx - 12, h * 0.36], [mx + 12, h * 0.36], [mx + 25, h * 0.46], [mx + 14, h * 0.5], [mx + 6, h * 0.46], [mx - 3, h * 0.52], [mx - 13, h * 0.47]]);
      hills(c, w, h, shade('#c3dfae'), h * 0.86, h * 0.13, n * 0.9, 0.7);
      hills(c, w, h, shade('#a5d08f'), h * 0.97, h * 0.11, n * 1.2, 2.3);
      const rnd = seeded(320);
      const pinks = ['#fbc3d3', '#f7a9c0', '#fdd9e3'];
      for (let i = 0; i < n * 2; i++) {
        const [x, foot, s] = [((i + 0.2 + rnd() * 0.45) / (n * 2)) * w, h * (0.88 + rnd() * 0.08), 0.8 + rnd() * 0.45];
        line(c, shade('#8a6152'), 3.6 * s, [[x, foot], [x + 2 * s, foot - 15 * s], [x - 2 * s, foot - 28 * s]]);
        line(c, shade('#8a6152'), 2 * s, [[x + 1.5 * s, foot - 15 * s], [x + 11 * s, foot - 26 * s]]);
        for (const [dx, dy, r, k] of [[-11, -29, 10, 0], [10, -30, 10, 1], [0, -38, 12, 2], [-2, -28, 9, 1], [15, -24, 6, 0], [-5, -41, 6, 0]] as const) blob(c, shade(pinks[k]), x + dx * s, foot + dy * s, r * s, r * 0.85 * s);
        for (const [dx, dy] of [[-8, -33], [6, -36], [12, -27]] as const) blob(c, shade('#fff4f7'), x + dx * s, foot + dy * s, 1.6 * s);
      }
      // A branch close to the window, and petals on the wind.
      for (let i = 0; i < n; i += 2) {
        const x = paneAt(i, 0);
        line(c, shade('#7a5344'), 3, [[x, h * 0.1], [x + 24, h * 0.15], [x + 50, h * 0.11]]);
        for (const [dx, y, r] of [[13, 0.12, 6.5], [29, 0.17, 7.5], [47, 0.1, 6]] as const) flower(c, shade('#fbc3d3'), shade('#e5788d'), x + dx, h * y, r, dx);
      }
      for (let i = 0; i < n * 11; i++) blob(c, shade(i % 2 ? '#fbc3d3' : '#fff0f4'), rnd() * w, rnd() * h * 0.92, 2.4, 1.4, rnd() * 3);
      if (dark >= 0.35) for (let i = 0; i < n; i++) star(c, '#fff3c4', paneAt(i, 0.88), h * 0.12, 3.4);
      break;
    }
  }
}
