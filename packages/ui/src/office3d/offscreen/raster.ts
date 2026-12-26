// A small software renderer for the shop's thumbnails (scripts/make-thumbs.mjs): triangles in, a picture with a
// transparent ground out. No canvas, no WebGL, no browser: plain arithmetic, so the same input gives the same pixels
// on every machine, and nothing has to be installed to make or check the pictures. Not part of the app's bundle.
// Covered by test/office3d/thumbs.test.ts.

/** Triangles with per-corner data, all in one frame: +y up, +z towards the front of the thing. */
export interface Soup {
  /** x, y, z of every corner, three corners a triangle. */
  position: Float32Array;
  normal: Float32Array;
  /** Linear r, g, b of every corner. */
  color: Float32Array;
}

export interface View {
  /** Degrees the camera stands to the right of the front, and above it. */
  yaw: number;
  pitch: number;
  /** Degrees the picture is turned to the right: long thin things fill it from corner to corner. */
  roll?: number;
  /** Part of the thing to show, in its own frame; all of it when absent. */
  crop?: { min: readonly [number, number, number]; max: readonly [number, number, number] };
  /** A soft shadow on the ground it stands on. */
  shadow?: boolean;
}

/** Straight (not premultiplied) sRGB with alpha, row by row from the top. */
export interface Picture { size: number; rgba: Uint8Array }

/** Samples per pixel along each side. */
const FINE = 4;
/** Free pixels around the thing. */
const MARGIN = 5;
/**
 * The thin line around the thing: dark around light parts, which so stand out on a white ground, and light around dark
 * ones (black headphones, black trousers) for the dark theme. In between the one fades into the other.
 */
const EDGE = { rgb: [58, 48, 66], alpha: 0.34 } as const;
const LIGHT_EDGE = { rgb: [226, 230, 240], alpha: 0.78 } as const;
/** Brightness (sRGB, 0..255) of the parts next to it where the line is all light, and where it is all dark. */
const DARK_PART = [84, 128] as const;
const SHADOW = { rgb: [58, 48, 66], alpha: 0.2 } as const;

const toSrgb = (l: number) => (l <= 0.0031308 ? l * 12.92 : 1.055 * Math.pow(l, 1 / 2.4) - 0.055);
const clamp01 = (v: number) => Math.min(1, Math.max(0, v));

/** Light in the camera's frame: the main lamp stands high at the left, a weak one at the right. */
const KEY = unit(-0.5, 0.75, 0.62);
const FILL = unit(0.8, 0.15, 0.5);
function unit(x: number, y: number, z: number): readonly [number, number, number] {
  const l = Math.hypot(x, y, z);
  return [x / l, y / l, z / l];
}

