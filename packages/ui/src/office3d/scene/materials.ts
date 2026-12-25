// Every material of the office is made here. A kind of material is one shader program on the graphics card, however
// many of it there are and whatever their colours, pictures and strengths; two that differ in one switch (a picture or
// none, corner colours or none, flat shaded or not) are two. So what looks alike to us has to be set up alike, and that
// is only sure when it is set up in one place. The kinds, and what they are for:
//
//   lit          furniture, walls, whatever has its colours in its corners          (drawn as instances)
//   lit, glass   the same, see-through                                              (drawn as instances)
//   lit, both    the same, seen from both sides                                     (a plain mesh)
//   picture      whatever shows a picture: floor, wall picture, windows, nameplate  (drawn as instances)
//   light        what is not lit by the lamps but shines or darkens by itself       (a plain mesh)
//   worn         clothes for the head, things in the hand and on the desk           (a plain mesh)
//   screen       desk screens, badges, confetti: a glow for each instance           (drawn as instances)
// and besides them the people (palette.ts) and what falls outside the windows (decorParts.ts).
//
// "Drawn as instances" is a switch too: such a thing that is there once is a `oneInstance`. A patch of a shader (a rim
// light, say) belongs into the function of its kind, for all of the kind; what is not to have it gets a strength of 0,
// not a material of its own. test/office3d/materials.test.ts looks for materials made anywhere else, and draws one of
// each to count the programs.
import * as THREE from 'three';
import { addRimLight } from './rimLight.ts';

// ---- Corners --------------------------------------------------------------------------------------

/** White corners for a geometry without colours of its own: times white changes nothing. */
export function whiteCorners<G extends THREE.BufferGeometry>(geometry: G): G {
  const corners = geometry.getAttribute('position').count;
  geometry.setAttribute('color', new THREE.BufferAttribute(new Float32Array(corners * 3).fill(1), 3));
  return geometry;
}

/** The one instance of something that is drawn once, by the program of things drawn many times. Dispose it with its geometry. */
export function oneInstance<M extends THREE.Material>(geometry: THREE.BufferGeometry, material: M): THREE.InstancedMesh<THREE.BufferGeometry, M> {
  const mesh = new THREE.InstancedMesh(geometry, material, 1);
  mesh.setMatrixAt(0, new THREE.Matrix4());
  return mesh;
}

// ---- A white picture ------------------------------------------------------------------------------

let white: { texture: THREE.DataTexture; users: number } | null = null;

/** Shows one white point as the picture of `material` until it is disposed: times white changes nothing. */
function showWhite(material: THREE.MeshBasicMaterial): void {
  if (!white) {
    white = { texture: new THREE.DataTexture(new Uint8Array([255, 255, 255, 255]), 1, 1), users: 0 };
    white.texture.needsUpdate = true;
  }
  white.users += 1;
  material.map = white.texture;
  material.addEventListener('dispose', letGoOfWhite);
}

function letGoOfWhite({ target }: { target: THREE.Material }): void {
  target.removeEventListener('dispose', letGoOfWhite);
  if (!white) return;
  white.users -= 1;
  if (white.users > 0) return;
  white.texture.dispose();
  white = null;
}

/** For tests: how many materials show the white point now. */
export const whiteUsers = (): number => white?.users ?? 0;

// ---- Programs that are not used any more ----------------------------------------------------------

/** What was made and may still be around: also what is put away just now, and so not in the scene. */
const around = new Set<WeakRef<THREE.Material>>();

/** Notes a material for `letGoOfPrograms`. Everything made in this file is; palette.ts does it for its copies. */
export function noted<M extends THREE.Material>(material: M): M {
  around.add(new WeakRef(material));
  return material;
}

/**
 * For when there is another number of lights or of shadows, which is part of every program: at nightfall, at daybreak,
 * and when the picture gets simpler for a slow machine. No material, shown or put away, keeps a program for the old
 * number; the next frame that shows one takes the program it needs then, as it would anyway. three.js keeps each program
 * a material was ever drawn with until the material is disposed, so that is what this does. The materials stay in use,
 * and their colours and pictures are as before.
 */
export function letGoOfPrograms(): void {
  for (const ref of around) {
    const material = ref.deref();
    if (!material) {
      around.delete(ref);
      continue;
    }
    const showsWhite = material.hasEventListener('dispose', letGoOfWhite);
    if (showsWhite) material.removeEventListener('dispose', letGoOfWhite);
    material.dispose();
    if (showsWhite) material.addEventListener('dispose', letGoOfWhite);
  }
}

// ---- The kinds ------------------------------------------------------------------------------------

export interface LitLook { roughness?: number; emissive?: THREE.ColorRepresentation; emissiveIntensity?: number }

/** Furniture and everything else that has its colours in its corners. */
export function litMaterial({ roughness = 1, emissive = 0x000000, emissiveIntensity = 1 }: LitLook = {}): THREE.MeshStandardMaterial {
  return noted(new THREE.MeshStandardMaterial({ vertexColors: true, roughness, metalness: 0, emissive, emissiveIntensity }));
}

/** Lit, seen from both sides: only for thin things that are open, everything else is closed or has a back nobody sees. */
export function litBothSides(roughness: number): THREE.MeshStandardMaterial {
  const material = litMaterial({ roughness });
  material.side = THREE.DoubleSide;
  return material;
}

