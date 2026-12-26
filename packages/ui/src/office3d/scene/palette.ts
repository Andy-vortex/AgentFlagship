// Top and bottom colours of a person. The Kenney mini characters share one 512×512 palette texture
// (characters/Textures/colormap.png): 8 × 4 cells of 64 × 128 pixels, each a vertical shade of one colour.
// Every triangle samples a single cell and every vertex follows a single bone, so the clothes of a model
// are "these cells on these bones". The same cell is often used for other things too (the trousers'
// colour on the shoes or on something held in the hands, the shirt's colour on a cap), and the shorts of
// one model are the shirt colour of another, so recolouring cells of a texture cannot paint only the
// clothes. Instead each body geometry gets a per-vertex region (0 other, 1 top, 2 bottom) once, and a
// person's body material is a clone of the model's material with a small shader patch: in the top or
// bottom region the colour is replaced and the original shade (the texel's brightness against the
// region's reference texel) is kept. All clones share one shader program and the palette texture;
// nothing is uploaded per person except a few uniforms.
import * as THREE from 'three';
import type { CharacterModel } from '../logic/profile.ts';
import type { ScreenLook, ScreenState } from './instancing.ts';
import { noted } from './materials.ts';
import { addRimLight } from './rimLight.ts';

/** Bones a rule applies to: U = torso and arms, T = torso only, L = legs. */
export type BoneGroup = 'U' | 'T' | 'L';
/** A palette cell (column 0..7 = u × 8, row 0..3 = v × 4 from the top of the image) on a group of bones. */
export type CellRule = readonly [col: number, row: number, bones: BoneGroup];

export interface OutfitRegions {
  /** What belongs to the top; the first rule's cell is the shade reference. */
  top: readonly CellRule[];
  /** What belongs to the bottom; the first rule's cell is the shade reference. */
  bottom: readonly CellRule[];
}

const BONE_GROUPS: Record<BoneGroup, ReadonlySet<string>> = {
  U: new Set(['torso', 'arm-left', 'arm-right']),
  T: new Set(['torso']),
  L: new Set(['leg-left', 'leg-right']),
};

/**
 * Which cells are clothes, per model, read from the models' vertices and checked on screenshots (see the
 * B7 report). Skin, hair, belts, ties, shirt collars, badges, things held in the hands and shoes keep
 * their own colours. Where shoes share the trousers' cell, the shoe pieces are told apart by height (see
 * SHOE_TOP).
 */
export const OUTFIT_REGIONS: Readonly<Record<CharacterModel, OutfitRegions>> = {
  // Cells of the official Mini Characters 2.0 colour map (block B9b): the pack moved the colours to other
  // cells than the mirror copy had; the pieces of clothing are the same.
  // Green T-shirt, blue jeans.
  '/models/characters/character-male-a.glb': { top: [[4, 2, 'U']], bottom: [[0, 1, 'L']] },
  // Purple top, blue jeans (the blue in her hands stays).
  '/models/characters/character-female-a.glb': { top: [[2, 1, 'U']], bottom: [[0, 1, 'L']] },
  // Red T-shirt, blue jeans.
  '/models/characters/character-male-b.glb': { top: [[7, 2, 'U']], bottom: [[0, 1, 'L']] },
  // Sand-yellow top, purple trousers (their waist is on the torso bone).
  '/models/characters/character-female-b.glb': { top: [[0, 3, 'U']], bottom: [[2, 1, 'L'], [2, 1, 'T']] },
  // Police shirt (blue), black trousers; the badge, belt and boots stay.
  '/models/characters/character-male-c.glb': { top: [[0, 1, 'U']], bottom: [[3, 3, 'L']] },
  // Blue top, red skirt (on the torso bone); the leggings stay.
  '/models/characters/character-female-c.glb': { top: [[0, 1, 'U']], bottom: [[7, 2, 'T']] },
  // Black suit: jacket and trousers; white shirt, red tie and shoes stay.
  '/models/characters/character-male-d.glb': { top: [[3, 3, 'U']], bottom: [[3, 3, 'L']] },
  // Slate suit: jacket and trousers; shoes stay.
  '/models/characters/character-female-d.glb': { top: [[1, 3, 'U']], bottom: [[1, 3, 'L']] },
};

