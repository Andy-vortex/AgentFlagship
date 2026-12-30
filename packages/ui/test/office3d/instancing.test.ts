import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { FURNITURE_MODELS, OPTIONAL_PIECES, activePieces } from '../../src/office3d/logic/furniture.ts';
import { PLAN, deskProps, layoutOffice, planRoom, type LayoutMember } from '../../src/office3d/logic/layout.ts';
import {
  C, CHAIR_AT, CHAIR_BACK, DESK_TOP, FAR_FACTOR, GLOW_ATTRIBUTE, IDENTITY, MAX_PINS, boardFrameParts, bulbParts, chairParts, glassParts, mergeParts,
  modelBatch, mugParts, partsBatch, pinMatrices, pinParts, rollChairs, roomInstances, screenBatch, screenLook, screenMaterial, shellParts,
  smallPropsVisible, SmallThings, type InstanceBatch, type Part, type PieceView,
} from '../../src/office3d/scene/instancing.ts';

const people = (n: number, activity: LayoutMember['activity'] = 'working'): LayoutMember[] =>
  Array.from({ length: n }, (_, i) => ({ id: 'm' + String(i).padStart(2, '0'), activity }));

const position = (m: THREE.Matrix4) => new THREE.Vector3().setFromMatrixPosition(m);
const close = (a: number, b: number, eps = 1e-6) => Math.abs(a - b) < eps;

async function loadModel(path: string): Promise<{ scene: THREE.Group; offset: THREE.Vector3 }> {
  const buf = readFileSync(new URL('../../public' + path, import.meta.url));
  const gltf = await new GLTFLoader().parseAsync(buf.buffer.slice(buf.byteOffset, buf.byteOffset + buf.byteLength), '');
  // As the model cache does: every primitive casts and receives; batches decide what casts.
  gltf.scene.traverse(o => { if ((o as THREE.Mesh).isMesh) o.castShadow = o.receiveShadow = true; });
  const box = new THREE.Box3().setFromObject(gltf.scene);
  const center = box.getCenter(new THREE.Vector3());
  return { scene: gltf.scene, offset: new THREE.Vector3(-center.x, -box.min.y, -center.z) };
}

/** Counts dispose events of everything a batch made or shares. */
function watch(objects: readonly { addEventListener: (t: 'dispose', f: () => void) => void }[]) {
  const counts = objects.map(() => 0);
  objects.forEach((o, i) => o.addEventListener('dispose', () => { counts[i]++; }));
  return counts;
}

test('screen look: lit screens take the member colour, waiting ones are dimmed, the others dark', () => {
  assert.deepEqual(screenLook('dim', '#ff0000'), { color: '#9aa9ba', intensity: 0.28 });
  assert.deepEqual(screenLook('off', '#ff0000'), { color: '#2b313b', intensity: 0 });
  const on = screenLook('brand', '#ff0000');
  assert.equal(on.intensity, 1.6);
  assert.notEqual(on.color, '#ffffff');
  assert.equal(on.color.slice(0, 3), '#ff', 'tinted towards the brand colour');
  assert.notEqual(screenLook('brand', '#0000ff').color, on.color, 'each member has their own screen colour');
});

test('screen look: review blue, rework amber, failure red, lit and the same for every member', () => {
  const tones = ['blue', 'amber', 'red'] as const;
  for (const tone of tones) {
    const a = screenLook(tone, '#ff0000');
    assert.deepEqual(screenLook(tone, '#0000ff'), a, `${tone} does not depend on the member colour`);
    assert.ok(a.intensity > 1, `${tone} is lit`);
  }
  const hue = (hex: string) => new THREE.Color(hex).getHSL({ h: 0, s: 0, l: 0 }, THREE.SRGBColorSpace);
  const blue = hue(screenLook('blue', '#000000').color);
  const amber = hue(screenLook('amber', '#000000').color);
  const red = hue(screenLook('red', '#000000').color);
  assert.ok(blue.h > 0.55 && blue.h < 0.7, 'blue: ' + blue.h);
  assert.ok(amber.h > 0.08 && amber.h < 0.14, 'amber: ' + amber.h);
  assert.ok(red.h < 0.03 || red.h > 0.97, 'red: ' + red.h);
  for (const c of [blue, amber, red]) assert.ok(c.s > 0.8, 'saturated, so the three read apart from the white-ish brand screens');
  const colours = new Set((['brand', 'dim', 'off', ...tones] as const).map(t => screenLook(t, '#00aaff').color));
  assert.equal(colours.size, 6, 'six screen states, six colours');
});

