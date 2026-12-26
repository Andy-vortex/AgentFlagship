// Patterned tops and bottoms, and the hoodies (block U12b): the registry, the coordinates patterns are laid
// along, the shader patch, and the shell of a hoodie on the real models.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { clone as cloneSkinned } from 'three/examples/jsm/utils/SkeletonUtils.js';
import {
  APPEARANCE_REGISTRY, BOTTOM_PATTERNS, HOODIES, TOP_COLORS, TOP_PATTERNS, clothOf, defaultAppearance, paletteColor, type Cloth, type ClothPattern,
} from '../../src/office3d/logic/appearance.ts';
import { CLOTH, accentAt } from '../../src/office3d/logic/clothPattern.ts';
import { contrastRatio, hexToRgb } from '../../src/office3d/logic/contrast.ts';
import { CHARACTER_MODELS, type CharacterModel } from '../../src/office3d/logic/profile.ts';
import { accessoryResourceCount, dressPerson } from '../../src/office3d/scene/dress.ts';
import { hoodieShell } from '../../src/office3d/scene/hoodie.ts';
import { REGION, clothCoordinates, createOutfitMaterial, dressBody, findBodyMesh } from '../../src/office3d/scene/palette.ts';

const scenes = new Map<CharacterModel, THREE.Object3D>();
for (const model of CHARACTER_MODELS) {
  const file = readFileSync(new URL('../../public' + model, import.meta.url));
  // Node has no image decoder: the colour texture loads as an empty one.
  const loader = new GLTFLoader().register(() => ({ name: 'no-images', loadTexture: () => Promise.resolve(new THREE.Texture()) }));
  scenes.set(model, (await loader.parseAsync(file.buffer.slice(file.byteOffset, file.byteOffset + file.byteLength) as ArrayBuffer, '')).scene);
}
const personOf = (model: CharacterModel) => {
  const root = cloneSkinned(scenes.get(model)!);
  return { root, body: findBodyMesh(root)! };
};

const PATTERNS: ClothPattern[] = ['stripe', 'dot', 'plaid', 'gradient'];
const plain: Cloth = { color: '#336699' };

/** What three would compile for a material: its own standard shader with the outfit patch applied. */
function compiled(material: THREE.Material) {
  const shader = { uniforms: {} as Record<string, THREE.IUniform>, vertexShader: THREE.ShaderLib.standard.vertexShader, fragmentShader: THREE.ShaderLib.standard.fragmentShader };
  material.onBeforeCompile(shader as never, undefined as never);
  return shader;
}

test('24 plain and patterned tops, 4 hoodies and 12 bottoms: each pattern three times on tops and once on bottoms, never a default', () => {
  assert.equal(TOP_COLORS.length + TOP_PATTERNS.length, 24);
  assert.deepEqual(PATTERNS.map(p => TOP_PATTERNS.filter(t => t[2] === p).length), [3, 3, 3, 3]);
  assert.deepEqual(BOTTOM_PATTERNS.map(b => b[2]), PATTERNS);
  for (const [variant, , pattern, color, accent] of [...TOP_PATTERNS, ...BOTTOM_PATTERNS]) {
    assert.ok(variant.startsWith(pattern + '.'), variant);
    // The pattern has to be made out from across the room (a gradient only has to change).
    const contrast = contrastRatio(hexToRgb(color), hexToRgb(accent));
    assert.ok(contrast >= (pattern === 'gradient' ? 1.5 : 1.9), `${variant}: ${contrast.toFixed(2)}`);
  }
  for (let i = 0; i < 300; i++) {
    const look = defaultAppearance('member-' + i);
    assert.ok(look.top!.startsWith('top.shirt.') && look.bottom!.startsWith('bottom.pants.'));
  }
  assert.deepEqual(clothOf('top.dot.pink', 'top'), { color: '#ec8bb0', pattern: 'dot', accent: '#fff8f0' });
  assert.deepEqual(clothOf('top.hoodie.blue', 'top'), { color: '#4a76cf', accent: HOODIES.find(h => h[0] === 'blue')![3] }, 'a hoodie is plain, its strings have the second colour');
  assert.equal(clothOf('top.dot.pink', 'bottom'), null);
  assert.equal(clothOf('head.cap.blue', 'top'), null);
  assert.equal(paletteColor('top.dot.pink', 'top'), '#ec8bb0');
});

