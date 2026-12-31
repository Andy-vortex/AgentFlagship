// The outline of a person on the floor of the office, without a graphics card: the real models, posed and in clothes, drawn
// row by row by a small rasterizer from where the camera of the office looks, in the scene's own light (scene/Lights.tsx
// without its lamps, its shadows and the gloss of cloth) with the edge of light of scene/rimLight.ts, as roomPalette exposes it.
// Compared with pictures of a browser (block SW-E-rim: everybody in black, night, midday and evening) it says too much: there the
// floor has lighter boards and the last pixel of an edge is half floor. FLATTERS is by how much at most for trousers and skirts,
// where the outline is thinnest; for shoes it is up to 1.35, for sleeves up to 1.55, and those have more to spare.
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { inflateSync } from 'node:zlib';
import * as THREE from 'three';
import { GLTFLoader, type GLTF } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { clone as cloneSkinned } from 'three/examples/jsm/utils/SkeletonUtils.js';
import * as assets from '../../../../scripts/assets-notices.mjs';
import { DEFAULT_DIR } from '../../src/office3d/logic/cameraControl.ts';
import { lightAt, mixHex, type LightingTheme } from '../../src/office3d/logic/lighting.ts';
import { statureOf, type CharacterModel } from '../../src/office3d/logic/profile.ts';
import { REGION, REGION_ATTRIBUTE, createPersonMaterial, ensureOutfitRegions, roomPalette } from '../../src/office3d/scene/palette.ts';
import { rimLight, setRimLight } from '../../src/office3d/scene/rimLight.ts';

export type Rgb = readonly [number, number, number];
export type Part = 'top' | 'bottom' | 'shoe' | 'other' | 'head';
export const FLATTERS = 1.23;
export const luminance = ([r, g, b]: Rgb): number => 0.2126 * r + 0.7152 * g + 0.0722 * b;
export const linear = (hex: string): Rgb => new THREE.Color(hex).toArray() as unknown as Rgb;
export const contrast = (a: number, b: number): number => (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);

/** The colour map all characters share, in linear light. */
const palette = (() => {
  const file = readFileSync(path.join(assets.MODELS_DIR, 'characters/Textures/colormap.png'));
  const [width, height] = [file.readUInt32BE(16), file.readUInt32BE(20)];
  const data: Buffer[] = [];
  for (let at = 8; at < file.length; at += 12 + file.readUInt32BE(at)) {
    if (file.toString('latin1', at + 4, at + 8) === 'IDAT') data.push(file.subarray(at + 8, at + 8 + file.readUInt32BE(at)));
  }
  const raw = inflateSync(Buffer.concat(data)), stride = width * 4, out = new Uint8Array(stride * height);
  for (let y = 0; y < height; y++) {
    const kind = raw[y * (stride + 1)];
    for (let x = 0; x < stride; x++) {
      const left = x < 4 ? 0 : out[y * stride + x - 4], up = y ? out[(y - 1) * stride + x] : 0, corner = x < 4 || !y ? 0 : out[(y - 1) * stride + x - 4];
      const guess = left + up - corner, [a, b, c] = [Math.abs(guess - left), Math.abs(guess - up), Math.abs(guess - corner)];
      const from = [0, left, up, (left + up) >> 1, a <= b && a <= c ? left : b <= c ? up : corner][kind];
      out[y * stride + x] = raw[y * (stride + 1) + 1 + x] + from;
    }
  }
  const toLinear = (v: number) => new THREE.Color().setRGB(v / 255, 0, 0, THREE.SRGBColorSpace).r;
  return (u: number, v: number): Rgb => {
    const at = (Math.min(height - 1, Math.floor(v * height)) * width + Math.min(width - 1, Math.floor(u * width))) * 4;
    return [toLinear(out[at]), toLinear(out[at + 1]), toLinear(out[at + 2])];
  };
})();