/**
 * Shoes: a connected piece of the bottom region that stays below this height (model units; a character is
 * about 0.75 tall, shoes end at 0.09, trousers reach 0.176) is a shoe and keeps its colour.
 */
export const SHOE_TOP = 0.1;

/** A point in the top 8 pixels of a cell, in uv: the lightest texel of its shade, used as the reference. */
function referenceUv([col, row]: CellRule): THREE.Vector2 {
  return new THREE.Vector2((col + 0.75) / 8, (row + 12 / 128) / 4);
}

export const REGION_ATTRIBUTE = 'aOutfit';
/** What a corner of a person is, for the shader. 3 and 4 are free for more kinds of cloth. */
export const REGION = { head: -1, other: 0, top: 1, bottom: 2, worn: 5, held: 6 } as const;
/** The colour of a corner of something worn or held; of no meaning anywhere else. */
export const PAINT_ATTRIBUTE = 'aPaint';

/**
 * Region (0 other, 1 top, 2 bottom) of each vertex of a body geometry. `bones` are the skeleton's bone
 * names by index. Pure apart from reading the attributes; exported for tests.
 */
export function outfitRegionsOf(
  attrs: { uv: THREE.BufferAttribute; skinIndex: THREE.BufferAttribute; skinWeight: THREE.BufferAttribute; position: THREE.BufferAttribute; index: THREE.BufferAttribute | null },
  bones: readonly string[],
  regions: OutfitRegions,
): Float32Array {
  const { uv, skinIndex, skinWeight, position, index } = attrs;
  const matches = (rules: readonly CellRule[], col: number, row: number, bone: string) =>
    rules.some(([c, r, g]) => c === col && r === row && BONE_GROUPS[g].has(bone));
  const out = new Float32Array(uv.count);
  for (let i = 0; i < uv.count; i++) {
    let best = 0;
    for (let k = 1; k < 4; k++) if (skinWeight.getComponent(i, k) > skinWeight.getComponent(i, best)) best = k;
    const bone = bones[skinIndex.getComponent(i, best)] ?? '';
    const col = Math.min(7, Math.max(0, Math.floor(uv.getX(i) * 8)));
    const row = Math.min(3, Math.max(0, Math.floor(uv.getY(i) * 4)));
    if (matches(regions.top, col, row, bone)) out[i] = 1;
    else if (matches(regions.bottom, col, row, bone)) out[i] = 2;
  }
  // Shoes in the bottom's cell: join bottom triangles into pieces (vertices at the same place are one
  // point), and give back every piece that never rises above SHOE_TOP.
  const parent = new Int32Array(uv.count).map((_, i) => i);
  const find = (i: number): number => {
    while (parent[i] !== i) i = parent[i] = parent[parent[i]];
    return i;
  };
  const join = (a: number, b: number) => {
    const ra = find(a), rb = find(b);
    if (ra !== rb) parent[ra] = rb;
  };
  const at = new Map<string, number>();
  for (let i = 0; i < uv.count; i++) {
    if (out[i] !== 2) continue;
    const key = `${position.getX(i).toFixed(4)},${position.getY(i).toFixed(4)},${position.getZ(i).toFixed(4)}`;
    const same = at.get(key);
    if (same === undefined) at.set(key, i);
    else join(i, same);
  }
  const triangles = index ? index.count : uv.count;
  for (let t = 0; t + 2 < triangles; t += 3) {
    const [a, b, c] = index ? [index.getX(t), index.getX(t + 1), index.getX(t + 2)] : [t, t + 1, t + 2];
    if (out[a] === 2 && out[b] === 2 && out[c] === 2) {
      join(a, b);
      join(b, c);
    }
  }
  const top = new Map<number, number>();
  for (let i = 0; i < uv.count; i++) {
    if (out[i] !== 2) continue;
    const r = find(i);
    top.set(r, Math.max(top.get(r) ?? -Infinity, position.getY(i)));
  }
  for (let i = 0; i < uv.count; i++) if (out[i] === 2 && (top.get(find(i)) ?? 0) < SHOE_TOP) out[i] = 0;
  return out;
}

/**
 * Adds the per-vertex region to a body geometry (once; clones of a model share their geometry). Returns
 * false when the geometry is not a skinned body of a known model.
 */