test('layout to instances: one matrix per desk for desk, screen, keyboard, mouse, chair and screen face', () => {
  const layout = layoutOffice(people(12));
  const inst = roomInstances(layout.plan, layout.desks, []);
  const spec = (model: string, cast?: boolean) => inst.models.filter(s => s.model === model && (cast === undefined || s.cast === cast));
  for (const model of [FURNITURE_MODELS.desk, FURNITURE_MODELS.computerScreen, FURNITURE_MODELS.computerKeyboard, FURNITURE_MODELS.computerMouse]) {
    const list = spec(model);
    assert.equal(list.length, 1, model + ' is one batch');
    assert.equal(list[0].matrices.length, 12, model);
  }
  assert.equal(inst.chairs.length, 12);
  assert.equal(inst.screens.length, 12);
  assert.equal(new Set(inst.models.map(s => s.key)).size, inst.models.length, 'batch keys are unique');
  // Desk things follow each member's fixed set.
  const count = (prop: string) => layout.desks.filter(d => deskProps(d.memberId).includes(prop as never)).length;
  assert.equal(inst.deskMugs.length, count('mug'));
  assert.equal(spec(FURNITURE_MODELS.laptop)[0]?.matrices.length ?? 0, count('laptop'));
  assert.equal(spec(FURNITURE_MODELS.books)[0]?.matrices.length ?? 0, count('books'));
  assert.equal(spec(FURNITURE_MODELS.lampRoundTable)[0]?.matrices.length ?? 0, count('tableLamp'));
  assert.equal(spec(FURNITURE_MODELS.plantSmall2, false)[0]?.matrices.length ?? 0, count('plant'));
  assert.equal(spec(FURNITURE_MODELS.plantSmall2, true)[0].matrices.length, layout.plan.plants.length, 'floor plants');
  assert.equal(inst.bulbs.length, count('tableLamp') + 1, 'table lamps and the floor lamp');
  assert.equal(inst.roomMugs.length, 3, 'two on the bar, one on the low table');
});

test('instances stand where the separate meshes stood', () => {
  const layout = layoutOffice([{ id: 'a', activity: 'working' }, { id: 'b', activity: 'resting' }]);
  const inst = roomInstances(layout.plan, layout.desks, []);
  layout.desks.forEach((desk, i) => {
    // The desk group is turned half way, the screen group back: the face is 0.07 - 0.054 behind the desk centre.
    const face = position(inst.screens[i]);
    assert.ok(close(face.x, desk.x) && close(face.y, DESK_TOP + 0.185) && close(face.z, desk.z - 0.07 + 0.054), JSON.stringify(face));
    const chair = position(inst.chairs[i]);
    assert.ok(close(chair.x, desk.x));
    assert.ok(close(chair.z, desk.z + (desk.occupied ? 0.5 : 0.34)), 'an empty desk has its chair pushed in');
    const kb = inst.models.find(s => s.model === FURNITURE_MODELS.computerKeyboard)!.matrices[i];
    assert.ok(close(position(kb).z, desk.z + 0.12) && close(position(kb).y, DESK_TOP));
    // The screen faces the person (+z after both turns): its normal stays +z.
    const normal = new THREE.Vector3(0, 0, 1).transformDirection(inst.screens[i]);
    assert.ok(close(normal.z, 1), 'screen faces the viewer');
  });
  assert.equal(layout.desks.filter(d => d.occupied).length, 1, 'the resting member is away from the desk');
  // Optional pieces go to their anchor with their turn (degrees) and scale.
  const all = new Map(OPTIONAL_PIECES.map(p => [p.id, { on: true, spot: 0 }]));
  const pieces: PieceView[] = activePieces(all, layout.plan).map(p => ({ id: p.piece.id, model: p.piece.model, at: p.at, scale: p.piece.scale }));
  const withPieces = roomInstances(layout.plan, layout.desks, pieces);
  for (const p of pieces) {
    const m = withPieces.models.filter(s => s.model === p.model).flatMap(s => s.matrices);
    assert.ok(m.some(x => close(position(x).x, p.at.x) && close(position(x).z, p.at.z)), p.id);
  }
});

