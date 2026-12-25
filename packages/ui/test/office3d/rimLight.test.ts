// scene/rimLight.ts: dark clothes and dark things on the head keep an outline in the dark theme, without a program more.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import * as THREE from 'three';
import { addRimLight, rimLight, setRimLight } from '../../src/office3d/scene/rimLight.ts';

const compiled = () => {
  const lib = THREE.ShaderLib.standard;
  const shader = { uniforms: {} as Record<string, THREE.IUniform>, fragmentShader: lib.fragmentShader };
  addRimLight(shader);
  return shader;
};

test('there is an edge of light in the dark theme and none in the light one', () => {
  setRimLight(true);
  const c = rimLight();
  // Enough to part black (about 0.03) from the dark floor, not so much that it glows.
  assert.ok(Math.min(c.r, c.g, c.b) >= 0.12 && Math.max(c.r, c.g, c.b) <= 0.4, c.toArray().join());
  setRimLight(false);
  assert.deepEqual(rimLight().toArray(), [0, 0, 0]);
});

test('it goes into the shader once, after the glow is known and before it is used, and every material shares its strength', () => {
  const [a, b] = [compiled(), compiled()];
  assert.equal(a.fragmentShader.match(/totalEmissiveRadiance \+= uRim/g)?.length, 1);
  const at = a.fragmentShader.indexOf('totalEmissiveRadiance += uRim');
  assert.ok(at > a.fragmentShader.indexOf('#include <normal_fragment_maps>') && at > a.fragmentShader.indexOf('vec3 totalEmissiveRadiance'));
  assert.ok(at < a.fragmentShader.indexOf('vec3 outgoingLight'));
  assert.equal(a.uniforms.uRim, b.uniforms.uRim);
});

test('the clothes and the things on the head have it, and the office switches it with the theme', () => {
  const read = (file: string) => readFileSync(new URL('../../src/office3d/scene/' + file, import.meta.url), 'utf8');
  assert.match(read('palette.ts'), /addRimLight\(shader\);/);
  assert.match(read('dress.ts'), /onBeforeCompile = addRimLight;/);
  assert.match(read('OfficeCanvas.tsx'), /setRimLight\(theme === 'dark'\);/);
});