test('cloth coordinates: the body keeps its place, sleeves are turned down from the shoulder, the same on both sides', () => {
  const position = new THREE.BufferAttribute(new Float32Array([0.1, 0.2, 0.05, 0.3, 0.32, 0.04, -0.3, 0.32, 0.04]), 3);
  const cloth = clothCoordinates(position, i => ['torso', 'arm-left', 'arm-right'][i]);
  const rounded = [...cloth].map(v => Math.round(v * 1000) / 1000);
  assert.deepEqual(rounded, [0.1, 0.2, 0.05, 0.032, 0.143, 0.04, 0.032, 0.143, 0.04]);
  for (const model of CHARACTER_MODELS) {
    const { root, body } = personOf(model);
    const undo = dressBody(root, model, { color: '#ffffff', pattern: 'gradient', accent: '#000000' }, plain)!.undo;
    const at = body.geometry.getAttribute('aCloth');
    const region = body.geometry.getAttribute('aOutfit');
    const span = (part: number, bones: RegExp) => {
      const box = new THREE.Box3();
      for (let i = 0; i < at.count; i++) {
        if (region.getX(i) === part && bones.test(body.skeleton.bones[body.geometry.getAttribute('skinIndex').getX(i)].name)) box.expandByPoint(new THREE.Vector3().fromBufferAttribute(at, i));
      }
      return box;
    };
    // The gradient runs over 0.185..0.325: both the torso and the sleeves reach past both ends or close to them.
    for (const bones of [/torso/, /arm-left/, /arm-right/]) {
      const box = span(1, bones);
      assert.ok(box.max.y > 0.32 && box.max.y < 0.41 && box.min.y < 0.26, `${model} ${bones}: ${box.min.y}..${box.max.y}`);
    }
    undo();
  }
});

test('plain or patterned, whatever the pattern: everybody compiles to one and the same program, and only the numbers handed to it differ', () => {
  const base = new THREE.MeshStandardMaterial();
  const made = [
    createOutfitMaterial(base, CHARACTER_MODELS[0], plain, { color: '#112233' }),
    ...PATTERNS.map((pattern, i) => createOutfitMaterial(base, CHARACTER_MODELS[i], { color: '#ffffff', pattern, accent: '#ff0000' }, { color: '#112233', pattern, accent: '#00ff00' })),
    createOutfitMaterial(base, CHARACTER_MODELS[9], plain, { color: '#112233', pattern: 'dot', accent: '#ffffff' }),
  ];
  const shaders = made.map(compiled);
  assert.equal(new Set(made.map(m => m.customProgramCacheKey())).size, 1);
  assert.equal(new Set(shaders.map(s => s.vertexShader + s.fragmentShader)).size, 1);
  assert.deepEqual(shaders.map(s => s.uniforms.uPatterns.value.toArray()), [[0, 0], [1, 1], [2, 2], [3, 3], [4, 4], [0, 2]]);
  assert.equal(shaders[1].uniforms.uTopAccent.value.getHexString(), 'ff0000');
  assert.equal(shaders[1].uniforms.uBottomAccent.value.getHexString(), '00ff00');
  assert.match(shaders[0].vertexShader, /attribute vec3 aCloth;[\s\S]*vCloth = aCloth;/);
  // The slopes of the coordinates are taken outside every branch: inside one they are undefined on some graphics chips.
  const main = shaders[0].fragmentShader.slice(shaders[0].fragmentShader.indexOf('void main'));
  assert.ok(main.indexOf('dFdx( vCloth )') < main.indexOf('if ( vOutfit > 0.5 )'));
  assert.doesNotMatch(shaders[0].fragmentShader.slice(0, shaders[0].fragmentShader.indexOf('void main')).match(/float clothBand[\s\S]*/)![0], /fwidth|dFdx|dFdy/);
});