test('a chair rolled back: room to stand between it and the desk, and clear of the desk behind', () => {
  const layout = layoutOffice(people(12));
  const inst = roomInstances(layout.plan, layout.desks.map((d, i) => ({ ...d, occupied: i % 2 === 0, chairBack: i < 6 })), []);
  layout.desks.forEach((desk, i) => {
    assert.ok(close(position(inst.chairs[i]).z, desk.z + (i < 6 ? CHAIR_AT.back : i % 2 === 0 ? CHAIR_AT.seat : CHAIR_AT.in)));
  });
  // The body of a character is 0.11 deep to the front and 0.17 to the back of its middle; the seat begins 0.075 before
  // the middle of the chair, a desk is 0.556 deep.
  assert.ok(CHAIR_AT.back - 0.075 - PLAN.seat > 0.17 && PLAN.seat - 0.11 > 0.278, 'nobody stands in the chair or the desk');
  assert.ok(CHAIR_AT.back + CHAIR_BACK.at + CHAIR_BACK.thick / 2 < PLAN.rowPitch - 0.278, 'nor the chair in the next desk');
});

test('chairs roll: softly to where they belong, never past it, and then they rest; another chair is just there', () => {
  const at = (z: number, x = 0) => new THREE.Matrix4().makeTranslation(x, 0, z);
  const shown: THREE.Matrix4[] = [];
  assert.equal(rollChairs(shown, [at(CHAIR_AT.seat), at(5)], 0), false, 'the first ones stand where they stand');
  const wanted = [at(CHAIR_AT.back), at(5, 0.8)];
  assert.equal(rollChairs(shown, wanted, 0), true);
  assert.ok(close(position(shown[0]).z, CHAIR_AT.seat), 'no jump');
  assert.ok(close(position(shown[1]).x, 0.8), 'a chair at another desk is another chair');
  let last: number = CHAIR_AT.seat;
  let steps = 0;
  while (rollChairs(shown, wanted, 1 / 60)) {
    const z = position(shown[0]).z;
    assert.ok(z > last && z < CHAIR_AT.back && z - last < 0.05, `${last} -> ${z}`);
    last = z;
    steps++;
    assert.ok(steps < 60, 'within a second');
  }
  assert.ok(steps > 10 && close(position(shown[0]).z, CHAIR_AT.back));
  assert.equal(rollChairs(shown, wanted, 1 / 60), false);
  assert.equal(rollChairs(shown, wanted.slice(0, 1), 1 / 60), false);
  assert.equal(shown.length, 1);
});

test('shadows and the far view: only floor-standing furniture casts; keyboard, mouse and desk mugs hide from far away', () => {
  const layout = layoutOffice(people(9));
  const inst = roomInstances(layout.plan, layout.desks, []);
  const by = (model: string) => inst.models.filter(s => s.model === model);
  for (const m of [FURNITURE_MODELS.desk, FURNITURE_MODELS.computerScreen, FURNITURE_MODELS.kitchenBar, FURNITURE_MODELS.lampRoundFloor]) {
    assert.ok(by(m).every(s => s.cast), m);
  }
  for (const m of [FURNITURE_MODELS.computerKeyboard, FURNITURE_MODELS.computerMouse, FURNITURE_MODELS.laptop, FURNITURE_MODELS.books, FURNITURE_MODELS.lampRoundTable, FURNITURE_MODELS.rugRounded]) {
    assert.ok(by(m).every(s => !s.cast), m);
  }
  assert.deepEqual(inst.models.filter(s => s.small).map(s => s.model).sort(), [FURNITURE_MODELS.computerKeyboard, FURNITURE_MODELS.computerMouse].sort());
  assert.ok(smallPropsVisible(10, 10));
  assert.ok(smallPropsVisible(10 * FAR_FACTOR, 10));
  assert.ok(!smallPropsVisible(10 * FAR_FACTOR + 0.01, 10));
  assert.ok(smallPropsVisible(100, 0), 'no default distance yet: shown');
  const small = new SmallThings();
  const shown: boolean[] = [];
  const fake = { setShown: (on: boolean) => shown.push(on) } as unknown as InstanceBatch;
  const untrack = small.track(fake);
  assert.equal(small.set(true), false, 'no change, nothing to do');
  assert.equal(small.set(false), true);
  untrack();
  small.set(true);
  assert.deepEqual(shown, [true, false], 'an untracked batch is left alone');
});

