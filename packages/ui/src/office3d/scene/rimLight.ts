// A thin light along the edge of people and of what they wear, in the dark theme: black headphones, cat ears, trousers
// and shoes keep their outline on a dark floor. It is a line in shaders that are there anyway (the clothes' in
// palette.ts, that of all small things in materials.ts), so it takes no program of its own; its strength is one shared
// uniform, and what is not to have it is given none.
import * as THREE from 'three';

const uRim = { value: new THREE.Color(0, 0, 0) };
/** For what has no such edge: the same line, times nothing. */
const NONE = { value: new THREE.Color(0, 0, 0) };
/** Linear light at the very edge in the dark theme, a cool grey; none in the light one. */
const DARK_RIM = new THREE.Color(0.2, 0.235, 0.3);

export function setRimLight(dark: boolean): void {
  if (dark) uRim.value.copy(DARK_RIM);
  else uRim.value.setRGB(0, 0, 0);
}

/** For tests: how strong it is now. */
export const rimLight = (): THREE.Color => uRim.value.clone();

const AFTER = '#include <emissivemap_fragment>';
/** 0 where a face looks at the camera, 1 at the very edge. */
const EDGE = '( 1.0 - clamp( dot( normal, normalize( vViewPosition ) ), 0.0, 1.0 ) )';
/** What it is on most things. */
const THIN = `pow( ${EDGE}, 2.0 )`;

/**
 * Black cloth and shoes get more of it: they are most of the outline of a person, and a dark floor is as dark as they are.
 * All of it up to a linear luminance `below` of the cloth, no more than anything else from `above` on; there light cloth
 * has a light outline of its own, which more light only takes away from. `strength` times the light, falling off with `falloff`:
 * so everybody in black has an outline of 3 at the least on every floor, night and day, as scripts/verify-office3d-outline.py measures
 * it. More light would make black clothes grey; a floor that needs more is too light or shines (logic/decor.ts DARK_FLOOR_ROUGHNESS).
 */
/** Smooth silhouette edge from vRimNormal (scene/palette.ts) so flat-shaded sleeves/torsos/shoes keep an outline at every horizontal angle. */
const RIM_EDGE = '( 1.0 - clamp( dot( normalize( vRimNormal ) * ( gl_FrontFacing ? 1.0 : - 1.0 ), normalize( vViewPosition ) ), 0.0, 1.0 ) )';

export const DARK_CLOTH = Object.freeze({ strength: 2.6, lo: 0.39, hi: 0.58, shoeLo: 0.2, shoeHi: 0.44, below: 0.04, above: 0.4 });

/** For `shape` of addRimLight: the edge of what has the colour `diffuseColor`, as DARK_CLOTH says unless `thin` is true. */
export function darkClothEdge(thin: string): string {
  const { strength, lo, hi, shoeLo, shoeHi, below, above } = DARK_CLOTH;
  const lumDark = `1.0 - smoothstep( ${below.toFixed(4)}, ${above.toFixed(4)}, dot( diffuseColor.rgb, vec3( 0.2126, 0.7152, 0.0722 ) ) )`;
  const isShoe = 'vOutfit < 0.5';
  const dark = `( ${isShoe} ? 1.0 : ${lumDark} )`;
  const edge = `max( ${EDGE}, ${RIM_EDGE} )`;
  const clothRim = `max( ${THIN}, ${strength.toFixed(4)} * smoothstep( ${lo.toFixed(4)}, ${hi.toFixed(4)}, ${edge} ) )`;
  const shoeRim = `max( ${THIN}, ${strength.toFixed(4)} * smoothstep( ${shoeLo.toFixed(4)}, ${shoeHi.toFixed(4)}, ${edge} ) )`;
  const rim = `( ${isShoe} ? ${shoeRim} : ${clothRim} )`;
  return `( ${thin} ? ${THIN} : mix( ${THIN}, ${rim}, ${dark} ) )`;
}

/**
 * Adds the light to a standard material's shader while it is compiled; `on` false: its place only. In GLSL, `where`: how much of
 * it, and `shape`: how it falls off from the edge.
 */
export function addRimLight(shader: { uniforms: Record<string, THREE.IUniform>; fragmentShader: string }, on = true, where = '1.0', shape = THIN): void {
  shader.uniforms.uRim = on ? uRim : NONE;
  shader.fragmentShader = 'uniform vec3 uRim;\n' + shader.fragmentShader.replace(AFTER, `${AFTER}\n\ttotalEmissiveRadiance += uRim * ${where} * ${shape};`);
}
