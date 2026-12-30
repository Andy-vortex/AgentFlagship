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
export interface Seen { part: Part; normal: THREE.Vector3; edge: number; own: Rgb }
const [W, H] = [480, 640];

/** Every pixel of a person, `turn` away from facing the camera. */
export function look(model: CharacterModel, turn = 0.35): (Seen | null)[] {
  const gltf = files.get(model)!;
  const root = cloneSkinned(gltf.scene);
  root.scale.set(...(statureOf(model) as [number, number, number]));
  root.rotation.y = Math.atan2(DEFAULT_DIR.x, DEFAULT_DIR.z) + turn;
  const mixer = new THREE.AnimationMixer(root);
  mixer.clipAction(gltf.animations.find(a => a.name === 'idle')!).play();
  mixer.update(0);
  root.updateMatrixWorld(true);
  const camera = new THREE.PerspectiveCamera(30, W / H, 0.05, 80);
  camera.position.set(0, 0.38, 0).addScaledVector(new THREE.Vector3(DEFAULT_DIR.x, DEFAULT_DIR.y, DEFAULT_DIR.z), 2.4);
  camera.lookAt(0, 0.38, 0);
  camera.updateMatrixWorld();
  const picture: (Seen | null)[] = new Array(W * H).fill(null);
  const depth = new Float64Array(W * H).fill(Infinity);
  root.traverse(o => {
    const mesh = o as THREE.SkinnedMesh;
    if (!mesh.isSkinnedMesh) return;
    const g = mesh.geometry, body = mesh.name === 'body-mesh';
    if (body) ensureOutfitRegions(mesh, model);
    mesh.skeleton.update();
    const [position, normal, uv, skin] = ['position', 'normal', 'uv', 'skinIndex'].map(n => g.getAttribute(n) as THREE.BufferAttribute);
    // Every corner follows a single bone (scene/palette.ts).
    const at = Array.from({ length: position.count }, (_, i) => {
      const m = new THREE.Matrix4().fromArray(mesh.skeleton.boneMatrices, skin.getX(i) * 16).multiply(mesh.bindMatrix).premultiply(mesh.bindMatrixInverse).premultiply(mesh.matrixWorld);
      const world = new THREE.Vector3().fromBufferAttribute(position, i).applyMatrix4(m);
      const facing = new THREE.Vector3().fromBufferAttribute(normal, i).applyMatrix3(new THREE.Matrix3().getNormalMatrix(m)).normalize();
      const p = world.clone().project(camera);
      return { world, facing, x: ((p.x + 1) / 2) * W, y: ((1 - p.y) / 2) * H, z: p.z, w: 1 / world.clone().applyMatrix4(camera.matrixWorldInverse).z };
    });
    const count = g.index?.count ?? position.count;
    for (let t = 0; t < count; t += 3) {
      const ids = [0, 1, 2].map(k => (g.index ? g.index.getX(t + k) : t + k)), [a, b, c] = ids.map(i => at[i]);
      const area = (b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y);
      if (Math.abs(area) < 1e-9) continue;
      const region = body ? g.getAttribute(REGION_ATTRIBUTE).getX(ids[0]) : REGION.head;
      const part: Part = !body ? 'head' : region === REGION.top ? 'top' : region === REGION.bottom ? 'bottom' : region === REGION.shoe ? 'shoe' : 'other';
      const own = palette(uv.getX(ids[0]), uv.getY(ids[0]));
      const [xs, ys] = [[a.x, b.x, c.x], [a.y, b.y, c.y]];
      for (let y = Math.max(0, Math.floor(Math.min(...ys))); y <= Math.min(H - 1, Math.max(...ys)); y++) {
        for (let x = Math.max(0, Math.floor(Math.min(...xs))); x <= Math.min(W - 1, Math.max(...xs)); x++) {
          const [px, py] = [x + 0.5, y + 0.5];
          const q = ((px - a.x) * (c.y - a.y) - (c.x - a.x) * (py - a.y)) / area, r = ((b.x - a.x) * (py - a.y) - (px - a.x) * (b.y - a.y)) / area, s = 1 - q - r;
          if (q < 0 || r < 0 || s < 0) continue;
          const z = s * a.z + q * b.z + r * c.z;
          if (z >= depth[y * W + x]) continue;
          depth[y * W + x] = z;
          const w = s * a.w + q * b.w + r * c.w;
          const mix = (of: (v: typeof a) => THREE.Vector3) => new THREE.Vector3().addScaledVector(of(a), (s * a.w) / w).addScaledVector(of(b), (q * b.w) / w).addScaledVector(of(c), (r * c.w) / w);
          const facing = mix(v => v.facing).normalize();
          // Both sides are drawn; from behind, a face looks the other way. The winding on the screen tells which.
          if (area > 0) facing.negate();
          const view = camera.position.clone().sub(mix(v => v.world)).normalize();
          picture[y * W + x] = { part, normal: facing, edge: 1 - Math.min(1, Math.max(0, facing.dot(view))), own };
        }
      }
    }
  });
  return picture;
}