export function ensureOutfitRegions(mesh: THREE.SkinnedMesh, model: CharacterModel): boolean {
  const geometry = mesh.geometry;
  if (geometry.getAttribute(REGION_ATTRIBUTE)) return true;
  const regions = OUTFIT_REGIONS[model];
  const uv = geometry.getAttribute('uv');
  const skinIndex = geometry.getAttribute('skinIndex');
  const skinWeight = geometry.getAttribute('skinWeight');
  const position = geometry.getAttribute('position');
  if (!regions || !(uv instanceof THREE.BufferAttribute) || !(skinIndex instanceof THREE.BufferAttribute)
    || !(skinWeight instanceof THREE.BufferAttribute) || !(position instanceof THREE.BufferAttribute)) return false;
  const out = outfitRegionsOf({ uv, skinIndex, skinWeight, position, index: geometry.index }, mesh.skeleton.bones.map(b => b.name), regions);
  geometry.setAttribute(REGION_ATTRIBUTE, new THREE.BufferAttribute(out, 1));
  return true;
}

/**
 * From the frame of the thing worn, and of the thing held, straight to the camera: what three.js gives a mesh of its own
 * as modelViewMatrix. The way round by the body's bones ends a rounding error away, and a label lying on a notebook, or
 * glasses on a face, then win or lose other pixels.
 */
interface ThingUniforms {
  uWornView: { value: THREE.Matrix4 };
  uHeldView: { value: THREE.Matrix4 };
}
const things = new WeakMap<THREE.Material, ThingUniforms>();
/** Where a person's material (createPersonMaterial) draws what they wear and hold; to be set before each drawing. */
export const thingViews = (material: THREE.Material): ThingUniforms | undefined => things.get(material);

interface OutfitUniforms {
  uTop: { value: THREE.Color };
  uBottom: { value: THREE.Color };
  uTopRef: { value: THREE.Vector2 };
  uBottomRef: { value: THREE.Vector2 };
  /** 1 when there are colours for the clothes, else 0. */
  uDressed: { value: number };
}

const VERTEX_HEAD = `uniform mat4 uWornView;\nuniform mat4 uHeldView;\nattribute float ${REGION_ATTRIBUTE};\nattribute vec3 ${PAINT_ATTRIBUTE};\nvarying float vOutfit;\nvarying vec3 vPaint;\n`;
const VERTEX_PLACE = /* glsl */ `
if ( ${REGION_ATTRIBUTE} > 4.5 ) {
  mvPosition = ( ${REGION_ATTRIBUTE} > 5.5 ? uHeldView : uWornView ) * vec4( position, 1.0 );
  gl_Position = projectionMatrix * mvPosition;
}
`;
const FRAGMENT_HEAD = 'uniform vec3 uTop;\nuniform vec3 uBottom;\nuniform vec2 uTopRef;\nuniform vec2 uBottomRef;\nuniform float uDressed;\nvarying float vOutfit;\nvarying vec3 vPaint;\n';
const FRAGMENT_RECOLOUR = /* glsl */ `
bool isWorn = vOutfit > 4.5;
if ( isWorn && ! gl_FrontFacing ) discard;
if ( isWorn ) diffuseColor.rgb = diffuse * vPaint;
#ifdef USE_MAP
else if ( vOutfit > 0.5 ) {
  bool outfitTop = vOutfit < 1.5;
  vec3 outfitRef = texture2D( map, outfitTop ? uTopRef : uBottomRef ).rgb;
  const vec3 outfitLum = vec3( 0.2126, 0.7152, 0.0722 );
  float outfitShade = clamp( dot( sampledDiffuseColor.rgb, outfitLum ) / max( dot( outfitRef, outfitLum ), 1e-4 ), 0.45, 1.2 );
  diffuseColor.rgb = diffuse * ( outfitTop ? uTop : uBottom ) * outfitShade;
}
#endif
`;

/**
 * Things worn and held look as they do by themselves (scene/materials.ts wornMaterial): every face flat, less rough than
 * cloth, no shadow on them, and nothing to see from behind, though the model's own material shows both sides.
 */
const WORN_ROUGHNESS = /* glsl */ `
if ( isWorn ) roughnessFactor = 0.62;
`;
const WORN_NORMAL = /* glsl */ `
vec3 wornFace = normalize( cross( dFdx( vViewPosition ), dFdy( vViewPosition ) ) );
if ( isWorn ) normal = nonPerturbedNormal = wornFace;
`;
const LIGHTS = THREE.ShaderChunk.lights_fragment_begin.replaceAll('&& receiveShadow', '&& receiveShadow && ! isWorn');