test('merging keeps every vertex, colours each part and makes one geometry per material', () => {
  const chair = chairParts();
  const sum = (parts: readonly Part[]) => parts.reduce((n, p) => n + p.geometry.getAttribute('position').count, 0);
  const chairVertices = sum(chair);
  const disposed = watch(chair.map(p => p.geometry));
  const groups = mergeParts(chair);
  assert.equal(groups.length, 3, 'seat and back / pole / foot');
  assert.equal(groups.reduce((n, g) => n + g.geometry.getAttribute('position').count, 0), chairVertices);
  assert.deepEqual(disposed, [1, 1, 1, 1], 'the source geometries are freed');
  const seat = groups.find(g => g.cast && g.receive)!;
  const linear = new THREE.Color(C.chairSeat);
  const col = seat.geometry.getAttribute('color');
  assert.ok(close(col.getX(0), linear.r) && close(col.getY(0), linear.g) && close(col.getZ(0), linear.b), 'linear vertex colour');
  assert.equal(seat.geometry.getAttribute('position').count, 48, 'two boxes of 24 vertices');

  for (const n of [1, 4, 12]) {
    const plan = planRoom(n);
    const shell = shellParts(plan);
    const vertices = sum(shell);
    const merged = mergeParts(shell);
    assert.equal(merged.reduce((k, g) => k + g.geometry.getAttribute('position').count, 0), vertices, 'room of ' + n);
    assert.ok(merged.length <= 8, `the room shell is at most 8 draw calls, got ${merged.length}`);
    assert.ok(merged.some(g => g.cast) && merged.some(g => !g.cast), 'walls cast, frames and notes do not');
  }
  assert.equal(mergeParts(glassParts(planRoom(12))).length, 1, 'all window panes: one draw call');
  assert.equal(mergeParts(mugParts()).length, 1, 'mug and handle: one draw call');
});

test('model instances: the model baked into one InstancedMesh, every vertex drawn is one of the model where <Model> put it, the cached model left alone', async () => {
  const desk = await loadModel(FURNITURE_MODELS.desk);
  const meshes: THREE.Mesh[] = [];
  desk.scene.traverse(o => { if ((o as THREE.Mesh).isMesh) meshes.push(o as THREE.Mesh); });
  assert.ok(meshes.length > 1, 'the desk has several primitives');
  const shared = watch([...meshes.map(m => m.geometry), ...meshes.map(m => m.material as THREE.Material)]);
  const at = [new THREE.Matrix4().makeTranslation(1, 0, 2), new THREE.Matrix4().makeRotationY(Math.PI).setPosition(-1, 0, 0)];
  const batch = modelBatch(desk.scene, desk.offset, 2, true);
  assert.equal(batch.meshes.length, 1, 'one draw call per pass');
  assert.equal(batch.object.visible, false, 'nothing drawn before it is placed');
  batch.setMatrices(at);
  assert.equal(batch.object.visible, true);
  const mesh = batch.meshes[0];
  assert.equal(mesh.count, 2);
  assert.equal(mesh.castShadow, true);
  const got = new THREE.Matrix4();
  at.forEach((m, i) => {
    mesh.getMatrixAt(i, got);
    assert.ok(got.elements.every((v, j) => close(v, m.elements[j])), 'instance ' + i);
  });
  // Offset x the primitive's place in the model, coloured by its material; what nobody sees is left out (leanMesh.test.ts).
  desk.scene.updateMatrixWorld(true);
  const shift = new THREE.Matrix4().makeTranslation(desk.offset.x, desk.offset.y, desk.offset.z);
  const pos = mesh.geometry.getAttribute('position');
  const col = mesh.geometry.getAttribute('color');
  const v = new THREE.Vector3();
  const all: Array<{ p: THREE.Vector3; c: THREE.Color }> = [];
  const [box, drawn] = [new THREE.Box3(), new THREE.Box3()];
  let indices = 0;
  for (const m of meshes) {
    const place = shift.clone().multiply(m.matrixWorld);
    const src = m.geometry.getAttribute('position');
    const c = (m.material as THREE.MeshStandardMaterial).color;
    indices += m.geometry.index!.count;
    for (let i = 0; i < src.count; i++) {
      v.fromBufferAttribute(src, i).applyMatrix4(place);
      all.push({ p: v.clone(), c });
      box.expandByPoint(v);
    }
  }
  for (let k = 0; k < pos.count; k++) {
    v.fromBufferAttribute(pos, k);
    assert.ok(all.some(o => o.p.distanceTo(v) < 1e-5 && close(col.getX(k), o.c.r) && close(col.getY(k), o.c.g) && close(col.getZ(k), o.c.b)), `vertex ${k} is none of the model's`);
    drawn.expandByPoint(v);
  }
  assert.ok(drawn.min.distanceTo(box.min) < 1e-4 && drawn.max.distanceTo(box.max) < 1e-4, 'the same size');
  assert.ok(mesh.geometry.index!.count < indices, 'fewer triangles');
  assert.equal((mesh.material as THREE.MeshStandardMaterial).vertexColors, true);
  // The bounds used for culling cover every instance.
  mesh.computeBoundingSphere();
  assert.ok(mesh.boundingSphere!.containsPoint(new THREE.Vector3(1, 0.3, 2)));
  assert.ok(mesh.boundingSphere!.containsPoint(new THREE.Vector3(-1, 0.3, 0)));
  const own = watch([mesh, mesh.geometry, mesh.material as THREE.Material]);
  batch.dispose();
  batch.dispose();
  assert.ok(own.every(n => n === 1), 'the InstancedMesh, the baked geometry and its material released once: ' + JSON.stringify(own));
  assert.ok(shared.every(n => n === 0), 'the cached model geometry and materials are left to the model cache');
  assert.equal(modelBatch(desk.scene, desk.offset, 3, false).meshes.every(m => !m.castShadow), true, 'flat batch casts nothing');
});