/** The light of the office at a time of day on something that looks along a normal, for each unit of its own colour. */
export function lightOf(theme: LightingTheme, minutes: number): (normal: THREE.Vector3) => Rgb {
  const { sun, fill } = lightAt(minutes, 'auto', theme);
  const [sky, ground, bounce, day] = [fill.sky, fill.ground, mixHex(fill.sky, fill.ground, 0.5), sun.color].map(linear);
  // scene/Lights.tsx: SUN_AZIMUTH, BOUNCE_DIR, BOUNCE_SHARE.
  const toSun = new THREE.Vector3(Math.sin(0.55) * Math.cos(sun.elevation), Math.sin(sun.elevation), Math.cos(0.55) * Math.cos(sun.elevation));
  const toBounce = new THREE.Vector3(8, 3, 5).normalize();
  return normal => {
    const up = normal.y / 2 + 0.5, s = Math.max(0, normal.dot(toSun)) * sun.intensity, b = Math.max(0, normal.dot(toBounce)) * fill.intensity * 0.32;
    return [0, 1, 2].map(i => ((ground[i] + (sky[i] - ground[i]) * up) * fill.intensity + bounce[i] * b + day[i] * s) / Math.PI) as unknown as Rgb;
  };
}

/** Of a corner: what it is (REGION), how far a face looks away from the camera, the luminance of its own colour. */
export type EdgeOf = (region: number, edge: number, own: number) => number;
/** The edge of light of somebody in clothes as the shader works it out: its own line, read as JavaScript. */
export const edgeOf: EdgeOf = (() => {
  const shader = { uniforms: {}, vertexShader: THREE.ShaderLib.standard.vertexShader, fragmentShader: THREE.ShaderLib.standard.fragmentShader };
  createPersonMaterial(new THREE.MeshStandardMaterial()).onBeforeCompile(shader as never, null as never);
  const line = /totalEmissiveRadiance \+= uRim \* (.+);/.exec(shader.fragmentShader)![1];
  const js = line.replaceAll('( 1.0 - clamp( dot( normal, normalize( vViewPosition ) ), 0.0, 1.0 ) )', 'edge').replaceAll('dot( diffuseColor.rgb, vec3( 0.2126, 0.7152, 0.0722 ) )', 'own').replaceAll('float(', 'Number(');
  const run = new Function('isWorn', 'vOutfit', 'uDressed', 'edge', 'own', 'pow', 'mix', 'smoothstep', `return ${js};`);
  const smoothstep = (lo: number, hi: number, v: number) => { const t = Math.min(1, Math.max(0, (v - lo) / (hi - lo))); return t * t * (3 - 2 * t); };
  return (region, edge, own) => run(region > 4.5, region, 1, edge, own, Math.pow, (a: number, b: number, t: number) => a + (b - a) * t, smoothstep);
})();
/** What it was on everything before dark cloth got more of it, and still is on most. */
export const usualEdge: EdgeOf = (region, edge) => (region > -0.5 ? edge ** 2 : 0);

/** Linear light on the screen: the exposure of the room, and the renderer's NeutralToneMapping. */
function shown(color: Rgb, theme: LightingTheme): number {
  const c = color.map(v => v * roomPalette(theme).exposure), low = Math.min(...c), offset = low < 0.08 ? low - 6.25 * low * low : 0.04;
  const d = c.map(v => v - offset), peak = Math.max(...d);
  if (peak < 0.76) return luminance(d as unknown as Rgb);
  const next = 1 - 0.24 ** 2 / (peak + 0.24 - 0.76), g = 1 - 1 / (0.15 * (peak - next) + 1);
  return luminance(d.map(v => (v * next / peak) * (1 - g) + next * g) as unknown as Rgb);
}

const UP = new THREE.Vector3(0, 1, 0);
const median = (of: number[]) => of.slice().sort((a, b) => a - b)[of.length >> 1];

/**
 * How well each part of somebody stands out from a floor: row by row, the pixel of its outer fifth that stands out most against the floor next
 * to it, on either side, and the median of that. Not the least of it: single rows of any outline are lost, and nobody misses them.
 */
export function outline(picture: readonly (Seen | null)[], { theme, minutes, floor, cloth, edge = edgeOf }: {
  theme: LightingTheme; minutes: number; floor: Rgb; cloth: Partial<Record<'top' | 'bottom', Rgb>>;
  edge?: EdgeOf;
}): Partial<Record<Part, number>> {
  setRimLight(theme === 'dark');
  const light = lightOf(theme, minutes), rimColor = rimLight().toArray();
  setRimLight(false);
  const ground = shown(light(UP).map((l, i) => l * floor[i]) as unknown as Rgb, theme);
  const of = (s: Seen) => {
    const color = (s.part === 'top' || s.part === 'bottom') && cloth[s.part] || s.own, l = light(s.normal);
    const e = edge(REGION[s.part], s.edge, luminance(color));
    return shown([0, 1, 2].map(i => color[i] * l[i] + rimColor[i] * e) as unknown as Rgb, theme);
  };
  const rows = new Map<Part, number[]>();
  for (let y = 0; y < H; y++) for (const step of [1, -1]) for (let x = 1; x < W - 1; x++) {
    const first = picture[y * W + x];
    if (!first || picture[y * W + x - step]) continue;
    let run = 0;
    while (picture[y * W + x + run * step]?.part === first.part) run++;
    if (run < 8) continue;
    let best = 0;
    for (let k = 0; k < Math.max(3, Math.round(run / 5)); k++) best = Math.max(best, contrast(of(picture[y * W + x + k * step]!), ground));
    if (!rows.has(first.part)) rows.set(first.part, []);
    rows.get(first.part)!.push(best);
  }
  return Object.fromEntries([...rows].filter(([, r]) => r.length >= 8).map(([part, r]) => [part, median(r)]));
}
