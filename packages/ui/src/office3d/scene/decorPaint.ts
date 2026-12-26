// The pictures of the room's decor (block U3), painted by code onto canvases: floors, walls and the view out of
// the windows. No files, no network. A picture depends only on its entry (and the sky's hour), so it is the same
// on every machine; "random" comes from a fixed seed. No words anywhere: the room never says something that did
// not happen. scene/DecorLayer.tsx and Room.tsx own the canvases; test/office3d/decor.test.ts paints them on a
// recorder.
import type { FloorDecor, FloorShades, WallDecor, WindowScene } from '../logic/decor.ts';
import { mixHex, type SkyState } from '../logic/lighting.ts';
import { halloweenWall, paintSand, paintSeasonView, snowflakeWall } from './seasonPaint.ts';

/** The part of a 2D canvas context the painters use. */
export type Paint = CanvasRenderingContext2D;

/** One floor picture covers 1.6 x 1.6 room units, one wall picture 2.5 x 1.25 (the full height of the wall). */
export const FLOOR_TILE = 1.6;
export const FLOOR_PX = 512;
export const WALL_TILE = 2.5;
export const WALL_PX = { width: 1024, height: 512 } as const;
/** The windows share one wide picture, so the view goes on from window to window. */
export const PANE_PX = { width: 144, height: 94 } as const;