test('part batches and screens free what they made, once', () => {
  for (const make of [() => partsBatch(chairParts(), 12), () => partsBatch(shellParts(planRoom(12)), 1), () => partsBatch(bulbParts(), 3), () => screenBatch(12)]) {
    const batch = make();
    const owned = watch([...batch.owned.geometries, ...batch.owned.materials, ...batch.meshes]);
    assert.ok(batch.owned.geometries.length > 0 && batch.owned.materials.length > 0);
    batch.dispose();
    batch.dispose();
    assert.ok(owned.every(n => n === 1), JSON.stringify(owned));
  }
});

test('screens: one draw call, colour and glow per desk, for all six states', () => {
  const tones = ['brand', 'dim', 'off', 'blue', 'amber', 'red'] as const;
  const batch = screenBatch(tones.length);
  batch.setMatrices(tones.map(() => new THREE.Matrix4()));
  const looks = tones.map(t => screenLook(t, '#00aaff'));
  batch.setLooks(looks);
  const mesh = batch.meshes[0];
  assert.equal(batch.meshes.length, 1);
  assert.equal(batch.owned.materials.length, 1, 'one material for every state');
  const c = new THREE.Color();
  looks.forEach((look, i) => {
    mesh.getColorAt(i, c);
    const want = new THREE.Color(look.color);
    assert.ok(close(c.r, want.r) && close(c.g, want.g) && close(c.b, want.b), `linear colour of the ${tones[i]} screen`);
  });
  const glow = mesh.geometry.getAttribute(GLOW_ATTRIBUTE);
  assert.deepEqual(tones.map((_, i) => Math.round(glow.getX(i) * 100) / 100), looks.map(l => Math.round(l.intensity * 100) / 100));
  assert.deepEqual([glow.getX(0), glow.getX(1), glow.getX(2)].map(v => Math.round(v * 100) / 100), [1.6, 0.28, 0]);
  batch.dispose();
});

test('the screen shader patch still finds the lines it changes in this three.js', () => {
  const m = screenMaterial();
  const shader = {
    vertexShader: THREE.ShaderLib.physical.vertexShader,
    fragmentShader: THREE.ShaderLib.physical.fragmentShader,
  } as unknown as THREE.WebGLProgramParametersWithUniforms;
  m.onBeforeCompile(shader, undefined as unknown as THREE.WebGLRenderer);
  assert.match(shader.vertexShader, new RegExp(`attribute float ${GLOW_ATTRIBUTE};`));
  assert.match(shader.vertexShader, /vGlow = instanceGlow;/);
  assert.match(shader.fragmentShader, /totalEmissiveRadiance = emissive \* vColor \* vGlow;/);
  assert.equal(m.customProgramCacheKey(), 'office3d-screen-glow');
  m.dispose();
});