export function render(soup: Soup, view: View, size: number): Picture {
  const n = soup.position.length / 3;
  const [cy, sy] = [Math.cos((view.yaw * Math.PI) / 180), Math.sin((view.yaw * Math.PI) / 180)];
  const [cp, sp] = [Math.cos((view.pitch * Math.PI) / 180), Math.sin((view.pitch * Math.PI) / 180)];
  const [cr, sr] = [Math.cos(((view.roll ?? 0) * Math.PI) / 180), Math.sin(((view.roll ?? 0) * Math.PI) / 180)];
  /** Into the camera's frame: x to the right, y up, z towards the camera. */
  const turn = (x: number, y: number, z: number): [number, number, number] => {
    const [a, b] = [x * cy - z * sy, x * sy + z * cy];
    const up = y * cp - b * sp;
    return [a * cr + up * sr, up * cr - a * sr, y * sp + b * cp];
  };
  const seen = new Float64Array(n * 3);
  const box = { x0: Infinity, x1: -Infinity, y0: Infinity, y1: -Infinity };
  const grow = ([x, y]: readonly number[]) => {
    box.x0 = Math.min(box.x0, x); box.x1 = Math.max(box.x1, x);
    box.y0 = Math.min(box.y0, y); box.y1 = Math.max(box.y1, y);
  };
  const ground = { y: Infinity, x0: Infinity, x1: -Infinity, z0: Infinity, z1: -Infinity };
  for (let i = 0; i < n; i++) {
    const [x, y, z] = [soup.position[i * 3], soup.position[i * 3 + 1], soup.position[i * 3 + 2]];
    const p = turn(x, y, z);
    seen.set(p, i * 3);
    if (!view.crop) grow(p);
    ground.y = Math.min(ground.y, y);
    ground.x0 = Math.min(ground.x0, x); ground.x1 = Math.max(ground.x1, x);
    ground.z0 = Math.min(ground.z0, z); ground.z1 = Math.max(ground.z1, z);
  }
  if (view.crop) {
    const { min, max } = view.crop;
    for (const x of [min[0], max[0]]) for (const y of [min[1], max[1]]) for (const z of [min[2], max[2]]) grow(turn(x, y, z));
  }
  const px = size * FINE;
  const scale = (px - 2 * MARGIN * FINE) / Math.max(box.x1 - box.x0, box.y1 - box.y0, 1e-6);
  const [mx, my] = [(box.x0 + box.x1) / 2, (box.y0 + box.y1) / 2];
  const toX = (x: number) => px / 2 + (x - mx) * scale;
  const toY = (y: number) => px / 2 - (y - my) * scale;

  const depth = new Float64Array(px * px).fill(-Infinity);
  const light = new Float32Array(px * px * 3);
  for (let t = 0; t + 2 < n; t += 3) triangle(t);

  function triangle(t: number): void {
    const at = [0, 1, 2].map(k => [toX(seen[(t + k) * 3]), toY(seen[(t + k) * 3 + 1]), seen[(t + k) * 3 + 2]]);
    const [[ax, ay, az], [bx, by, bz], [dx, dy, dz]] = at;
    const area = (bx - ax) * (dy - ay) - (dx - ax) * (by - ay);
    // Seen from behind (the picture's y runs down).
    if (!(area < -1e-9)) return;
    const x0 = Math.max(0, Math.ceil(Math.min(ax, bx, dx) - 0.5)), x1 = Math.min(px - 1, Math.floor(Math.max(ax, bx, dx) - 0.5));
    const y0 = Math.max(0, Math.ceil(Math.min(ay, by, dy) - 0.5)), y1 = Math.min(px - 1, Math.floor(Math.max(ay, by, dy) - 0.5));
    for (let y = y0; y <= y1; y++) for (let x = x0; x <= x1; x++) {
      const [cx, cyy] = [x + 0.5, y + 0.5];
      const u = ((cx - ax) * (dy - ay) - (dx - ax) * (cyy - ay)) / area;
      const v = ((bx - ax) * (cyy - ay) - (cx - ax) * (by - ay)) / area;
      const w = 1 - u - v;
      if (u < -1e-9 || v < -1e-9 || w < -1e-9) continue;
      const z = w * az + u * bz + v * dz;
      const i = y * px + x;
      if (z <= depth[i]) continue;
      depth[i] = z;
      const mix = (from: Float32Array, k: number) => w * from[t * 3 + k] + u * from[t * 3 + 3 + k] + v * from[t * 3 + 6 + k];
      const normal = turn(mix(soup.normal, 0), mix(soup.normal, 1), mix(soup.normal, 2));
      const l = Math.hypot(...normal) || 1;
      const along = (d: readonly [number, number, number]) => Math.max(0, (normal[0] * d[0] + normal[1] * d[1] + normal[2] * d[2]) / l);
      const up = 0.5 + 0.5 * (normal[1] / l);
      const bright = 0.44 + 0.22 * up + 0.58 * along(KEY) + 0.12 * along(FILL);
      for (let k = 0; k < 3; k++) light[i * 3 + k] = mix(soup.color, k) * bright;
    }
  }

  // Down to the picture's pixels: colours are averaged where something is.
  const color = new Float64Array(size * size * 3);
  const cover = new Float64Array(size * size);
  for (let i = 0; i < size * size; i++) {
    const [x, y] = [(i % size) * FINE, Math.floor(i / size) * FINE];
    let hits = 0;
    for (let k = 0; k < FINE * FINE; k++) {
      const j = (y + Math.floor(k / FINE)) * px + x + (k % FINE);
      if (depth[j] === -Infinity) continue;
      hits++;
      for (let c = 0; c < 3; c++) color[i * 3 + c] += Math.min(1, light[j * 3 + c]);
    }
    cover[i] = hits / (FINE * FINE);
    for (let c = 0; c < 3; c++) color[i * 3 + c] = hits ? toSrgb(color[i * 3 + c] / hits) * 255 : 0;
  }

  // What lies under it: the edge line, then the shadow on the ground.
  const middle = turn((ground.x0 + ground.x1) / 2, ground.y, (ground.z0 + ground.z1) / 2);
  const [gx, gy] = [toX(middle[0]) / FINE, toY(middle[1]) / FINE];
  const [rx, ry] = [Math.max(4, ((ground.x1 - ground.x0) / 2) * scale / FINE * 1.12), Math.max(3, ((ground.z1 - ground.z0) / 2) * sp * scale / FINE * 1.15 + 1.5)];
  const rgba = new Uint8Array(size * size * 4);
  for (let y = 0; y < size; y++) for (let x = 0; x < size; x++) {
    const i = y * size + x;
    let [near, around, weight] = [0, 0, 0];
    for (const [ox, oy, k] of [[1, 0, 1], [-1, 0, 1], [0, 1, 1], [0, -1, 1], [1, 1, 0.7], [1, -1, 0.7], [-1, 1, 0.7], [-1, -1, 0.7]]) {
      const [a, b] = [x + ox, y + oy];
      if (a < 0 || b < 0 || a >= size || b >= size) continue;
      const [j, w] = [b * size + a, cover[b * size + a] * k];
      near = Math.max(near, w);
      around += w * (0.299 * color[j * 3] + 0.587 * color[j * 3 + 1] + 0.114 * color[j * 3 + 2]);
      weight += w;
    }
    const dark = weight ? clamp01((DARK_PART[1] - around / weight) / (DARK_PART[1] - DARK_PART[0])) : 0;
    const blend = (a: number, b: number) => a + (b - a) * dark;
    const far = view.shadow ? Math.hypot((x + 0.5 - gx) / rx, (y + 0.5 - gy) / ry) : 2;
    const layers = [
      { rgb: [color[i * 3], color[i * 3 + 1], color[i * 3 + 2]], alpha: cover[i] },
      { rgb: EDGE.rgb.map((v, k) => blend(v, LIGHT_EDGE.rgb[k])), alpha: near * blend(EDGE.alpha, LIGHT_EDGE.alpha) },
      { rgb: SHADOW.rgb, alpha: SHADOW.alpha * clamp01((1.05 - far) / 0.55) },
    ];
    let [alpha, r, g, b] = [0, 0, 0, 0];
    for (const layer of layers) {
      const a = layer.alpha * (1 - alpha);
      r += layer.rgb[0] * a; g += layer.rgb[1] * a; b += layer.rgb[2] * a;
      alpha += a;
    }
    if (alpha < 0.02) continue;
    rgba.set([r / alpha, g / alpha, b / alpha, alpha * 255].map(v => Math.round(Math.min(255, v))), i * 4);
  }
  return { size, rgba };
}