/** Turns lit materials into see-through ones, all of one kind. */
export function makeGlass(materials: readonly THREE.Material[], opacity: number): void {
  for (const m of materials) {
    m.transparent = true;
    m.opacity = opacity;
    m.depthWrite = false;
  }
}

/**
 * Turns lit materials into ones that show `picture`. It is also the picture of the glow, which only the windows have:
 * for everything else the glow is black, and black times a picture is black.
 */
export function makePicture(materials: readonly THREE.Material[], picture: THREE.Texture): void {
  for (const m of materials as readonly THREE.MeshStandardMaterial[]) m.map = m.emissiveMap = picture;
}

/** What shows a picture and does not glow. The geometry needs colours in its corners (`whiteCorners`). */
export function pictureMaterial(picture: THREE.Texture, roughness: number): THREE.MeshStandardMaterial {
  const material = litMaterial({ roughness });
  makePicture([material], picture);
  return material;
}

/** Colour (times what the picture and the corners have) and roughness of a lit material, in place: no new program. */
export function setSurface(material: THREE.MeshStandardMaterial, { color, roughness }: { color?: THREE.ColorRepresentation; roughness?: number }): void {
  if (color !== undefined) material.color.set(color);
  if (roughness !== undefined) material.roughness = roughness;
}

export type LightKind =
  /** Hides what is behind it, like any solid thing. */
  | 'solid'
  /** Laid over what is there, as see-through as it says. */
  | 'over'
  /** Added to what is there; the canvas stays as see-through as it was, so over the page it never turns into a pale disc. */
  | 'added';

/**
 * What takes no light from the lamps. Without a picture it is plain. The geometry needs colours in its corners
 * (`whiteCorners`) and, to show a picture, texture coordinates.
 */
export function lightMaterial(kind: LightKind, picture?: THREE.Texture): THREE.MeshBasicMaterial {
  const material = noted(new THREE.MeshBasicMaterial({ vertexColors: true, transparent: kind !== 'solid', depthWrite: kind === 'solid' }));
  if (picture) material.map = picture;
  else showWhite(material);
  if (kind === 'solid') {
    // Its own colour and nothing of what was there, which is what no blending does. Said this way three.js does not
    // compile it as a program for opaque things only, and still draws it among them.
    material.blending = THREE.CustomBlending;
    material.blendSrc = THREE.OneFactor;
    material.blendDst = THREE.ZeroFactor;
  } else if (kind === 'added') {
    material.blending = THREE.CustomBlending;
    material.blendSrc = THREE.SrcAlphaFactor;
    material.blendDst = THREE.OneFactor;
    material.blendSrcAlpha = THREE.ZeroFactor;
    material.blendDstAlpha = THREE.OneFactor;
  }
  return material;
}

/** Colour and strength of a light material, in place. A colour may be brighter than white: three linear numbers. */
export function setLight(material: THREE.MeshBasicMaterial, { color, opacity }: { color?: THREE.ColorRepresentation | readonly [number, number, number]; opacity?: number }): void {
  if (Array.isArray(color)) material.color.setRGB(...(color as [number, number, number]));
  else if (color !== undefined) material.color.set(color as THREE.ColorRepresentation);
  if (opacity !== undefined) material.opacity = opacity;
}

/**
 * What people wear, hold and keep on the desk: small low-poly things, each face shaded flat. `rim`: with the edge of light
 * that people have in the dark theme (scene/rimLight.ts).
 */
export function wornMaterial({ emissive = 0x000000, rim = false }: { emissive?: THREE.ColorRepresentation; rim?: boolean } = {}): THREE.MeshStandardMaterial {
  const material = litMaterial({ roughness: 0.62, emissive });
  material.flatShading = true;
  material.onBeforeCompile = shader => addRimLight(shader, rim);
  material.customProgramCacheKey = () => 'office3d-worn';
  return material;
}

/** Name of the per-instance glow strength attribute of the screen faces. */
export const GLOW_ATTRIBUTE = 'instanceGlow';

/**
 * The material of the screen faces: diffuse and glow both take the instance colour, and the glow is
 * scaled per instance, as the separate screens did with `color = emissive = glow`.
 */
export function screenMaterial(): THREE.MeshStandardMaterial {
  const m = noted(new THREE.MeshStandardMaterial({ color: 0xffffff, emissive: 0xffffff, emissiveIntensity: 1, roughness: 0.35, metalness: 0 }));
  m.onBeforeCompile = shader => {
    shader.vertexShader = shader.vertexShader
      .replace('#include <common>', `#include <common>\nattribute float ${GLOW_ATTRIBUTE};\nvarying float vGlow;`)
      .replace('#include <begin_vertex>', `#include <begin_vertex>\nvGlow = ${GLOW_ATTRIBUTE};`);
    shader.fragmentShader = shader.fragmentShader
      .replace('#include <common>', '#include <common>\nvarying float vGlow;')
      .replace('vec3 totalEmissiveRadiance = emissive;', 'vec3 totalEmissiveRadiance = emissive * vColor * vGlow;');
  };
  m.customProgramCacheKey = () => 'office3d-screen-glow';
  return m;
}