/** Small fixed-seed generator (mulberry32). */
export function seeded(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

export function rect(c: Paint, color: string, x: number, y: number, w: number, h: number): void {
  c.fillStyle = color;
  c.fillRect(x, y, w, h);
}

export function blob(c: Paint, color: string, x: number, y: number, rx: number, ry = rx, turn = 0): void {
  c.fillStyle = color;
  c.beginPath();
  c.ellipse(x, y, rx, ry, turn, 0, Math.PI * 2);
  c.fill();
}

export function poly(c: Paint, color: string, points: ReadonlyArray<readonly [number, number]>): void {
  c.fillStyle = color;
  c.beginPath();
  points.forEach(([x, y], i) => (i === 0 ? c.moveTo(x, y) : c.lineTo(x, y)));
  c.closePath();
  c.fill();
}

export function line(c: Paint, color: string, width: number, points: ReadonlyArray<readonly [number, number]>): void {
  c.strokeStyle = color;
  c.lineWidth = width;
  c.lineCap = 'round';
  c.lineJoin = 'round';
  c.beginPath();
  points.forEach(([x, y], i) => (i === 0 ? c.moveTo(x, y) : c.lineTo(x, y)));
  c.stroke();
}

export function roundRect(c: Paint, color: string, x: number, y: number, w: number, h: number, r: number): void {
  c.fillStyle = color;
  c.beginPath();
  c.moveTo(x + r, y);
  c.arcTo(x + w, y, x + w, y + h, r);
  c.arcTo(x + w, y + h, x, y + h, r);
  c.arcTo(x, y + h, x, y, r);
  c.arcTo(x, y, x + w, y, r);
  c.closePath();
  c.fill();
}

/** Draws a thing up to twice, so what sticks out on the right comes back in on the left (the picture repeats). */
export function wrapX(w: number, x: number, reach: number, draw: (x: number) => void): void {
  draw(x);
  if (x + reach > w) draw(x - w);
  if (x - reach < 0) draw(x + w);
}

// ---- Floors ---------------------------------------------------------------------------------------------

/** Faint grain along a board. */
function grain(c: Paint, rnd: () => number, color: string, x: number, y: number, w: number, h: number): void {
  for (let i = 0; i < 3; i++) {
    const gy = y + h * (0.2 + 0.6 * rnd());
    const gx = x + w * rnd() * 0.5;
    c.globalAlpha = 0.16 + 0.14 * rnd();
    rect(c, color, gx, gy, w * (0.2 + 0.3 * rnd()), 1.5);
  }
  c.globalAlpha = 1;
}

/** Paints one repeating tile of a floor, `s` pixels square. */
export function paintFloor(c: Paint, s: number, decor: FloorDecor, shades: FloorShades): void {
  const d = { ...shades, pattern: decor.pattern };
  const rnd = seeded(decor.key.length * 131 + d.tones.length);
  const [a, b, e] = [d.tones[0], d.tones[1], d.tones[2] ?? d.tones[0]];
  rect(c, a, 0, 0, s, s);
  switch (d.pattern) {
    case 'planks': {
      const rows = 8;
      const h = s / rows;
      for (let r = 0; r < rows; r++) {
        const off = ((r * 3) % 8) / 8 * s;
        for (let k = 0; k < 2; k++) {
          const tone = [a, b, e, b][(r * 2 + k * 3) % 4];
          wrapX(s, off + k * s / 2, s / 2, x => {
            rect(c, tone, x, r * h, s / 2, h);
            rect(c, d.line, x, r * h, 2, h);
          });
          grain(c, rnd, d.line, (off + k * s / 2) % s, r * h, s / 2.4, h);
        }
        rect(c, d.line, 0, r * h, s, 2);
      }
      break;
    }
    case 'herringbone': {
      // Boards of 4 : 1 laid at right angles; drawn straight and repeating every 8 board widths.
      const u = s / 8;
      const board = (i: number, j: number, wide: boolean, tone: string) => {
        const [w, h] = wide ? [4 * u, u] : [u, 4 * u];
        for (const dx of [-s, 0, s]) for (const dy of [-s, 0, s]) {
          const x = i * u + dx;
          const y = j * u + dy;
          if (x + w <= 0 || x >= s || y + h <= 0 || y >= s) continue;
          rect(c, d.line, x, y, w, h);
          rect(c, tone, x + 1.2, y + 1.2, w - 2.4, h - 2.4);
          c.globalAlpha = 0.18;
          if (wide) rect(c, d.line, x + u * 0.5, y + h * 0.4, w * 0.5, 1.5);
          else rect(c, d.line, x + w * 0.45, y + u * 0.9, 1.5, h * 0.5);
          c.globalAlpha = 1;
        }
      };
      for (let k = 0; k < 8; k++) {
        board(k, k, true, [a, b, a, e][k % 4]);
        board(k + 4, k - 3, false, [b, e, b, a][k % 4]);
      }
      break;
    }
    case 'tiles': {
      const n = 4;
      const q = s / n;
      for (let i = 0; i < n; i++) for (let j = 0; j < n; j++) {
        rect(c, d.line, i * q, j * q, q, q);
        roundRect(c, [a, b, e][(i * 2 + j) % 3], i * q + d.seam, j * q + d.seam, q - 2 * d.seam, q - 2 * d.seam, 7);
        c.globalAlpha = 0.5;
        line(c, d.shine, 3, [[i * q + q * 0.16, j * q + q * 0.34], [i * q + q * 0.34, j * q + q * 0.16]]);
        c.globalAlpha = 1;
        // A small diamond where four tiles meet.
        const m = 9;
        for (const [x, y] of [[i * q, j * q]] as const) {
          for (const dx of [0, s]) for (const dy of [0, s]) {
            poly(c, d.accent, [[x + dx, y + dy - m], [x + dx + m, y + dy], [x + dx, y + dy + m], [x + dx - m, y + dy]]);
          }
        }
      }
      break;
    }
    case 'checker': {
      const n = 4;
      const q = s / n;
      for (let i = 0; i < n; i++) for (let j = 0; j < n; j++) {
        rect(c, d.line, i * q, j * q, q, q);
        roundRect(c, (i + j) % 2 === 0 ? a : b, i * q + 1, j * q + 1, q - 2, q - 2, 3);
        c.globalAlpha = 0.14;
        line(c, (i + j) % 2 === 0 ? b : a, 2, [[i * q + q * 0.2, j * q + q * (0.3 + 0.3 * rnd())], [i * q + q * 0.5, j * q + q * 0.5], [i * q + q * 0.8, j * q + q * (0.4 + 0.4 * rnd())]]);
        c.globalAlpha = 1;
      }
      break;
    }
    case 'sand':
      paintSand(c, s, d);
      break;
    case 'terrazzo': {
      const chips = d.tones.slice(1);
      for (let i = 0; i < 190; i++) {
        const x = rnd() * s;
        const y = rnd() * s;
        const r = 4 + rnd() * 9;
        const turn = rnd() * Math.PI;
        const sides = 4 + Math.floor(rnd() * 3);
        const pts = Array.from({ length: sides }, (_, k) => {
          const t = turn + (k / sides) * Math.PI * 2;
          const q = r * (0.7 + 0.45 * rnd());
          return [Math.cos(t) * q, Math.sin(t) * q * 0.8] as const;
        });
        const tone = chips[i % chips.length];
        for (const dx of [-s, 0, s]) for (const dy of [-s, 0, s]) {
          if (x + dx < -16 || x + dx > s + 16 || y + dy < -16 || y + dy > s + 16) continue;
          poly(c, tone, pts.map(([px, py]) => [px + x + dx, py + y + dy] as const));
        }
      }
      rect(c, d.line, 0, 0, s, 2);
      rect(c, d.line, 0, 0, 2, s);
      break;
    }
    case 'carpet': {
      // Soft carpet squares: the pile runs the other way on every second one.
      const n = 2;
      const q = s / n;
      for (let i = 0; i < n; i++) for (let j = 0; j < n; j++) rect(c, (i + j) % 2 === 0 ? a : b, i * q, j * q, q, q);
      for (let i = 0; i < 2600; i++) {
        const x = rnd() * s;
        const y = rnd() * s;
        const along = (Math.floor(x / q) + Math.floor(y / q)) % 2 === 0;
        c.globalAlpha = 0.35 + 0.3 * rnd();
        rect(c, i % 2 === 0 ? e : d.line, x, y, along ? 7 : 2, along ? 2 : 7);
      }
      c.globalAlpha = 1;
      break;
    }
  }
}

// ---- Walls ----------------------------------------------------------------------------------------------

export function flower(c: Paint, petal: string, heart: string, x: number, y: number, r: number, turn: number): void {
  for (let k = 0; k < 5; k++) {
    const t = turn + (k / 5) * Math.PI * 2;
    blob(c, petal, x + Math.cos(t) * r * 0.62, y + Math.sin(t) * r * 0.62, r * 0.52, r * 0.36, t);
  }
  blob(c, heart, x, y, r * 0.24);
}

export function cloud(c: Paint, color: string, x: number, y: number, r: number): void {
  blob(c, color, x, y, r, r * 0.72);
  blob(c, color, x - r * 0.95, y + r * 0.22, r * 0.68, r * 0.5);
  blob(c, color, x + r * 0.95, y + r * 0.18, r * 0.75, r * 0.54);
}

export function star(c: Paint, color: string, x: number, y: number, r: number, turn = -Math.PI / 2): void {
  poly(c, color, Array.from({ length: 10 }, (_, k) => {
    const t = turn + (k / 10) * Math.PI * 2;
    const q = k % 2 === 0 ? r : r * 0.48;
    return [x + Math.cos(t) * q, y + Math.sin(t) * q] as const;
  }));
}

/** Painted walls: the colour with a small pattern, and a lighter panelled lower part with a rail. */
export function paintedWall(c: Paint, w: number, h: number, d: WallDecor, motif: () => void): void {
  const [base, light, accent] = d.tones;
  rect(c, base, 0, 0, w, h);
  motif();
  const top = h * 0.7;
  rect(c, mixHex(base, light, 0.72), 0, top, w, h - top);
  rect(c, light, 0, top, w, 9);
  rect(c, accent, 0, top + 9, w, 3);
  const n = 8;
  for (let i = 0; i < n; i++) {
    const x = (i * w) / n + 14;
    const pw = w / n - 28;
    roundRect(c, mixHex(base, accent, 0.45), x, top + 28, pw, h - top - 62, 8);
    roundRect(c, mixHex(base, light, 0.6), x + 3, top + 31, pw - 6, h - top - 68, 6);
  }
}

function chalkDoodles(c: Paint, w: number, h: number, d: WallDecor): void {
  const [board, white, pink, yellow, blue] = d.tones;
  const rnd = seeded(77);
  rect(c, board, 0, 0, w, h);
  // Wiped chalk.
  for (let i = 0; i < 26; i++) {
    c.globalAlpha = 0.05;
    wrapX(w, rnd() * w, 90, x => blob(c, white, x, 60 + rnd() * (h - 120), 60 + rnd() * 40, 10 + rnd() * 16, -0.3));
  }
  c.globalAlpha = 0.9;
  const at = (x: number, y: number, s: number, pts: ReadonlyArray<readonly [number, number]>, color: string, width = 4) =>
    line(c, color, width, pts.map(([px, py]) => [x + px * s, y + py * s] as const));
  const ring = (x: number, y: number, r: number, color: string) => {
    c.strokeStyle = color;
    c.lineWidth = 4;
    c.beginPath();
    c.ellipse(x, y, r, r, 0, 0, Math.PI * 2);
    c.stroke();
  };
  // A cat.
  const cat = [120, 250] as const;
  ring(cat[0], cat[1], 44, white);
  at(cat[0], cat[1], 44, [[-0.85, -0.52], [-0.8, -1.35], [-0.25, -0.95]], white);
  at(cat[0], cat[1], 44, [[0.85, -0.52], [0.8, -1.35], [0.25, -0.95]], white);
  blob(c, white, cat[0] - 16, cat[1] - 4, 4, 6);
  blob(c, white, cat[0] + 16, cat[1] - 4, 4, 6);
  at(cat[0], cat[1], 44, [[-0.2, 0.3], [0, 0.42], [0.2, 0.3]], pink);
  for (const s of [-1, 1]) for (const y of [0.15, 0.35]) at(cat[0], cat[1], 44, [[s * 0.62, y], [s * 1.35, y + (y > 0.2 ? 0.12 : -0.08)]], white, 3);
  // A light bulb.
  ring(330, 170, 36, yellow);
  at(330, 170, 36, [[-0.4, 1.05], [0.4, 1.05]], yellow);
  at(330, 170, 36, [[-0.3, 1.35], [0.3, 1.35]], yellow);
  at(330, 170, 36, [[-0.3, 0.2], [-0.12, -0.25], [0.12, 0.2], [0.3, -0.25]], yellow, 3);
  for (let k = 0; k < 7; k++) {
    const t = Math.PI * (1 + k / 6);
    at(330, 170, 36, [[Math.cos(t) * 1.35, Math.sin(t) * 1.35], [Math.cos(t) * 1.7, Math.sin(t) * 1.7]], yellow, 3);
  }
  // Boxes and arrows: a plan with nothing written in it.
  for (const [i, col] of [[0, blue], [1, pink], [2, white]] as const) {
    const x = 430 + i * 112;
    at(x, 300, 66, [[0, 0], [1.05, 0], [1.05, 0.72], [0, 0.72], [0, 0]], col);
    if (i < 2) at(x, 300, 66, [[1.2, 0.36], [1.55, 0.36], [1.42, 0.24]], white, 3);
  }
  // A heart, a rocket, stars, a planet, a flower, waves.
  at(610, 160, 34, [[0, 0.9], [-0.95, -0.05], [-0.85, -0.6], [-0.4, -0.75], [0, -0.35], [0.4, -0.75], [0.85, -0.6], [0.95, -0.05], [0, 0.9]], pink);
  at(860, 200, 60, [[0, -1], [0.34, -0.45], [0.34, 0.55], [-0.34, 0.55], [-0.34, -0.45], [0, -1]], white);
  at(860, 200, 60, [[0.34, 0.2], [0.62, 0.72], [0.34, 0.55]], white);
  at(860, 200, 60, [[-0.34, 0.2], [-0.62, 0.72], [-0.34, 0.55]], white);
  ring(860, 178, 11, blue);
  at(860, 200, 60, [[-0.18, 0.7], [0, 1.15], [0.18, 0.7]], yellow);
  ring(985, 330, 26, blue);
  at(985, 330, 26, [[-1.6, 0.4], [0, 0.55], [1.4, -0.3]], blue, 3);
  c.globalAlpha = 0.85;
  for (const [x, y, r, col] of [[230, 110, 13, yellow], [720, 110, 11, white], [760, 220, 14, yellow], [470, 120, 10, pink], [960, 120, 14, yellow], [40, 130, 11, blue]] as const) star(c, col, x, y, r);
  flower(c, pink, yellow, 270, 350, 26, 0.2);
  at(270, 350, 26, [[0, 0.8], [0.1, 1.9]], blue, 3);
  c.globalAlpha = 0.6;
  at(60, 400, 30, Array.from({ length: 22 }, (_, i) => [i * 0.5, Math.sin(i * 0.9) * 0.32] as const), blue, 3);
  c.globalAlpha = 1;
  // The ledge with chalks.
  rect(c, '#c79a6b', 0, h - 74, w, 12);
  rect(c, '#a87b50', 0, h - 62, w, 4);
  [white, pink, yellow, blue].forEach((col, i) => {
    for (const x of [90, 560]) roundRect(c, col, x + i * 34, h - 81, 24, 7, 3);
  });
  rect(c, mixHex(board, '#1f352d', 0.4), 0, h - 58, w, 58);
}

const SPINES = ['#d9705f', '#f0b45b', '#6fa8a0', '#7d92c4', '#e7a7b4', '#93b86f', '#f3e3c3', '#a98ac0', '#5f7f9e', '#e58c5a'] as const;

function bookWall(c: Paint, w: number, h: number, d: WallDecor): void {
  const [wood, light, dark] = d.tones;
  const rnd = seeded(2027);
  rect(c, dark, 0, 0, w, h);
  const shelves = 5;
  const bays = 4;
  const sh = h / shelves;
  const bw = w / bays;
  for (let r = 0; r < shelves; r++) for (let b = 0; b < bays; b++) {
    const x0 = b * bw + 10;
    const x1 = (b + 1) * bw - 10;
    const floor = (r + 1) * sh - 9;
    rect(c, mixHex(dark, '#3d2a1c', 0.35), x0, r * sh, x1 - x0, sh);
    let x = x0 + 5;
    const treat = (r * 3 + b * 5) % 7;
    const gap = x0 + (x1 - x0) * (0.3 + 0.35 * rnd());
    let placedTreat = false;
    while (x < x1 - 14) {
      if (treat < 5 && !placedTreat && x > gap && x < x1 - 74) {
        placedTreat = true;
        const cx = x + 34;
        if (treat === 0) { // a small plant
          poly(c, '#e09a74', [[cx - 15, floor - 22], [cx + 15, floor - 22], [cx + 11, floor], [cx - 11, floor]]);
          for (const [dx, dy, t] of [[-13, -36, -0.7], [0, -44, 0], [13, -36, 0.7], [-6, -32, -0.3], [7, -32, 0.3]] as const) blob(c, t === 0 ? '#95c97f' : '#6fae6a', cx + dx, floor + dy, 8, 15, t);
        } else if (treat === 1) { // a round clock
          blob(c, '#f3cf73', cx, floor - 24, 23);
          blob(c, '#fffaf0', cx, floor - 24, 18);
          line(c, '#5b4634', 3, [[cx, floor - 36], [cx, floor - 24], [cx + 8, floor - 19]]);
        } else if (treat === 2) { // a teddy
          for (const s of [-1, 1]) blob(c, '#c98f5f', cx + s * 13, floor - 50, 8);
          blob(c, '#d9a270', cx, floor - 13, 17, 14);
          blob(c, '#d9a270', cx, floor - 38, 17, 15);
          blob(c, '#f6e2c6', cx, floor - 33, 8, 6);
          for (const s of [-1, 1]) blob(c, '#3d2a1c', cx + s * 7, floor - 42, 2.4);
          blob(c, '#3d2a1c', cx, floor - 35, 2.6, 2);
        } else if (treat === 3) { // a globe
          blob(c, '#7fc0dd', cx, floor - 32, 21);
          blob(c, '#93b86f', cx - 7, floor - 38, 9, 7);
          blob(c, '#93b86f', cx + 9, floor - 26, 7, 9);
          rect(c, '#b98a5e', cx - 3, floor - 12, 6, 8);
          roundRect(c, '#b98a5e', cx - 15, floor - 6, 30, 6, 3);
        } else { // a picture with a heart
          roundRect(c, '#fffaf0', cx - 26, floor - 52, 52, 50, 4);
          rect(c, '#f9d5dc', cx - 20, floor - 46, 40, 38);
          blob(c, '#e5788d', cx - 6, floor - 31, 7);
          blob(c, '#e5788d', cx + 6, floor - 31, 7);
          poly(c, '#e5788d', [[cx - 12, floor - 28], [cx + 12, floor - 28], [cx, floor - 14]]);
        }
        x += 70;
        continue;
      }
      const bookW = 11 + rnd() * 11;
      const bookH = sh * (0.56 + 0.26 * rnd());
      const col = SPINES[Math.floor(rnd() * SPINES.length)];
      if (x + bookW > x1 - 3) break;
      roundRect(c, col, x, floor - bookH, bookW, bookH, 2);
      rect(c, mixHex(col, '#ffffff', 0.55), x + 2, floor - bookH * 0.82, bookW - 4, 4);
      if (rnd() > 0.5) rect(c, mixHex(col, '#2b1d12', 0.3), x + 2, floor - bookH * 0.24, bookW - 4, 3);
      x += bookW + 1.5;
    }
    c.globalAlpha = 0.22;
    rect(c, '#2b1d12', x0, r * sh, x1 - x0, 13);
    c.globalAlpha = 1;
    rect(c, light, b * bw, floor, bw, 6);
    rect(c, wood, b * bw, floor + 6, bw, 4);
  }
  for (let b = 0; b <= bays; b++) {
    rect(c, wood, b * bw - 10, 0, 20, h);
    rect(c, light, b * bw - 10, 0, 5, h);
  }
}

function plantWall(c: Paint, w: number, h: number, d: WallDecor): void {
  const [mid, leaf, fresh, deep] = d.tones;
  const rnd = seeded(515);
  rect(c, deep, 0, 0, w, h);
  const layer = (n: number, colors: readonly string[], size: number) => {
    for (let i = 0; i < n; i++) {
      const x = rnd() * w;
      const y = rnd() * (h + 20) - 10;
      const t = Math.PI / 2 + (rnd() - 0.5) * 1.7;
      const r = size * (0.75 + 0.5 * rnd());
      const col = colors[Math.floor(rnd() * colors.length)];
      wrapX(w, x, r * 1.3, px => {
        blob(c, col, px, y, r, r * 0.46, t);
        line(c, mixHex(col, '#ffffff', 0.22), 1.6, [[px - Math.cos(t) * r * 0.7, y - Math.sin(t) * r * 0.7], [px + Math.cos(t) * r * 0.7, y + Math.sin(t) * r * 0.7]]);
      });
    }
  };
  layer(420, [deep, mid, mixHex(deep, mid, 0.5)], 25);
  layer(300, [mid, leaf], 22);
  layer(150, [leaf, fresh], 19);
  // Big monstera-like leaves.
  for (let i = 0; i < 9; i++) {
    const x = (i + 0.3 + rnd() * 0.4) * (w / 9);
    const y = 60 + rnd() * (h - 130);
    const r = 34 + rnd() * 10;
    const t = Math.PI / 2 + (rnd() - 0.5) * 0.9;
    wrapX(w, x, r * 1.2, px => {
      blob(c, mixHex(mid, fresh, 0.3), px, y, r, r * 0.78, t);
      for (let k = -2; k <= 2; k++) line(c, deep, 3, [[px + k * r * 0.24, y - r * 0.1], [px + k * r * 0.36, y + r * 0.62]]);
      line(c, fresh, 2.5, [[px, y - r * 0.8], [px, y + r * 0.8]]);
    });
  }
  // Little flowers.
  for (let i = 0; i < 26; i++) {
    const x = rnd() * w;
    const y = 24 + rnd() * (h - 48);
    const r = 10 + rnd() * 6;
    const col = ['#fffaf0', '#f8b8c6', '#ffd98a'][i % 3];
    const t = rnd() * 3;
    wrapX(w, x, r * 1.3, px => flower(c, col, i % 3 === 2 ? '#e58c5a' : '#f3c14f', px, y, r, t));
  }
}

/** Paints one repeating tile of a wall; the picture is as high as the wall. */
export function paintWall(c: Paint, w: number, h: number, d: WallDecor): void {
  const [base, light, accent] = d.tones;
  const rnd = seeded(d.key.length * 977);
  const top = h * 0.7;
  /** Places on a staggered grid over the upper part, repeating with the picture. */
  const spread = (cols: number, rows: number, draw: (x: number, y: number, i: number) => void) => {
    for (let r = 0; r < rows; r++) for (let k = 0; k < cols; k++) {
      const x = ((k + (r % 2 ? 0.75 : 0.25)) * w) / cols;
      draw(x, ((r + 0.5) * top) / rows, r * cols + k);
    }
  };
  switch (d.pattern) {
    case 'dots':
      paintedWall(c, w, h, d, () => spread(14, 6, (x, y, i) => blob(c, i % 3 === 0 ? accent : light, x, y, 6)));
      break;
    case 'leaves':
      paintedWall(c, w, h, d, () => spread(11, 5, (x, y, i) => {
        const t = i % 2 ? 0.6 : -0.6;
        blob(c, accent, x - 7, y, 11, 5, t);
        blob(c, light, x + 8, y - 4, 10, 4.5, -t);
      }));
      break;
    case 'clouds':
      paintedWall(c, w, h, d, () => spread(5, 3, (x, y, i) => {
        c.globalAlpha = 0.9;
        cloud(c, light, x + ((i * 37) % 40) - 20, y, 22 + ((i * 13) % 12));
        c.globalAlpha = 1;
        if (i % 2 === 0) star(c, accent, x + 74, y - 18, 7);
      }));
      break;
    case 'petals':
      paintedWall(c, w, h, d, () => {
        spread(8, 4, (x, y, i) => (i % 2 === 0
          ? flower(c, i % 4 === 0 ? light : accent, i % 4 === 0 ? accent : light, x, y, 17, i)
          : blob(c, mixHex(base, accent, 0.7), x, y, 8, 4.5, i)));
      });
      break;
    case 'stripes':
      paintedWall(c, w, h, d, () => {
        for (let i = 0; i < 16; i++) {
          rect(c, light, (i * w) / 16, 0, w / 32, h);
          rect(c, accent, (i * w) / 16 + w / 32 + w / 64 - 1, 0, 2, h);
        }
      });
      break;
    case 'brick': {
      rect(c, '#e9d3c3', 0, 0, w, h);
      const rows = 14;
      const bh = h / rows;
      const bw = w / 12;
      for (let r = 0; r < rows; r++) for (let k = 0; k < 12; k++) {
        const col = d.tones[Math.floor(rnd() * d.tones.length)];
        const high = rnd() > 0.7;
        wrapX(w, (k + (r % 2) / 2) * bw, bw, x => {
          roundRect(c, col, x + 2.5, r * bh + 2.5, bw - 5, bh - 5, 4);
          c.globalAlpha = 0.25;
          rect(c, '#ffffff', x + 7, r * bh + 5, bw - 14, 2);
          rect(c, '#5a2418', x + 6, r * bh + bh - 6, bw - 12, 2);
          if (high) blob(c, '#ffffff', x + bw * 0.6, r * bh + bh * 0.5, 7, 3);
          c.globalAlpha = 1;
        });
      }
      break;
    }
    case 'panel': {
      rect(c, base, 0, 0, w, h);
      const n = 16;
      for (let i = 0; i < n; i++) {
        const x = (i * w) / n;
        rect(c, [base, light, accent, light][(i * 3) % 4], x, 0, w / n, h);
        for (let k = 0; k < 5; k++) {
          const gx = x + 8 + rnd() * (w / n - 18);
          c.globalAlpha = 0.2 + 0.15 * rnd();
          line(c, accent, 2, Array.from({ length: 9 }, (_, j) => [gx + Math.sin(j * 0.8 + k) * 2.5, (j / 8) * h] as const));
        }
        c.globalAlpha = 1;
        rect(c, mixHex(accent, '#2b1a10', 0.45), x, 0, 4, h);
        c.globalAlpha = 0.35;
        rect(c, mixHex(light, '#ffffff', 0.35), x + 4, 0, 2, h);
        c.globalAlpha = 1;
      }
      rect(c, mixHex(accent, '#2b1a10', 0.3), 0, h * 0.69, w, 4);
      rect(c, mixHex(light, '#ffffff', 0.25), 0, h * 0.69 + 4, w, 12);
      rect(c, mixHex(accent, '#2b1a10', 0.3), 0, h * 0.69 + 16, w, 4);
      break;
    }
    case 'chalk':
      chalkDoodles(c, w, h, d);
      break;
    case 'books':
      bookWall(c, w, h, d);
      break;
    case 'plants':
      plantWall(c, w, h, d);
      break;
    case 'snowflakes':
      snowflakeWall(c, w, h, d);
      break;
    case 'halloween':
      halloweenWall(c, w, h, d);
      break;
  }
}

// ---- The view out of the windows ----------------------------------------------------------------------------

/** How dark it is outside, 0 by day to 1 at night, from the stars and the sky's own colour. */
export function night(sky: SkyState): number {
  return Math.min(1, sky.stars);
}

export function skyFill(c: Paint, w: number, h: number, top: string, bottom: string): void {
  const g = c.createLinearGradient(0, 0, 0, h);
  g.addColorStop(0, top);
  g.addColorStop(1, bottom);
  c.fillStyle = g;
  c.fillRect(0, 0, w, h);
}

export function stars(c: Paint, w: number, h: number, amount: number, seed: number, n: number): void {
  if (amount <= 0) return;
  const rnd = seeded(seed);
  for (let i = 0; i < n; i++) {
    const x = rnd() * w;
    const y = rnd() * h * 0.8;
    const big = i % 9 === 0;
    c.globalAlpha = amount * (big ? 1 : 0.55 + 0.45 * rnd());
    if (big) star(c, '#fff3c4', x, y, 4.2);
    else blob(c, '#ffffff', x, y, 0.9 + rnd() * 0.7);
  }
  c.globalAlpha = 1;
}

/** A crescent moon with a faint shine around it. */
export function moon(c: Paint, x: number, y: number, r: number): void {
  for (const k of [2, 1.6, 1.25]) {
    c.globalAlpha = 0.09;
    blob(c, '#fff3c4', x, y, r * k);
  }
  c.globalAlpha = 1;
  // Round the outside (open to the right), then back along a flatter inner curve through the same two tips.
  const tip = Math.PI * 0.3;
  const steps = Array.from({ length: 21 }, (_, i) => tip + ((Math.PI - tip) * 2 * i) / 20);
  poly(c, '#ffeeb0', [
    ...steps.map(t => [x + Math.cos(t) * r, y + Math.sin(t) * r] as const),
    ...[...steps].reverse().map(t => {
      const px = Math.cos(tip);
      return [x + (px + (Math.cos(t) - px) * 0.42) * r, y + Math.sin(t) * r * 0.99] as const;
    }),
  ]);
}

export function hills(c: Paint, w: number, h: number, color: string, y: number, high: number, waves: number, phase: number): void {
  const pts: Array<readonly [number, number]> = [[0, h]];
  for (let i = 0; i <= 60; i++) {
    const x = (i / 60) * w;
    pts.push([x, y - high * (0.5 + 0.5 * Math.sin((x / w) * Math.PI * 2 * waves + phase))]);
  }
  pts.push([w, h]);
  poly(c, color, pts);
}

function pine(c: Paint, color: string, x: number, y: number, s: number, snow: string | null): void {
  rect(c, '#7b5a43', x - s * 0.07, y - s * 0.2, s * 0.14, s * 0.22);
  for (const [base, width] of [[0.15, 0.42], [0.42, 0.33], [0.68, 0.23]] as const) {
    poly(c, color, [[x - s * width, y - s * base], [x + s * width, y - s * base], [x, y - s * (base + 0.42)]]);
    if (snow) poly(c, snow, [[x - s * width * 0.45, y - s * (base + 0.23)], [x + s * width * 0.45, y - s * (base + 0.23)], [x, y - s * (base + 0.42)]]);
  }
}

/** Paints the view for all windows side by side; `n` panes, each `w / n` wide. */
export function paintView(c: Paint, w: number, h: number, n: number, scene: WindowScene, sky: SkyState): void {
  if (scene === 'fireworks' || scene === 'full-moon' || scene === 'blossom') {
    paintSeasonView(c, w, h, n, scene, sky);
    return;
  }
  const dark = night(sky);
  const pane = w / n;
  const shade = (hex: string, to = '#1d2750', most = 0.72) => mixHex(hex, to, dark * most);
  const paneAt = (i: number, x: number) => (Math.min(i, n - 1) + x) * pane;
  switch (scene) {
    case 'sky':
    case 'city':
    case 'sea':
    case 'forest':
      skyFill(c, w, h, sky.top, sky.bottom);
      stars(c, w, h, sky.stars, 11, n * 14);
      if (dark < 0.35) {
        c.globalAlpha = scene === 'sky' ? 0.75 : 0.9;
        for (let i = 0; i < n; i++) cloud(c, '#ffffff', paneAt(i, 0.3 + ((i * 0.37) % 0.5)), h * (0.24 + ((i * 0.29) % 0.24)), 9 + ((i * 5) % 6));
        c.globalAlpha = 1;
      } else moon(c, paneAt(1, 0.68), h * 0.27, 10);
      break;
    case 'rain':
      skyFill(c, w, h, shade('#8fa3b8'), shade('#c9d5df'));
      for (let i = 0; i < n * 2; i++) cloud(c, shade(i % 2 ? '#a9b8c8' : '#b9c6d3'), ((i + 0.4) / (n * 2)) * w, h * (0.1 + ((i * 0.31) % 0.16)), 17);
      break;
    case 'snow':
      skyFill(c, w, h, shade('#a9c3dc'), shade('#eaf1f8'));
      stars(c, w, h, sky.stars * 0.5, 23, n * 8);
      break;
    case 'stars': {
      // Always a clear night, whatever the hour.
      skyFill(c, w, h, '#151b45', '#5b4f95');
      for (let i = 0; i < 46; i++) {
        c.globalAlpha = 0.07;
        blob(c, i % 2 ? '#c9a6f0' : '#8fc4f2', (i / 46) * w, h * (0.42 + 0.22 * Math.sin(i * 0.23)), 26, 13, -0.3);
      }
      c.globalAlpha = 1;
      stars(c, w, h, 1, 41, n * 26);
      moon(c, paneAt(1, 0.6), h * 0.3, 13);
      // A ringed planet and a shooting star.
      const [px, py] = [paneAt(3, 0.5), h * 0.36];
      blob(c, '#f2b38c', px, py, 11);
      blob(c, '#e79a78', px + 2, py + 4, 9, 4);
      line(c, '#fbe0b8', 2.4, [[px - 20, py + 6], [px - 6, py + 5], [px + 8, py + 1], [px + 20, py - 6]]);
      line(c, '#ffffff', 1.6, [[paneAt(2, 0.25), h * 0.5], [paneAt(2, 0.55), h * 0.3]]);
      star(c, '#fff3c4', paneAt(2, 0.24), h * 0.51, 5);
      hills(c, w, h, '#2b2a5e', h * 0.94, h * 0.14, n * 0.8, 0.6);
      break;
    }
  }
  switch (scene) {
    case 'city': {
      const rnd = seeded(99);
      const rows = [
        { color: shade('#b9cde2'), y: 0.46, vary: 0.24, step: 24 },
        { color: '', y: 0.68, vary: 0.26, step: 30 },
      ];
      const fronts = ['#f3b6a0', '#f6d9a0', '#a9cfc0', '#c3b7e0', '#f0c1cf', '#9fc0e0'].map(x => shade(x));
      for (const [k, row] of rows.entries()) {
        let x = -6;
        let i = 0;
        while (x < w) {
          const bw = row.step * (0.75 + 0.5 * rnd());
          const y = h * (row.y - row.vary * rnd() + (k ? 0.06 : 0));
          const col = k ? fronts[i % fronts.length] : row.color;
          rect(c, col, x, y, bw - 1.5, h - y);
          if (k) {
            if (i % 3 === 0) poly(c, col, [[x, y + 0.5], [x + bw - 1.5, y + 0.5], [x + (bw - 1.5) / 2, y - 9]]);
            else if (i % 3 === 1) rect(c, col, x + bw * 0.4, y - 8, 2.2, 9);
            for (let wy = y + 6; wy < h - 5; wy += 9) for (let wx = x + 4; wx < x + bw - 7; wx += 8) {
              const lit = rnd() < 0.62;
              rect(c, dark > 0.3 ? (lit ? '#ffe08a' : shade('#7d86a8')) : mixHex(col, '#ffffff', 0.55), wx, wy, 4, 5);
            }
          }
          x += bw;
          i++;
        }
      }
      break;
    }
    case 'sea': {
      const level = h * 0.56;
      if (dark < 0.35) {
        blob(c, '#ffe9a8', paneAt(2, 0.5), h * 0.27, 11);
      }
      rect(c, shade('#5fb2d6'), 0, level, w, h - level);
      rect(c, shade('#7cc6e2'), 0, level + h * 0.12, w, h * 0.12);
      hills(c, w, h, shade('#a7ddec'), h * 0.84, h * 0.05, n * 2, 0);
      hills(c, w, h, shade('#f7e3b8'), h * 0.94, h * 0.07, n, 1.2);
      c.globalAlpha = 0.6;
      for (let i = 0; i < n * 4; i++) line(c, '#ffffff', 1.4, [[((i + 0.2) / (n * 4)) * w, level + 6 + ((i * 7) % 16)], [((i + 0.5) / (n * 4)) * w, level + 6 + ((i * 7) % 16)]]);
      c.globalAlpha = 1;
      // Sailing boats, a lighthouse, a parasol.
      for (const [i, s, col] of [[0, 1, '#ff9a86'], [3, 0.8, '#ffd27a']] as const) {
        const x = paneAt(i, 0.62);
        const y = level + 10;
        poly(c, shade('#fffaf0'), [[x + 1, y - 26 * s], [x + 1, y - 3], [x + 16 * s, y - 3]]);
        poly(c, shade(col), [[x - 1, y - 21 * s], [x - 1, y - 3], [x - 12 * s, y - 3]]);
        poly(c, shade('#c9744f'), [[x - 15 * s, y - 2], [x + 18 * s, y - 2], [x + 12 * s, y + 5], [x - 10 * s, y + 5]]);
      }
      const lx = paneAt(4, 0.55);
      blob(c, shade('#8a7f79'), lx, level + 5, 20, 8);
      poly(c, shade('#fffaf0'), [[lx - 7, level], [lx + 7, level], [lx + 5, level - 32], [lx - 5, level - 32]]);
      rect(c, shade('#e5705f'), lx - 6.4, level - 13, 12.8, 7);
      rect(c, shade('#e5705f'), lx - 5.6, level - 27, 11.2, 6);
      rect(c, dark > 0.3 ? '#ffe08a' : '#9fd0ea', lx - 4, level - 39, 8, 7);
      poly(c, shade('#e5705f'), [[lx - 7, level - 39], [lx + 7, level - 39], [lx, level - 46]]);
      const ux = paneAt(1, 0.42);
      line(c, shade('#c79a6b'), 2, [[ux, h * 0.94], [ux + 2, h * 0.7]]);
      poly(c, shade('#ff9a86'), [[ux - 15, h * 0.75], [ux + 18, h * 0.73], [ux + 2, h * 0.6]]);
      poly(c, shade('#fffaf0'), [[ux - 4, h * 0.745], [ux + 8, h * 0.735], [ux + 2, h * 0.6]]);
      break;
    }
    case 'forest':
    case 'snow': {
      const white = scene === 'snow';
      hills(c, w, h, shade(white ? '#d3e0ee' : '#b4d6b8'), h * 0.68, h * 0.2, n * 0.7, 0.4);
      hills(c, w, h, shade(white ? '#e6eef7' : '#93c08f'), h * 0.84, h * 0.14, n * 0.9, 2.1);
      const rnd = seeded(white ? 8 : 5);
      const greens = white ? ['#7fa79a', '#6f9a90', '#8db5a4'] : ['#5c9a68', '#4b8a5c', '#73ad72'];
      for (let i = 0; i < n * 5; i++) pine(c, shade(greens[i % 3]), ((i + 0.2 + rnd() * 0.6) / (n * 5)) * w, h * (0.86 + 0.08 * rnd()), h * (0.36 + 0.22 * rnd()), white ? shade('#ffffff') : null);
      hills(c, w, h, shade(white ? '#ffffff' : '#a9d08f'), h * 0.98, h * 0.1, n * 1.3, 1);
      if (white) {
        const x = paneAt(2, 0.56);
        blob(c, shade('#ffffff'), x, h * 0.84, 11);
        blob(c, shade('#ffffff'), x, h * 0.65, 8);
        poly(c, '#f39a4f', [[x, h * 0.65 - 1.5], [x, h * 0.65 + 2], [x + 8, h * 0.65 + 1]]);
        for (const s of [-1, 1]) blob(c, '#3a3f55', x + s * 3 , h * 0.63, 1.1);
        rect(c, shade('#e5705f'), x - 7, h * 0.71, 14, 3.4);
        rect(c, shade('#5b6f9e'), x - 7, h * 0.575, 14, 2.4);
        rect(c, shade('#5b6f9e'), x - 4.5, h * 0.5, 9, 7);
        for (const i of [0, 3]) { // a cottage with a lit window
          const cx = paneAt(i, 0.66);
          rect(c, shade('#c98f6b'), cx - 13, h * 0.7, 26, h * 0.2);
          poly(c, shade('#ffffff'), [[cx - 18, h * 0.71], [cx + 18, h * 0.71], [cx, h * 0.53]]);
          rect(c, '#ffe08a', cx - 5, h * 0.75, 9, 8);
        }
      } else {
        // A deer family of two and mushrooms.
        const x = paneAt(1, 0.6);
        for (const [dx, s] of [[0, 1], [24, 0.65]] as const) {
          blob(c, shade('#c98f5f'), x + dx, h * 0.84, 10 * s, 5.5 * s);
          blob(c, shade('#c98f5f'), x + dx - 11 * s, h * 0.84 - 9 * s, 4.4 * s, 3.4 * s);
          line(c, shade('#c98f5f'), 3 * s, [[x + dx - 7 * s, h * 0.84 - 2 * s], [x + dx - 10 * s, h * 0.84 - 8 * s]]);
          for (const lx of [-6, -3, 4, 7]) line(c, shade('#a8744a'), 1.7 * s, [[x + dx + lx * s, h * 0.84 + 3 * s], [x + dx + lx * s, h * 0.84 + 13 * s]]);
          if (s === 1) for (const t of [-1, 1]) line(c, shade('#8a6343'), 1.3, [[x - 11, h * 0.84 - 12], [x - 11 + t * 4, h * 0.84 - 19], [x - 11 + t * 7, h * 0.84 - 20]]);
          for (const [a, b] of [[-3, -2], [2, -3], [5, -1]] as const) blob(c, shade('#fbe9d2'), x + dx + a * s, h * 0.84 + b * s, 1 * s);
        }
        for (const [i, f] of [[0, 0.3], [2, 0.35], [3, 0.7], [4, 0.4]] as const) {
          const mx = paneAt(i, f);
          rect(c, shade('#fffaf0'), mx - 2, h * 0.92, 4, 7);
          blob(c, shade('#e5705f'), mx, h * 0.92, 7, 4.4);
          blob(c, '#ffffff', mx - 2.4, h * 0.91, 1.1);
          blob(c, '#ffffff', mx + 2.6, h * 0.905, 1.1);
        }
      }
      break;
    }
    case 'rain': {
      hills(c, w, h, shade('#94b0a8'), h * 0.78, h * 0.18, n * 0.8, 0.2);
      hills(c, w, h, shade('#7fa392'), h * 0.92, h * 0.1, n * 1.1, 1.5);
      for (const [i, f, col] of [[0, 0.55, '#f08d7c'], [2, 0.4, '#f3cf73'], [3, 0.62, '#7fb4dd'], [4, 0.45, '#c39ae0']] as const) { // umbrellas passing by
        const x = paneAt(i, f);
        const y = h * 0.74;
        line(c, shade('#6b5a4c'), 1.6, [[x, y], [x, y + 15]]);
        c.fillStyle = shade(col, '#1d2750', 0.45);
        c.beginPath();
        c.ellipse(x, y, 14, 11, 0, Math.PI, Math.PI * 2);
        c.fill();
        c.globalAlpha = 0.35;
        c.fillStyle = '#ffffff';
        c.beginPath();
        c.ellipse(x, y, 5, 11, 0, Math.PI, Math.PI * 2);
        c.fill();
        c.globalAlpha = 1;
      }
      // Drops that ran down the glass.
      const rnd = seeded(31);
      for (let i = 0; i < n * 9; i++) {
        const x = rnd() * w;
        const y = rnd() * h * 0.85;
        c.globalAlpha = 0.5;
        line(c, '#ffffff', 1, [[x, y], [x, y + 4 + rnd() * 8]]);
        blob(c, '#ffffff', x, y + 10, 1.5, 2);
      }
      c.globalAlpha = 1;
      break;
    }
    default:
      break;
  }
}