const files = new Map<string, GLTF>();
export async function loadCharacter(model: string): Promise<void> {
  const file = readFileSync(path.join(assets.MODELS_DIR, model.replace(/^\/models\//, '')));
  const loader = new GLTFLoader().register(() => ({ name: 'no-images', loadTexture: () => Promise.resolve(new THREE.Texture()) }));
  files.set(model, await loader.parseAsync(file.buffer.slice(file.byteOffset, file.byteOffset + file.byteLength) as ArrayBuffer, ''));
}

/** What the camera sees of somebody who stands there: which part, how a face looks at the camera and the light, its own colour. */
export interface Seen { part: Part; nx: number; ny: number; nz: number; edge: number; rimEdge: number; own: Rgb }
export interface EdgeRun { part: Part; pixels: readonly Seen[] }
const [W, H] = [480, 640];
const PART_LIST: readonly (Part | null)[] = [null, 'top', 'bottom', 'shoe', 'other', 'head'];
const PART_CODE: Record<Part, number> = { top: 1, bottom: 2, shoe: 3, other: 4, head: 5 };

// Reusable scratch buffers for rasterization: zero per-pixel heap allocations across 1,000+ angles.
const partBuf = new Uint8Array(W * H);
const depthBuf = new Float64Array(W * H);
const nxBuf = new Float32Array(W * H);
const nyBuf = new Float32Array(W * H);
const nzBuf = new Float32Array(W * H);
const edgeBuf = new Float32Array(W * H);
const rimEdgeBuf = new Float32Array(W * H);
const ownIdxBuf = new Int32Array(W * H);

const posed = new Map<CharacterModel, THREE.Object3D>();
function posedOf(model: CharacterModel): THREE.Object3D {
  let root = posed.get(model);
  if (root) return root;
  const gltf = files.get(model)!;
  root = cloneSkinned(gltf.scene);
  root.scale.set(...(statureOf(model) as [number, number, number]));
  const mixer = new THREE.AnimationMixer(root);
  mixer.clipAction(gltf.animations.find(a => a.name === 'idle')!).play();
  mixer.update(0);
  root.traverse(o => {
    const mesh = o as THREE.SkinnedMesh;
    if (mesh.isSkinnedMesh && mesh.name === 'body-mesh') ensureOutfitRegions(mesh, model);
  });
  posed.set(model, root);
  return root;
}

const sharedCamera = new THREE.PerspectiveCamera(30, W / H, 0.05, 80);
sharedCamera.position.set(0, 0.38, 0).addScaledVector(new THREE.Vector3(DEFAULT_DIR.x, DEFAULT_DIR.y, DEFAULT_DIR.z), 2.4);
sharedCamera.lookAt(0, 0.38, 0);
sharedCamera.updateMatrixWorld();
const [CAM_X, CAM_Y, CAM_Z] = [sharedCamera.position.x, sharedCamera.position.y, sharedCamera.position.z];
const scratchMat = new THREE.Matrix4();
const scratchNmat = new THREE.Matrix3();
const scratchV3 = new THREE.Vector3();
const scratchN3 = new THREE.Vector3();
const scratchRn3 = new THREE.Vector3();
const scratchP3 = new THREE.Vector3();

function rasterize(model: CharacterModel, turn: number): { owns: Rgb[]; minY: number; maxY: number } {
  const root = posedOf(model);
  root.rotation.y = Math.atan2(DEFAULT_DIR.x, DEFAULT_DIR.z) + turn;
  root.updateMatrixWorld(true);
  partBuf.fill(0);
  depthBuf.fill(Infinity);
  const owns: Rgb[] = [];
  let minY = H, maxY = -1;
  root.traverse(o => {
    const mesh = o as THREE.SkinnedMesh;
    if (!mesh.isSkinnedMesh) return;
    const g = mesh.geometry, body = mesh.name === 'body-mesh';
    mesh.skeleton.update();
    const [position, normal, uv, skin] = ['position', 'normal', 'uv', 'skinIndex'].map(n => g.getAttribute(n) as THREE.BufferAttribute);
    const rimNormAttr = g.getAttribute('aRimNormal') as THREE.BufferAttribute | undefined;
    const nVerts = position.count;
    const wx = new Float64Array(nVerts), wy = new Float64Array(nVerts), wz = new Float64Array(nVerts);
    const fx = new Float64Array(nVerts), fy = new Float64Array(nVerts), fz = new Float64Array(nVerts);
    const rx = new Float64Array(nVerts), ry = new Float64Array(nVerts), rz = new Float64Array(nVerts);
    const sx = new Float64Array(nVerts), sy = new Float64Array(nVerts), sz = new Float64Array(nVerts), sw = new Float64Array(nVerts);
    for (let i = 0; i < nVerts; i++) {
      scratchMat.fromArray(mesh.skeleton.boneMatrices, skin.getX(i) * 16).multiply(mesh.bindMatrix).premultiply(mesh.bindMatrixInverse).premultiply(mesh.matrixWorld);
      scratchNmat.getNormalMatrix(scratchMat);
      scratchV3.fromBufferAttribute(position, i).applyMatrix4(scratchMat);
      scratchN3.fromBufferAttribute(normal, i).applyMatrix3(scratchNmat).normalize();
      if (rimNormAttr) scratchRn3.fromBufferAttribute(rimNormAttr, i).applyMatrix3(scratchNmat).normalize();
      else scratchRn3.copy(scratchN3);
      scratchP3.copy(scratchV3).project(sharedCamera);
      wx[i] = scratchV3.x; wy[i] = scratchV3.y; wz[i] = scratchV3.z;
      fx[i] = scratchN3.x; fy[i] = scratchN3.y; fz[i] = scratchN3.z;
      rx[i] = scratchRn3.x; ry[i] = scratchRn3.y; rz[i] = scratchRn3.z;
      sx[i] = ((scratchP3.x + 1) / 2) * W; sy[i] = ((1 - scratchP3.y) / 2) * H; sz[i] = scratchP3.z;
      sw[i] = 1 / scratchV3.applyMatrix4(sharedCamera.matrixWorldInverse).z;
    }
    const regionAttr = body ? g.getAttribute(REGION_ATTRIBUTE) as THREE.BufferAttribute : null;
    const count = g.index?.count ?? nVerts;
    for (let t = 0; t < count; t += 3) {
      const ia = g.index ? g.index.getX(t) : t;
      const ib = g.index ? g.index.getX(t + 1) : t + 1;
      const ic = g.index ? g.index.getX(t + 2) : t + 2;
      const ax = sx[ia], ay = sy[ia], bx = sx[ib], by = sy[ib], cx = sx[ic], cy = sy[ic];
      const area = (bx - ax) * (cy - ay) - (cx - ax) * (by - ay);
      if (Math.abs(area) < 1e-9) continue;
      const invArea = 1 / area;
      const flip = area > 0 ? -1 : 1;
      const region = regionAttr ? regionAttr.getX(ia) : REGION.head;
      const part: Part = !body ? 'head' : region === REGION.top ? 'top' : region === REGION.bottom ? 'bottom' : region === REGION.shoe ? 'shoe' : 'other';
      const pCode = PART_CODE[part];
      const ownIdx = owns.push(palette(uv.getX(ia), uv.getY(ia))) - 1;
      const y0 = Math.max(0, Math.floor(Math.min(ay, by, cy)));
      const y1 = Math.min(H - 1, Math.floor(Math.max(ay, by, cy)));
      const x0 = Math.max(0, Math.floor(Math.min(ax, bx, cx)));
      const x1 = Math.min(W - 1, Math.floor(Math.max(ax, bx, cx)));
      if (y0 < minY) minY = y0;
      if (y1 > maxY) maxY = y1;
      for (let y = y0; y <= y1; y++) {
        const py = y + 0.5;
        const rowOff = y * W;
        for (let x = x0; x <= x1; x++) {
          const px = x + 0.5;
          const q = ((px - ax) * (cy - ay) - (cx - ax) * (py - ay)) * invArea;
          const r = ((bx - ax) * (py - ay) - (px - ax) * (by - ay)) * invArea;
          const s = 1 - q - r;
          if (q < 0 || r < 0 || s < 0) continue;
          const z = s * sz[ia] + q * sz[ib] + r * sz[ic];
          const idx = rowOff + x;
          if (z >= depthBuf[idx]) continue;
          depthBuf[idx] = z;
          const wa = s * sw[ia], wb = q * sw[ib], wc = r * sw[ic];
          const invW = 1 / (wa + wb + wc);
          const sa = wa * invW, sb = wb * invW, sc = wc * invW;
          let nx = (sa * fx[ia] + sb * fx[ib] + sc * fx[ic]) * flip;
          let ny = (sa * fy[ia] + sb * fy[ib] + sc * fy[ic]) * flip;
          let nz = (sa * fz[ia] + sb * fz[ib] + sc * fz[ic]) * flip;
          const nLen = Math.hypot(nx, ny, nz) || 1;
          nx /= nLen; ny /= nLen; nz /= nLen;
          let rnx = (sa * rx[ia] + sb * rx[ib] + sc * rx[ic]) * flip;
          let rny = (sa * ry[ia] + sb * ry[ib] + sc * ry[ic]) * flip;
          let rnz = (sa * rz[ia] + sb * rz[ib] + sc * rz[ic]) * flip;
          const rnLen = Math.hypot(rnx, rny, rnz) || 1;
          rnx /= rnLen; rny /= rnLen; rnz /= rnLen;
          const vx = CAM_X - (sa * wx[ia] + sb * wx[ib] + sc * wx[ic]);
          const vy = CAM_Y - (sa * wy[ia] + sb * wy[ib] + sc * wy[ic]);
          const vz = CAM_Z - (sa * wz[ia] + sb * wz[ib] + sc * wz[ic]);
          const vLen = Math.hypot(vx, vy, vz) || 1;
          const dot = (nx * vx + ny * vy + nz * vz) / vLen;
          const rdot = (rnx * vx + rny * vy + rnz * vz) / vLen;
          partBuf[idx] = pCode;
          nxBuf[idx] = nx; nyBuf[idx] = ny; nzBuf[idx] = nz;
          edgeBuf[idx] = 1 - Math.min(1, Math.max(0, dot));
          rimEdgeBuf[idx] = 1 - Math.min(1, Math.max(0, rdot));
          ownIdxBuf[idx] = ownIdx;
        }
      }
    }
  });
  return { owns, minY, maxY };
}

function readSeen(idx: number, owns: readonly Rgb[]): Seen {
  return {
    part: PART_LIST[partBuf[idx]]!,
    nx: nxBuf[idx], ny: nyBuf[idx], nz: nzBuf[idx],
    edge: edgeBuf[idx], rimEdge: rimEdgeBuf[idx],
    own: owns[ownIdxBuf[idx]],
  };
}

/** Fast path for angle sweeps: returns only the horizontal silhouette edge runs without allocating 40k interior pixels. */
export function lookEdges(model: CharacterModel, turn = 0.35): readonly EdgeRun[] {
  const { owns, minY, maxY } = rasterize(model, turn);
  const out: EdgeRun[] = [];
  for (let y = minY; y <= maxY; y++) {
    const rowOff = y * W;
    for (const step of [1, -1]) {
      for (let x = 1; x < W - 1; x++) {
        const pCode = partBuf[rowOff + x];
        if (!pCode || partBuf[rowOff + x - step]) continue;
        let run = 0;
        while (x + run * step >= 0 && x + run * step < W && partBuf[rowOff + x + run * step] === pCode) run++;
        if (run < 8) continue;
        const n = Math.max(3, Math.round(run / 5));
        const pixels: Seen[] = new Array(n);
        for (let k = 0; k < n; k++) pixels[k] = readSeen(rowOff + x + k * step, owns);
        out.push({ part: PART_LIST[pCode]!, pixels });
      }
    }
  }
  return out;
}

const runsCache = new WeakMap<readonly (Seen | null)[], readonly EdgeRun[]>();

/** Every pixel of a person, `turn` away from facing the camera. */
export function look(model: CharacterModel, turn = 0.35): (Seen | null)[] {
  const { owns, minY, maxY } = rasterize(model, turn);
  const picture: (Seen | null)[] = new Array(W * H).fill(null);
  for (let y = minY; y <= maxY; y++) {
    const rowOff = y * W;
    for (let x = 0; x < W; x++) {
      const idx = rowOff + x;
      if (partBuf[idx]) picture[idx] = readSeen(idx, owns);
    }
  }
  return picture;
}

function runsOf(picture: readonly (Seen | null)[] | readonly EdgeRun[]): readonly EdgeRun[] {
  if (picture.length === 0) return [];
  if (picture.length !== W * H) return picture as readonly EdgeRun[];
  const arr = picture as readonly (Seen | null)[];
  const cached = runsCache.get(arr);
  if (cached) return cached;
  const out: EdgeRun[] = [];
  for (let y = 0; y < H; y++) {
    const rowOff = y * W;
    for (const step of [1, -1]) {
      for (let x = 1; x < W - 1; x++) {
        const first = arr[rowOff + x];
        if (!first || arr[rowOff + x - step]) continue;
        let run = 0;
        while (arr[rowOff + x + run * step]?.part === first.part) run++;
        if (run < 8) continue;
        const n = Math.max(3, Math.round(run / 5));
        const pixels: Seen[] = new Array(n);
        for (let k = 0; k < n; k++) pixels[k] = arr[rowOff + x + k * step]!;
        out.push({ part: first.part, pixels });
      }
    }
  }
  runsCache.set(arr, out);
  return out;
}

/** The light of the office at a time of day on something that looks along a normal, for each unit of its own colour. */
export function lightOf(theme: LightingTheme, minutes: number): (nx: number, ny: number, nz: number) => Rgb {
  const { sun, fill } = lightAt(minutes, 'auto', theme);
  const [sky, ground, bounce, day] = [fill.sky, fill.ground, mixHex(fill.sky, fill.ground, 0.5), sun.color].map(linear);
  // scene/Lights.tsx: SUN_AZIMUTH, BOUNCE_DIR, BOUNCE_SHARE.
  const sx = Math.sin(0.55) * Math.cos(sun.elevation), sy = Math.sin(sun.elevation), sz = Math.cos(0.55) * Math.cos(sun.elevation);
  const bLen = Math.hypot(8, 3, 5);
  const bx = 8 / bLen, by = 3 / bLen, bz = 5 / bLen;
  return (nx, ny, nz) => {
    const up = ny / 2 + 0.5;
    const s = Math.max(0, nx * sx + ny * sy + nz * sz) * sun.intensity;
    const b = Math.max(0, nx * bx + ny * by + nz * bz) * fill.intensity * 0.32;
    return [
      ((ground[0] + (sky[0] - ground[0]) * up) * fill.intensity + bounce[0] * b + day[0] * s) / Math.PI,
      ((ground[1] + (sky[1] - ground[1]) * up) * fill.intensity + bounce[1] * b + day[1] * s) / Math.PI,
      ((ground[2] + (sky[2] - ground[2]) * up) * fill.intensity + bounce[2] * b + day[2] * s) / Math.PI,
    ];
  };
}

/** Of a corner: what it is (REGION), how far a face looks away from the camera, the luminance of its own colour, and the smooth rim edge. */
export type EdgeOf = (region: number, edge: number, own: number, rimEdge?: number) => number;
/** The edge of light of somebody in clothes as the shader works it out: its own line, read as JavaScript. */
export const edgeOf: EdgeOf = (() => {
  const shader = { uniforms: {}, vertexShader: THREE.ShaderLib.standard.vertexShader, fragmentShader: THREE.ShaderLib.standard.fragmentShader };
  createPersonMaterial(new THREE.MeshStandardMaterial()).onBeforeCompile(shader as never, null as never);
  const line = /totalEmissiveRadiance \+= uRim \* (.+);/.exec(shader.fragmentShader)![1];
  const js = line
    .replaceAll('( 1.0 - clamp( dot( normal, normalize( vViewPosition ) ), 0.0, 1.0 ) )', 'edge')
    .replaceAll('( 1.0 - clamp( dot( normalize( vRimNormal ) * ( gl_FrontFacing ? 1.0 : - 1.0 ), normalize( vViewPosition ) ), 0.0, 1.0 ) )', 'rimEdge')
    .replaceAll('dot( diffuseColor.rgb, vec3( 0.2126, 0.7152, 0.0722 ) )', 'own')
    .replaceAll('float(', 'Number(')
    .replaceAll('max(', 'Math.max(');
  const run = new Function('isWorn', 'vOutfit', 'uDressed', 'edge', 'rimEdge', 'own', 'pow', 'mix', 'smoothstep', `return ${js};`);
  const smoothstep = (lo: number, hi: number, v: number) => { const t = Math.min(1, Math.max(0, (v - lo) / (hi - lo))); return t * t * (3 - 2 * t); };
  return (region, edge, own, rimEdge = edge) => run(region > 4.5, region, 1, edge, rimEdge, own, Math.pow, (a: number, b: number, t: number) => a + (b - a) * t, smoothstep);
})();
/** What it was on everything before dark cloth got more of it, and still is on most. */
export const usualEdge: EdgeOf = (region, edge) => (region > -0.5 ? edge ** 2 : 0);

/** Linear light on the screen: the exposure of the room, and the renderer's NeutralToneMapping. */
export function shown(color: Rgb, theme: LightingTheme): number {
  const c = color.map(v => v * roomPalette(theme).exposure), low = Math.min(...c), offset = low < 0.08 ? low - 6.25 * low * low : 0.04;
  const d = c.map(v => v - offset), peak = Math.max(...d);
  if (peak < 0.76) return luminance(d as unknown as Rgb);
  const next = 1 - 0.24 ** 2 / (peak + 0.24 - 0.76), g = 1 - 1 / (0.15 * (peak - next) + 1);
  return luminance(d.map(v => (v * next / peak) * (1 - g) + next * g) as unknown as Rgb);
}

const median = (of: number[]) => of.slice().sort((a, b) => a - b)[of.length >> 1];

/**
 * How well each part of somebody stands out from a floor: row by row, the pixel of its outer fifth that stands out most against the floor next
 * to it, on either side, and the median of that. Not the least of it: single rows of any outline are lost, and nobody misses them.
 */
export function outline(picture: readonly (Seen | null)[] | readonly EdgeRun[], { theme, minutes, floor, cloth, edge = edgeOf }: {
  theme: LightingTheme; minutes: number; floor: Rgb; cloth: Partial<Record<'top' | 'bottom', Rgb>>;
  edge?: EdgeOf;
}): Partial<Record<Part, number>> {
  return outlineOnFloors(picture, { theme, minutes, floors: [['one', floor]], cloth, edge }).get('one')!;
}

/**
 * Evaluates `outline` across multiple floors in a single pass over the edge pixels (since pixel
 * radiance does not depend on the floor). Exact same numbers as calling `outline` per floor, 10× faster.
 */
export function outlineOnFloors(picture: readonly (Seen | null)[] | readonly EdgeRun[], { theme, minutes, floors, cloth, edge = edgeOf }: {
  theme: LightingTheme; minutes: number; floors: readonly (readonly [string, Rgb])[]; cloth: Partial<Record<'top' | 'bottom', Rgb>>;
  edge?: EdgeOf;
}): Map<string, Partial<Record<Part, number>>> {
  setRimLight(theme === 'dark');
  const light = lightOf(theme, minutes), rimColor = rimLight().toArray();
  setRimLight(false);
  const upLight = light(0, 1, 0);
  const grounds = floors.map(([name, floor]) => [name, shown([upLight[0] * floor[0], upLight[1] * floor[1], upLight[2] * floor[2]], theme)] as const);
  const runs = runsOf(picture);
  // Precompute rendered pixel luminance once per edge pixel across all floors.
  const runLums = runs.map(({ part, pixels }) => {
    const lums = new Float64Array(pixels.length);
    for (let k = 0; k < pixels.length; k++) {
      const s = pixels[k];
      const color = (s.part === 'top' || s.part === 'bottom') && cloth[s.part] || s.own;
      const l = light(s.nx, s.ny, s.nz);
      const e = edge(REGION[s.part], s.edge, luminance(color), s.rimEdge);
      lums[k] = shown([color[0] * l[0] + rimColor[0] * e, color[1] * l[1] + rimColor[1] * e, color[2] * l[2] + rimColor[2] * e], theme);
    }
    return { part, lums };
  });
  const result = new Map<string, Partial<Record<Part, number>>>();
  for (const [name, ground] of grounds) {
    const rows = new Map<Part, number[]>();
    for (const { part, lums } of runLums) {
      let best = 0;
      for (let k = 0; k < lums.length; k++) {
        const c = contrast(lums[k], ground);
        if (c > best) best = c;
      }
      let list = rows.get(part);
      if (!list) rows.set(part, (list = []));
      list.push(best);
    }
    result.set(name, Object.fromEntries([...rows].filter(([, r]) => r.length >= 8).map(([part, r]) => [part, median(r)])));
  }
  return result;
}