test('the pictures of the shop show the pattern of the office: the same numbers, a share between nothing and all', () => {
  const material = createOutfitMaterial(new THREE.MeshStandardMaterial(), CHARACTER_MODELS[0], plain, plain);
  const code = compiled(material).fragmentShader;
  const numbers = (v: unknown): number[] => (typeof v === 'number' ? [v] : Object.values(v as object).flatMap(numbers));
  for (const n of numbers(CLOTH)) assert.ok(code.includes(n.toFixed(4)), `${n} in the shader`);
  const share = (pattern: ClothPattern, part: 'top' | 'bottom') => {
    let sum = 0;
    for (let i = 0; i < 400; i++) for (let k = 0; k < 40; k++) {
      const v = accentAt(pattern, part, k * 0.00315, i * 0.00187);
      assert.ok(v >= 0 && v <= 1);
      sum += v;
    }
    return sum / 16_000;
  };
  // Stripes as wide as they are said to be, round dots, both colours of a plaid.
  assert.ok(Math.abs(share('stripe', 'top') - CLOTH.stripe.width.top) < 0.03 && Math.abs(share('stripe', 'bottom') - CLOTH.stripe.width.bottom) < 0.03);
  assert.ok(Math.abs(share('dot', 'top') - Math.PI * CLOTH.dot.radius ** 2) < 0.03);
  // A dot in the middle of every other place: one row on, half a place aside.
  const dots = CLOTH.dot.period;
  assert.deepEqual([[0.5, 0.5], [1, 0.5], [1, 1.5], [0.5, 1.5], [0.5, 2.5]].map(([x, y]) => accentAt('dot', 'top', x * dots, y * dots)), [1, 0, 1, 0, 1]);
  assert.deepEqual([0, 0.5, 1].map(at => accentAt('plaid', 'top', (at / 2) * CLOTH.plaid.period, (at / 2) * CLOTH.plaid.period) > 0.8), [false, false, true]);
  const [from, to] = CLOTH.gradient.top;
  assert.deepEqual([from, (from + to) / 2, to].map(y => Math.round(accentAt('gradient', 'top', 0, y) * 100) / 100), [1, 0.5, 0]);
});

test('dressing adds nothing per person: geometry and texture are the model\'s own, and undressing gives it its material back', () => {
  const model = CHARACTER_MODELS[3];
  const { root, body } = personOf(model);
  const own = body.material;
  const { undo, material } = dressBody(root, model, { color: '#ffffff', pattern: 'dot', accent: '#ff0000' }, plain)!;
  assert.equal(body.geometry, findBodyMesh(scenes.get(model)!)!.geometry, 'shared with the loaded model');
  assert.ok(body.geometry.getAttribute('aCloth'));
  assert.equal((material as THREE.MeshStandardMaterial).map, (own as THREE.MeshStandardMaterial).map);
  undo();
  assert.equal(body.material, own);
});

/** Triangles a mesh draws, as corners, with the region of the first. */
function* drawnTriangles(g: THREE.BufferGeometry) {
  const { position, aOutfit } = g.attributes;
  for (let t = 0; t < g.index!.count; t += 3) {
    const at = [0, 1, 2].map(k => g.index!.getX(t + k));
    yield { corners: at.map(i => new THREE.Vector3().fromBufferAttribute(position, i)), at, region: aOutfit.getX(at[0]) };
  }
}

