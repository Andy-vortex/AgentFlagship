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

/** Adds the light to a standard material's shader while it is compiled; `on` false: its place only. `where`: how much of it, in GLSL. */
export function addRimLight(shader: { uniforms: Record<string, THREE.IUniform>; fragmentShader: string }, on = true, where = '1.0'): void {
  shader.uniforms.uRim = on ? uRim : NONE;
  shader.fragmentShader = 'uniform vec3 uRim;\n' + shader.fragmentShader.replace(AFTER,
    `${AFTER}\n\ttotalEmissiveRadiance += uRim * ${where} * pow( 1.0 - clamp( dot( normal, normalize( vViewPosition ) ), 0.0, 1.0 ), 2.0 );`);
}
