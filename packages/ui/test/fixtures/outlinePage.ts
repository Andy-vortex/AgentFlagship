// A page that shows one person on the real floor of the room under its real lights, and measures how well clothes and shoes stand out
// from that floor. scripts/verify-office3d-outline.py builds it (scripts/outline-page.mjs), opens it in a browser and asks it. The room,
// the lights, the person and the shaders are those of the office; walls and furniture are hidden, and nobody moves.
import { createElement as h, useEffect } from 'react';
import { createRoot, extend } from '@react-three/fiber';
import * as THREE from 'three';
import { GLTFLoader, type GLTF } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { clone as cloneSkinned } from 'three/examples/jsm/utils/SkeletonUtils.js';
import { APPEARANCE_REGISTRY } from '../../src/office3d/logic/appearance.ts';
import { DEFAULT_DIR } from '../../src/office3d/logic/cameraControl.ts';
import { DECOR_REGISTRY, decorLight, officeDecorOf } from '../../src/office3d/logic/decor.ts';
import { lightAt, skyAt, type LightingTheme } from '../../src/office3d/logic/lighting.ts';
import { planOffice } from '../../src/office3d/logic/officePlan.ts';
import { CHARACTER_MODELS, statureOf, type CharacterModel } from '../../src/office3d/logic/profile.ts';
import { FLOOR_PX } from '../../src/office3d/scene/decorPaint.ts';
import { dressPerson } from '../../src/office3d/scene/dress.ts';
import { Lights } from '../../src/office3d/scene/Lights';
import { ModelCache } from '../../src/office3d/scene/modelCache.ts';
import { OnePerson } from '../../src/office3d/scene/onePerson.ts';
import { REGION, REGION_ATTRIBUTE, roomPalette } from '../../src/office3d/scene/palette.ts';
import { shareSkeletons } from '../../src/office3d/scene/personMotion.ts';
import { setRimLight } from '../../src/office3d/scene/rimLight.ts';
import { Room } from '../../src/office3d/scene/Room';
import { SceneContext, SceneRuntime } from '../../src/office3d/scene/sceneContext.ts';

const [W, H] = [480, 640];
/** What a pixel belongs to, as the red of a second picture; 0 is the floor. */
const PART = { top: 40, bottom: 80, shoe: 120, other: 160, head: 200, worn: 240 } as const;
const MEASURED = ['top', 'bottom', 'shoe'] as const;
/** From this far off, a person fills the picture. */
const DISTANCE = 2.4;