test('a hoodie covers the top of every character, belt, tie and braces included, near and far, and leaves arms, legs and face free', () => {
  assert.equal(Object.values(APPEARANCE_REGISTRY).filter(e => e.kind === 'palette' && e.cut === 'hoodie').length, HOODIES.length);
  for (const detail of ['near', 'far'] as const) {
    const parts = hoodieShell(detail);
    const shell = new THREE.Group().add(...parts.map(p => new THREE.Mesh(p.geometry, new THREE.MeshBasicMaterial({ side: THREE.DoubleSide }))));
    const { min, max } = new THREE.Box3().setFromObject(shell);
    const triangles = parts.reduce((n, { geometry: g }) => n + (g.index?.count ?? g.getAttribute('position').count) / 3, 0);
    assert.ok(triangles <= (detail === 'near' ? 300 : 90), `${detail}: ${triangles} triangles`);
    assert.ok(min.y > 0.15 && max.y < 0.41, 'between the legs and the mouth');
    assert.ok(max.x < 0.19 && min.x > -0.19 && max.z < 0.135 && min.z > -0.26, JSON.stringify([min, max]));
    const ray = new THREE.Raycaster();
    for (const model of CHARACTER_MODELS) {
      const { root, body } = personOf(model);
      const undo = dressPerson(root, model, { top: 'top.hoodie.blue', bottom: 'bottom.pants.navy', head: null, face: null }, {}, detail);
      const [bones, bone] = [body.skeleton.bones, body.geometry.getAttribute('skinIndex')];
      const out = [...drawnTriangles(body.geometry)].filter(({ corners, at }) => {
        // What is left of the torso itself between the hem and the neck, seen from the front or the back.
        if (at[0] >= scenesVertices(model) || bones[bone.getX(at[0])].name !== 'torso') return false;
        const middle = corners[0].clone().add(corners[1]).add(corners[2]).divideScalar(3);
        if (middle.y < 0.225 || middle.y > 0.335 || Math.abs(middle.x) > 0.1) return false;
        ray.set(middle, new THREE.Vector3(0, 0, Math.sign(middle.z)));
        return ray.intersectObject(shell, true).length === 0;
      });
      // A backpack is worn over it.
      if (!/female-f|male-f/.test(model)) assert.deepEqual(out.map(t => t.corners[0].toArray().map(v => v.toFixed(3)).join()), [], `${model} ${detail}: sticks out of the hoodie`);
      undo();
    }
  }
});
const scenesVertices = (model: CharacterModel) => findBodyMesh(scenes.get(model)!)!.geometry.getAttribute('position').count;

test('a hoodie is part of the body: no mesh of its own, bound to the torso, painted by region, shared by those who wear it, gone when they change', () => {
  assert.deepEqual(accessoryResourceCount(), { geometries: 0, materials: 0 });
  const model = CHARACTER_MODELS[0];
  const look = { top: 'top.hoodie.pink', bottom: 'bottom.plaid.khaki', head: null, face: null };
  const [a, b] = [personOf(model), personOf(model)];
  const own = a.body.geometry;
  const meshes = (root: THREE.Object3D) => { let n = 0; root.traverse(o => { if ((o as THREE.Mesh).isMesh) n++; }); return n; };
  const before = meshes(a.root);
  const undo = [dressPerson(a.root, model, look), dressPerson(b.root, model, { ...look, top: 'top.hoodie.forest' })];
  assert.equal(meshes(a.root), before);
  assert.ok(a.body.geometry !== own);
  assert.ok(a.body.geometry === b.body.geometry, 'the colour is the material\'s');
  assert.deepEqual(accessoryResourceCount(), { geometries: 1, materials: 0 });
  const { skinIndex, aOutfit, skinWeight } = a.body.geometry.attributes;
  const torso = a.body.skeleton.bones.findIndex(bone => bone.name === 'torso');
  const added = Array.from({ length: skinIndex.count - own.getAttribute('position').count }, (_, i) => i + own.getAttribute('position').count);
  assert.ok(added.length > 0 && added.every(i => skinIndex.getX(i) === torso && skinWeight.getX(i) === 1));
  assert.deepEqual([...new Set(added.map(i => aOutfit.getX(i)))].sort(), [REGION.top, REGION.strings, REGION.rib]);
  undo.forEach(u => u());
  assert.ok(a.body.geometry === own);
  assert.deepEqual(accessoryResourceCount(), { geometries: 0, materials: 0 });

  const shirt = dressPerson(a.root, model, { ...look, top: 'top.stripe.navy' });
  assert.ok(a.body.geometry === own, 'patterns change no geometry');
  shirt();
});