/** The edge of light (scene/rimLight.ts): on what is worn and held, and on a body in clothes of its own; never on a head. */
const RIM_WHERE = 'float( isWorn || ( uDressed > 0.5 && vOutfit > -0.5 ) )';

/** One program for everybody, dressed or not (the colours are uniforms). */
const PROGRAM_KEY = 'ao-person-3';

/**
 * The material of a whole person (scene/onePerson.ts): a copy of the model's, sharing its palette texture, that knows
 * the regions of a geometry. Without colours for the clothes it draws the model as it came. The one who made it disposes of it.
 */
export function createPersonMaterial(base: THREE.Material, uniforms: OutfitUniforms = {
  uTop: { value: new THREE.Color() }, uBottom: { value: new THREE.Color() }, uTopRef: { value: new THREE.Vector2() }, uBottomRef: { value: new THREE.Vector2() },
  uDressed: { value: 0 },
}): THREE.Material {
  const material = noted(base.clone());
  const views: ThingUniforms = { uWornView: { value: new THREE.Matrix4() }, uHeldView: { value: new THREE.Matrix4() } };
  things.set(material, views);
  material.onBeforeCompile = shader => {
    Object.assign(shader.uniforms, uniforms, views);
    shader.vertexShader = VERTEX_HEAD + shader.vertexShader
      .replace('#include <begin_vertex>', `#include <begin_vertex>\n\tvOutfit = ${REGION_ATTRIBUTE};\n\tvPaint = ${PAINT_ATTRIBUTE};`)
      .replace('#include <project_vertex>', '#include <project_vertex>\n' + VERTEX_PLACE);
    shader.fragmentShader = FRAGMENT_HEAD + shader.fragmentShader
      .replace('#include <map_fragment>', '#include <map_fragment>\n' + FRAGMENT_RECOLOUR)
      .replace('#include <roughnessmap_fragment>', '#include <roughnessmap_fragment>\n' + WORN_ROUGHNESS)
      .replace('#include <normal_fragment_begin>', '#include <normal_fragment_begin>\n' + WORN_NORMAL)
      .replace('#include <lights_fragment_begin>', LIGHTS);
    addRimLight(shader, true, RIM_WHERE);
  };
  material.customProgramCacheKey = () => PROGRAM_KEY;
  return material;
}

/**
 * A person's body material: a clone of the model's material (sharing its palette texture) that paints the
 * top and bottom regions. Dispose it when the person goes; the texture stays with the model cache.
 */
export function createOutfitMaterial(base: THREE.Material, model: CharacterModel, top: string, bottom: string): THREE.Material {
  const regions = OUTFIT_REGIONS[model];
  const uniforms: OutfitUniforms = {
    uTop: { value: new THREE.Color(top) },
    uBottom: { value: new THREE.Color(bottom) },
    uTopRef: { value: referenceUv(regions.top[0]) },
    uBottomRef: { value: referenceUv(regions.bottom[0]) },
    uDressed: { value: 1 },
  };
  const material = createPersonMaterial(base, uniforms);
  material.userData.outfit = uniforms;
  return material;
}

/** Whether a material paints the clothes (createOutfitMaterial). */
export const isOutfit = (material: THREE.Material): boolean => !!material.userData.outfit;

/** Changes the colours of an outfit material in place (no recompile). */
export function setOutfitColors(material: THREE.Material, top: string, bottom: string): void {
  const u = material.userData.outfit as OutfitUniforms | undefined;
  if (!u) return;
  u.uTop.value.set(top);
  u.uBottom.value.set(bottom);
}

/** The body mesh of a cloned character (the skinned mesh that has torso and leg vertices). */
export function findBodyMesh(root: THREE.Object3D): THREE.SkinnedMesh | null {
  let found: THREE.SkinnedMesh | null = null;
  root.traverse(o => {
    const m = o as THREE.SkinnedMesh;
    if (!found && m.isSkinnedMesh && /body/i.test(m.name)) found = m;
  });
  return found;
}

/**
 * Dresses a cloned character: its body mesh gets an outfit material in the given colours. Returns the
 * undo, which puts the shared material back and disposes the clone; null when the model has no body mesh.
 */