const linear = (v: number) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
const luminance = (r: number, g: number, b: number) => 0.2126 * linear(r / 255) + 0.7152 * linear(g / 255) + 0.0722 * linear(b / 255);
const contrast = (a: number, b: number) => (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
const median = (of: number[]) => of.slice().sort((a, b) => a - b)[of.length >> 1];

/** The darkest thing of the whole catalogue for a place: whatever is added later counts from that day on. */
function darkest(place: 'top' | 'bottom'): string {
  const all = Object.values(APPEARANCE_REGISTRY).flatMap(e => (e.kind === 'palette' && e.place === place ? [e] : []));
  const shade = (hex: string) => luminance(...(new THREE.Color(hex).getHex(THREE.SRGBColorSpace).toString(16).padStart(6, '0').match(/../g)!.map(v => parseInt(v, 16)) as [number, number, number]));
  return all.reduce((a, b) => (shade(b.color) < shade(a.color) ? b : a)).key;
}
const BLACK = { top: darkest('top'), bottom: darkest('bottom') };

extend(THREE as unknown as Parameters<typeof extend>[0]);
const canvas = document.querySelector('canvas')!;
const root = createRoot(canvas);
let gl!: THREE.WebGLRenderer;
const camera = new THREE.PerspectiveCamera(30, W / H, 0.05, 80);
root.configure({
  frameloop: 'never', dpr: 1, shadows: 'soft', size: { width: W, height: H, top: 0, left: 0 }, camera,
  gl: { alpha: true, antialias: true, preserveDrawingBuffer: true },
  onCreated: state => { gl = state.gl; gl.setClearColor(0, 0); gl.toneMapping = THREE.NeutralToneMapping; },
});
const runtime = new SceneRuntime(new ModelCache(location.origin), true);
const { plan } = planOffice({ level: 3 }, []);
const AT = new THREE.Vector3(plan.corridor.x, 0, (plan.corridor.fromZ + plan.corridor.toZ) / 2);
let scene!: THREE.Scene;

/** Tells when everything rendered with it is in the scene and its layout effects have run: the floor is painted then. */
function Drawn({ tell }: { tell: () => void }): null {
  useEffect(tell, [tell]);
  return null;
}

/** The room with a floor of the shop (null: as built) at a time of day. */
async function room(theme: LightingTheme, floor: string | null, minutes: number): Promise<void> {
  const decor = officeDecorOf(floor ? { floor } : {});
  const light = decorLight(lightAt(minutes, 'auto', theme), 'auto', decor.light);
  await new Promise<void>(tell => {
    scene = root.render(h(SceneContext.Provider, { value: runtime },
      h(Lights, { light, shadowMapSize: 2048, plan, theme }),
      h(Room, { plan, decor, sky: skyAt(minutes), particles: false, desks: [], light, waitingCount: 0, pieces: [], taken: [], theme }),
      h(Drawn, { tell }))).getState().scene;
  });
  gl.toneMappingExposure = roomPalette(theme).exposure;
  setRimLight(theme === 'dark');
  floorSize = decor.floor ? FLOOR_PX : 256;
}

let floorSize = 0;
/** Hides all but the floor and `somebody`: before every picture, for furniture comes whenever its file does. */
function floorOnly(somebody: readonly THREE.Object3D[]): void {
  let floors = 0;
  const look = (o: THREE.Object3D) => {
    if (somebody.includes(o)) return;
    const mesh = o as THREE.InstancedMesh;
    if (mesh.isMesh) {
      const map = (mesh.material as THREE.MeshStandardMaterial).map;
      mesh.visible = !!map && mesh.count === 1 && mesh.receiveShadow && !mesh.castShadow && mesh.position.y === 0 && (map.image as HTMLCanvasElement | null)?.width === floorSize;
      if (mesh.visible) floors++;
    }
    o.children.forEach(look);
  };
  look(scene);
  if (floors !== 1) throw new Error(`${floors} floors in the room, not one`);
}

const files = new Map<string, Promise<GLTF>>();
async function person(model: CharacterModel) {
  if (!files.has(model)) files.set(model, new GLTFLoader().loadAsync(model));
  const file = await files.get(model)!;
  const holder = new THREE.Group(), body = cloneSkinned(file.scene);
  body.traverse(o => { const m = o as THREE.Mesh; if (m.isMesh) { m.castShadow = m.receiveShadow = true; m.frustumCulled = false; } });
  body.scale.set(...statureOf(model));
  holder.add(body);
  shareSkeletons(body);
  const one = OnePerson.of(body)!;
  const undo = dressPerson(body, model, { ...BLACK, head: null, face: null });
  const mixer = new THREE.AnimationMixer(body);
  mixer.clipAction(file.animations.find(a => a.name === 'idle')!).play();
  mixer.update(0);
  holder.position.copy(AT);
  holder.rotation.y = Math.atan2(DEFAULT_DIR.x, DEFAULT_DIR.z) + 0.35;
  scene.add(holder);
  holder.updateMatrixWorld(true);
  one.update(holder);
  holder.updateMatrixWorld(true);
  return { one, body: [holder, one.mesh], end: () => { scene.remove(holder); one.dispose(); undo(); mixer.stopAllAction(); } };
}

/** The camera of the office, turned about the person by `turn` (as the mouse turns it), and what it sees. */
function shot(turn = 0, somebody: readonly THREE.Object3D[] = []): Uint8Array {
  floorOnly(somebody);
  const away = new THREE.Vector3(DEFAULT_DIR.x, DEFAULT_DIR.y, DEFAULT_DIR.z).multiplyScalar(DISTANCE).applyAxisAngle(new THREE.Vector3(0, 1, 0), turn);
  camera.position.set(AT.x, 0.38, AT.z).add(away);
  camera.lookAt(AT.x, 0.38, AT.z);
  camera.updateMatrixWorld(true);
  gl.setRenderTarget(null);
  gl.shadowMap.needsUpdate = true;
  gl.render(scene, camera);
  const c = gl.getContext(), px = new Uint8Array(W * H * 4);
  c.readPixels(0, 0, W, H, c.RGBA, c.UNSIGNED_BYTE, px);
  return px;
}

const target = new THREE.WebGLRenderTarget(W, H);
/** Which part of the person each pixel shows (PART). */
function partsOf({ mesh }: OnePerson): Uint8Array {
  const g = mesh.geometry.clone(), region = g.getAttribute(REGION_ATTRIBUTE), colours = new Float32Array(region.count * 3);
  for (let i = 0; i < region.count; i++) {
    const r = region.getX(i);
    const part = r > 4.5 ? 'worn' : r === REGION.head ? 'head' : r === REGION.bottom ? 'bottom' : r >= REGION.top ? 'top' : r === REGION.shoe ? 'shoe' : 'other';
    colours[i * 3] = PART[part] / 255;
  }
  g.setAttribute('color', new THREE.BufferAttribute(colours, 3));
  const material = new THREE.MeshBasicMaterial({ vertexColors: true, side: THREE.DoubleSide, toneMapped: false });
  const copy = new THREE.SkinnedMesh(g, material), alone = new THREE.Scene();
  copy.bind(mesh.skeleton, mesh.bindMatrix);
  copy.frustumCulled = copy.matrixAutoUpdate = false;
  copy.matrix.copy(mesh.matrixWorld);
  alone.add(copy);
  alone.updateMatrixWorld(true);
  gl.setRenderTarget(target);
  gl.clear();
  gl.render(alone, camera);
  const px = new Uint8Array(W * H * 4);
  gl.readRenderTargetPixels(target, 0, 0, W, H, px);
  gl.setRenderTarget(null);
  g.dispose();
  material.dispose();
  return Uint8Array.from({ length: W * H }, (_, i) => Math.round(px[i * 4] / 40) * 40);
}

/** The eight pixels next to one. */
const AROUND = [-W - 1, -W, -W + 1, -1, 1, W - 1, W, W + 1];
const lightAtPixel = (px: Uint8Array, i: number) => luminance(px[i * 4], px[i * 4 + 1], px[i * 4 + 2]);

/**
 * Row by row, wherever a part begins next to the floor, on either side: of its outer fifth the pixel that stands out most against the floor
 * next to it. The median of the rows: single rows of any outline are lost, and nobody misses them.
 */
function measure(px: Uint8Array, parts: Uint8Array) {
  const out: Partial<Record<(typeof MEASURED)[number], { outline: number; floor: number; rows: number }>> = {};
  for (const name of MEASURED) {
    const found: number[] = [], floors: number[] = [];
    for (let y = 0; y < H; y++) for (const step of [1, -1]) for (let x = 1; x < W - 1; x++) {
      const at = y * W + x;
      if (parts[at] !== PART[name] || parts[at - step] !== 0) continue;
      let run = 0;
      while (x + step * run >= 0 && x + step * run < W && parts[at + step * run] === PART[name]) run++;
      if (run < 8) continue;
      let floor = 0, n = 0;
      // Not the first pixels next to it: those are half person. Nor any other that touches somebody, as between two shoes: the light on the
      // edge of the other shoe would count as the floor's.
      for (let k = 4; k < 12 && x - step * k >= 0 && x - step * k < W && parts[at - step * k] === 0; k++) {
        if (AROUND.some(o => parts[at - step * k + o])) continue;
        floor += lightAtPixel(px, at - step * k);
        n++;
      }
      if (!n) continue;
      floor /= n;
      let best = 0;
      for (let k = 0; k < Math.max(3, Math.round(run / 5)); k++) best = Math.max(best, contrast(lightAtPixel(px, at + step * k), floor));
      found.push(best);
      floors.push(floor);
    }
    // Of the trousers of some people little more than that is to be seen.
    if (found.length >= 5) out[name] = { outline: median(found), floor: median(floors), rows: found.length };
  }
  return out;
}

const page = {
  wearing: BLACK,
  people: CHARACTER_MODELS,
  floors: Object.values(DECOR_REGISTRY).flatMap(d => (d.slot === 'floor' ? [d.key] : [])),
  room,
  /** How well everything measured of `model` in black stands out, and with `picture` what was seen. */
  async look(model: CharacterModel, turn = 0, picture = false) {
    const p = await person(model);
    const px = shot(turn, p.body), found = measure(px, partsOf(p.one));
    if (picture) shot(turn, p.body);
    const url = picture ? canvas.toDataURL() : undefined;
    p.end();
    return { found, url };
  },
  /** The floor alone: how light the pixels of the picture are, from the darkest to the lightest, at these shares of them. */
  floor(shares: readonly number[], turn = 0) {
    const px = shot(turn), all: number[] = [];
    for (let i = 0; i < W * H; i++) if (px[i * 4 + 3] === 255) all.push(lightAtPixel(px, i));
    all.sort((a, b) => a - b);
    return shares.map(s => all[Math.round(s * (all.length - 1))]);
  },
};
export type OutlinePage = typeof page;
Object.assign(window, { outlinePage: page });
document.title = 'ready';