test('board: frame, and one pin per waiting person up to four', () => {
  const plan = planRoom(6);
  assert.equal(pinMatrices(plan, 0).length, 0);
  assert.equal(pinMatrices(plan, 2).length, 2);
  assert.equal(pinMatrices(plan, 9).length, MAX_PINS);
  const pins = partsBatch(pinParts(), MAX_PINS);
  pins.setMatrices(pinMatrices(plan, 0));
  assert.equal(pins.object.visible, false, 'no pins, no draw call');
  pins.setMatrices(pinMatrices(plan, 3));
  assert.equal(pins.meshes[0].count, 3);
  pins.dispose();
  const frame = partsBatch(boardFrameParts(plan), 1);
  frame.setMatrices(IDENTITY);
  frame.setLook({ color: C.boardWait, emissive: C.boardWait, emissiveIntensity: 0.25 });
  const mat = frame.meshes[0].material as THREE.MeshStandardMaterial;
  assert.ok(mat.color.equals(new THREE.Color(C.boardWait)) && mat.emissiveIntensity === 0.25);
  frame.dispose();
});

test('repeated mounting and changing the team size frees everything made on the way', async () => {
  // Mirrors InstancedFurniture: a batch per key, rebuilt when its count changes (the old one freed),
  // matrices written in place otherwise, everything freed on unmount. Live = made - freed.
  const models = new Map<string, { scene: THREE.Group; offset: THREE.Vector3 }>();
  for (const path of Object.values(FURNITURE_MODELS)) models.set(path, await loadModel(path));
  let live = 0;
  const made = (batch: InstanceBatch) => {
    const all: THREE.EventDispatcher<{ dispose: object }>[] = [...batch.meshes, ...batch.owned.geometries, ...batch.owned.materials];
    live += all.length;
    for (const o of all) o.addEventListener('dispose', () => { live--; });
    return batch;
  };
  const sizes = [12, 4, 12, 1, 9, 12, 0, 12];
  let baseline = -1;
  for (let mount = 0; mount < 3; mount++) {
    const batches = new Map<string, { count: number; batch: InstanceBatch }>();
    const place = (key: string, count: number, build: () => InstanceBatch, matrices: readonly THREE.Matrix4[]) => {
      let entry = batches.get(key);
      if (entry && entry.count !== count) {
        entry.batch.dispose();
        entry = undefined;
      }
      if (!entry) {
        entry = { count, batch: made(build()) };
        batches.set(key, entry);
      }
      entry.batch.setMatrices(matrices);
    };
    for (const n of sizes) {
      const layout = layoutOffice(people(n));
      const inst = roomInstances(layout.plan, layout.desks, []);
      const seen = new Set<string>();
      for (const s of inst.models) {
        seen.add(s.key);
        const m = models.get(s.model)!;
        place(s.key, s.matrices.length, () => modelBatch(m.scene, m.offset, s.matrices.length, s.cast), s.matrices);
      }
      for (const [key, list, parts] of [['chairs', inst.chairs, chairParts], ['deskMugs', inst.deskMugs, mugParts], ['roomMugs', inst.roomMugs, mugParts], ['bulbs', inst.bulbs, bulbParts]] as const) {
        if (list.length === 0) continue;
        seen.add(key);
        place(key, list.length, () => partsBatch(parts(), list.length), list);
      }
      if (inst.screens.length > 0) {
        seen.add('screens');
        place('screens', inst.screens.length, () => screenBatch(inst.screens.length), inst.screens);
      }
      seen.add('shell:' + n);
      place('shell:' + n, 1, () => partsBatch(shellParts(layout.plan), 1), IDENTITY);
      for (const [key, entry] of batches) {
        if (!seen.has(key)) {
          entry.batch.dispose();
          batches.delete(key);
        }
      }
      if (n === 12 && baseline < 0) baseline = live;
      if (n === 12) assert.equal(live, baseline, 'back at 12 desks, as many live resources as the first time');
    }
    for (const { batch } of batches.values()) batch.dispose();
    assert.equal(live, 0, 'unmount ' + mount + ' frees everything');
  }
  // The models were only borrowed.
  for (const m of models.values()) {
    m.scene.traverse(o => {
      const mesh = o as THREE.Mesh;
      if (mesh.isMesh) assert.ok(mesh.geometry.getAttribute('position'), 'model geometry intact');
    });
  }
});