/**
 * The same picture with at most `most` different colours, each pixel as an index into the palette: the box of colours
 * with the longest side is cut in the middle until there are enough. See-through colours count like the others.
 */
export function reduceColors(picture: Picture, most: number): { palette: number[][]; index: Uint8Array } {
  const known = new Map<number, number>();
  const pixels = picture.rgba.length / 4;
  const keyOf = (i: number) => (picture.rgba[i * 4] * 2 ** 24) + (picture.rgba[i * 4 + 1] << 16) + (picture.rgba[i * 4 + 2] << 8) + picture.rgba[i * 4 + 3];
  for (let i = 0; i < pixels; i++) known.set(keyOf(i), (known.get(keyOf(i)) ?? 0) + 1);
  const part = (key: number, k: number) => Math.floor(key / 2 ** (24 - k * 8)) % 256;
  type Box = { keys: number[]; axis: number; long: number };
  const boxOf = (keys: number[]): Box => {
    let [axis, long] = [0, -1];
    for (let k = 0; k < 4; k++) {
      let [low, high] = [255, 0];
      for (const key of keys) { low = Math.min(low, part(key, k)); high = Math.max(high, part(key, k)); }
      if (high - low > long) [axis, long] = [k, high - low];
    }
    return { keys, axis, long };
  };
  // Nothing at all stays exactly that.
  const clear = known.has(0);
  known.delete(0);
  const boxes = known.size ? [boxOf([...known.keys()].sort((a, b) => a - b))] : [];
  while (boxes.length + (clear ? 1 : 0) < most) {
    let at = -1;
    for (let i = 0; i < boxes.length; i++) if (boxes[i].keys.length > 1 && (at < 0 || boxes[i].long > boxes[at].long)) at = i;
    if (at < 0) break;
    const { keys, axis, long } = boxes[at];
    const low = Math.min(...keys.map(k => part(k, axis)));
    const cut = low + long / 2;
    boxes.splice(at, 1, boxOf(keys.filter(k => part(k, axis) <= cut)), boxOf(keys.filter(k => part(k, axis) > cut)));
  }
  const palette: number[][] = clear ? [[0, 0, 0, 0]] : [];
  const place = new Map<number, number>(clear ? [[0, 0]] : []);
  for (const { keys } of boxes) {
    const sum = [0, 0, 0, 0];
    let all = 0;
    for (const key of keys) {
      const w = known.get(key)!;
      all += w;
      for (let k = 0; k < 4; k++) sum[k] += part(key, k) * w;
      place.set(key, palette.length);
    }
    palette.push(sum.map(v => Math.round(v / all)));
  }
  return { palette, index: Uint8Array.from({ length: pixels }, (_, i) => place.get(keyOf(i))!) };
}
