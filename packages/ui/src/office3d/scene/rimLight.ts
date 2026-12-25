// A thin light along the edge of people and of what they wear, in the dark theme: black headphones, cat ears, trousers
// and shoes keep their outline on a dark floor. It is a line in shaders that are there anyway (the clothes' in
// palette.ts, the accessories' in dress.ts), so it takes no program of its own; its strength is one shared uniform.
import * as THREE from 'three';

const uRim = { value: new THREE.Color(0, 0, 0) };
/** Linear light at the very edge in the dark theme, a cool grey; none in the light one. */
const DARK_RIM = new THREE.Color(0.2, 0.235, 0.3);

export function setRimLight(dark: boolean): void {
  if (dark) uRim.value.copy(DARK_RIM);
  else uRim.value.setRGB(0, 0, 0);
}

/** For tests: how strong it is now. */
export const rimLight = (): THREE.Color => uRim.value.clone();

const AFTER = '#include <emissivemap_fragment>';

/** Adds the light to a standard material's shader while it is compiled. */
export function addRimLight(shader: { uniforms: Record<string, THREE.IUniform>; fragmentShader: string }): void {
  shader.uniforms.uRim = uRim;
  shader.fragmentShader = 'uniform vec3 uRim;\n' + shader.fragmentShader.replace(AFTER,
    `${AFTER}\n\ttotalEmissiveRadiance += uRim * pow( 1.0 - clamp( dot( normal, normalize( vViewPosition ) ), 0.0, 1.0 ), 2.0 );`);
}