export function dressBody(root: THREE.Object3D, model: CharacterModel, top: string, bottom: string): { material: THREE.Material; undo: () => void } | null {
  const body = findBodyMesh(root);
  if (!body || Array.isArray(body.material) || !ensureOutfitRegions(body, model)) return null;
  const original = body.material;
  const material = createOutfitMaterial(original, model, top, bottom);
  body.material = material;
  return {
    material,
    undo: () => {
      body.material = original;
      material.dispose();
    },
  };
}

// ---------------------------------------------------------------------------------------------------
// Room theme palette (light = pre-change values verbatim; dark = cool slate walls + rich dark wood floor)

export type RoomTheme = 'light' | 'dark';

export interface RoomPalette {
  /** Floor base colour (sRGB). */
  floor: string;
  /** Floor board seam colour (sRGB). */
  floorSeam: string;
  /** Subtle per-board highlight / shadow overlays on the procedural floor canvas. */
  floorLightTint: string;
  floorDarkTint: string;
  /** Wall surface colour (sRGB) used for contrast/luminance checks (matches C.wall * shellTint). */
  wall: string;
  /** Multiplicative tint applied to wall/sofa RoomShell group ('#ffffff' leaves light theme untouched). */
  shellTint: string;
  /** Multiplicative tint applied to wall cap, skirting, door/window frames ('#ffffff' in light theme). */
  trimTint: string;
  /** Multiplicative tint applied to the whiteboard surface group ('#ffffff' in light theme). */
  boardTint: string;
  /** Subtle cool-white emissive glow for idle ('off') desk screens in dark theme; null in light theme. */
  idleScreen: Readonly<ScreenLook> | null;
  /** Renderer toneMappingExposure. */
  exposure: number;
}

export const LIGHT_ROOM_PALETTE: Readonly<RoomPalette> = Object.freeze({
  floor: '#ead8bd',
  floorSeam: '#dcc6a6',
  floorLightTint: 'rgba(255,255,255,0.10)',
  floorDarkTint: 'rgba(120,90,50,0.035)',
  wall: '#f5f2ed',
  shellTint: '#ffffff',
  trimTint: '#ffffff',
  boardTint: '#ffffff',
  idleScreen: null,
  exposure: 1,
});

export const DARK_ROOM_PALETTE: Readonly<RoomPalette> = Object.freeze({
  floor: '#31271e',
  floorSeam: '#201812',
  floorLightTint: 'rgba(255,224,185,0.14)',
  floorDarkTint: 'rgba(18,12,8,0.16)',
  wall: '#6f7b8b',
  shellTint: '#748296',
  trimTint: '#a4b2c4',
  boardTint: '#c0cbd9',
  idleScreen: Object.freeze({ color: '#c8dcf4', intensity: 0.22 }),
  exposure: 0.82,
});

export function roomPalette(theme: RoomTheme = 'light'): Readonly<RoomPalette> {
  return theme === 'dark' ? DARK_ROOM_PALETTE : LIGHT_ROOM_PALETTE;
}

/**
 * Picks the tint for one merged RoomShell mesh without adding draw calls or materials:
 * - roughness 0.9 + cast + receive: walls, sofa, low table, stool seats -> shellTint
 * - roughness 0.9 + !cast + !receive: whiteboard + sticky notes -> boardTint
 * - other shell meshes (wall cap, skirting, door/window frames, machine) -> trimTint
 */
export function shellMeshTint(
  palette: Readonly<RoomPalette>,
  mesh: { roughness: number; castShadow: boolean; receiveShadow: boolean },
): string {
  if (Math.abs(mesh.roughness - 0.9) < 1e-4) {
    if (mesh.castShadow && mesh.receiveShadow) return palette.shellTint;
    if (!mesh.castShadow && !mesh.receiveShadow) return palette.boardTint;
  }
  return palette.trimTint;
}

/** Applies the subtle cool-white idle monitor glow in dark theme without changing light theme or active screens. */
export function themedScreenLook(look: ScreenLook, screen: ScreenState, theme: RoomTheme = 'light'): ScreenLook {
  const idle = roomPalette(theme).idleScreen;
  if (screen === 'off' && idle) return { color: idle.color, intensity: idle.intensity };
  return look;
}
