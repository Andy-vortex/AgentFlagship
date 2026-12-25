// The office's instanced shadows (furniture, the room) are one shader program from the first frame on. Drawn by the real
// three.js renderer into a WebGL context that only takes notes.
import assert from 'node:assert/strict';
import test from 'node:test';
import * as THREE from 'three';
import { countLights } from '../../src/office3d/scene/lightCount.ts';

/** A context that answers what the renderer asks and keeps the sources of every program that is made. */
function notingContext() {
  const programs: string[][] = [];
  const answers: Record<string, (...a: never[]) => unknown> = {
    getContextAttributes: () => ({ alpha: true, antialias: true, depth: true, stencil: false }),
    getExtension: () => ({}),
    getSupportedExtensions: () => [],
    getShaderPrecisionFormat: () => ({ precision: 23, rangeMin: 127, rangeMax: 127 }),
    getParameter: (name: unknown) => name === 'VERSION' ? 'WebGL 2.0' : name === 'SHADING_LANGUAGE_VERSION' ? 'WebGL GLSL ES 3.00'
      : name === 'SCISSOR_BOX' || name === 'VIEWPORT' ? [0, 0, 64, 64] : 4096,
    createShader: () => ({ source: '' }),
    shaderSource: (shader: { source: string }, source: string) => { shader.source = source; },
    createProgram: () => { const p: string[] = []; programs.push(p); return p; },
    attachShader: (p: string[], shader: { source: string }) => { p.push(shader.source); },
    getProgramParameter: (_: unknown, name: unknown) => name === 'ACTIVE_UNIFORMS' || name === 'ACTIVE_ATTRIBUTES' ? 0 : true,
    getProgramInfoLog: () => '',
    getShaderInfoLog: () => '',
    checkFramebufferStatus: () => 'FRAMEBUFFER_COMPLETE',
    isContextLost: () => false,
    getError: () => 0,
  };
  const context = new Proxy({}, {
    get: (_, key) => typeof key !== 'string' ? undefined : answers[key] ?? (/^[A-Z0-9_]+$/.test(key) ? key : () => ({})),
    has: () => true,
  });
  return { context: context as WebGL2RenderingContext, programs };
}

/** The depth programs made for instances while three frames of two casting batches and a person are drawn. */
function shadowPrograms(before: (gl: THREE.WebGLRenderer, scene: THREE.Scene, camera: THREE.Camera) => void): string[] {
  const { context, programs } = notingContext();
  const canvas = { width: 64, height: 64, style: {}, addEventListener() {}, removeEventListener() {} } as unknown as HTMLCanvasElement;
  const gl = new THREE.WebGLRenderer({ canvas, context });
  gl.shadowMap.enabled = true;
  const scene = new THREE.Scene();
  const sun = new THREE.DirectionalLight();
  sun.position.set(0, 5, 5);
  sun.castShadow = true;
  scene.add(sun, new THREE.PointLight());
  for (let i = 0; i < 2; i++) {
    const mesh = new THREE.InstancedMesh(new THREE.BoxGeometry(), new THREE.MeshStandardMaterial(), 2);
    for (let k = 0; k < 2; k++) mesh.setMatrixAt(k, new THREE.Matrix4());
    mesh.castShadow = true;
    scene.add(mesh);
  }
  // As the people between the furniture: three.js looks its depth program up again when the kind of thing changes.
  const person = new THREE.Mesh(new THREE.BoxGeometry(), new THREE.MeshStandardMaterial());
  person.castShadow = true;
  scene.add(person);
  const camera = new THREE.PerspectiveCamera(30, 1, 0.1, 80);
  camera.position.set(0, 0, 8);
  before(gl, scene, camera);
  assert.equal(programs.length, 0, 'counting the lights makes no program');
  for (let i = 0; i < 3; i++) gl.render(scene, camera);
  return programs.map(p => p.join('\n')).filter(s => s.includes('#define SHADER_TYPE MeshDepthMaterial') && s.includes('#define USE_INSTANCING'));
}

test('the first shadow pass and the later ones use the same program', () => {
  assert.equal(shadowPrograms(countLights).length, 1);
});

test('three.js still makes it twice by itself, word for word the same: when this fails, countLights can go', () => {
  const made = shadowPrograms(() => {});
  assert.equal(made.length, 2);
  assert.equal(made[0], made[1]);
});
