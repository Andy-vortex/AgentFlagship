// One person is one mesh, so one draw call and one more for the shadow, whatever they wear and hold. Dressing
// (scene/dress.ts, scene/meshCuts.ts, scene/palette.ts) goes on as if the body, the head, the things on the head and
// the thing in the hand were each a mesh of their own, and they are; only nobody draws those (`layers`). Once a frame
// OnePerson looks at what they are now and, when something is another one, puts the geometries together anew.
//
//   - A new colour of the clothes is a new material and no new geometry. A new hat, cup or cut of the body is worked out
//     by itself (`segmentOf`, kept as long as its geometry) and joined to the others: a copy of a few arrays. People who
//     look the same share the outcome (scene/sharedGeometry.ts).
//   - What is worn and what is held stand where their own meshes do, to the last bit: the shader gets the matrices of
//     those (scene/palette.ts thingViews). So a cup goes to the desk, and a balloon stays upright, without touching the
//     geometry.
//   - What the shader has to know about a corner is `aOutfit` (scene/palette.ts REGION). Another attribute of the body, for
//     another kind of cloth, say, is a line in ATTRIBUTES and is carried along.
//
// No React; used by scene/Person.tsx. test/office3d/onePerson.test.ts.
import * as THREE from 'three';
import { SKULL_Y } from './hiddenPieces.ts';
import { PAINT_ATTRIBUTE, REGION, REGION_ATTRIBUTE, createPersonMaterial, isOutfit, thingViews } from './palette.ts';
import { acquireGeometry, geometryName, releaseGeometry } from './sharedGeometry.ts';

type Role = 'body' | 'head' | 'worn' | 'held';
const ROLES: readonly Role[] = ['body', 'head', 'worn', 'held'];
/** These cast the shadow and are next to each other in the index; what is worn and held never did (scene/dress.ts). */
const CASTS: ReadonlySet<Role> = new Set(['body', 'head']);

interface Attribute { name: string; size: number; array: Float32ArrayConstructor | Uint16ArrayConstructor }
const ATTRIBUTES: readonly Attribute[] = [
  { name: 'position', size: 3, array: Float32Array },
  { name: 'normal', size: 3, array: Float32Array },
  { name: 'uv', size: 2, array: Float32Array },
  { name: 'skinIndex', size: 4, array: Uint16Array },
  { name: 'skinWeight', size: 4, array: Float32Array },
  { name: REGION_ATTRIBUTE, size: 1, array: Float32Array },
  { name: PAINT_ATTRIBUTE, size: 3, array: Float32Array },
];

/** One part of a person, as it goes into the whole: only the corners its triangles use. */
interface Segment { corners: number; index: Uint16Array; arrays: ReadonlyMap<string, Float32Array | Uint16Array> }
const segments = new WeakMap<THREE.BufferGeometry, Map<string, Segment>>();

function makeSegment(geometry: THREE.BufferGeometry, role: Role, dressed: boolean): Segment {
  const position = geometry.getAttribute('position');
  const count = geometry.index?.count ?? position.count;
  const index = new Uint16Array(count);
  const renamed = new Int32Array(position.count).fill(-1);
  const used: number[] = [];
  for (let i = 0; i < count; i++) {
    const v = geometry.index ? geometry.index.getX(i) : i;
    if (renamed[v] < 0) renamed[v] = used.push(v) - 1;
    index[i] = renamed[v];
  }
  const arrays = new Map<string, Float32Array | Uint16Array>();
  for (const { name, size, array: Kind } of ATTRIBUTES) {
    const out = new Kind(used.length * size);
    const own = CASTS.has(role);
    if (name === REGION_ATTRIBUTE && !(role === 'body' && dressed)) out.fill(role === 'head' ? REGION.head : own ? REGION.other : REGION[role as 'worn' | 'held']);
    // No bone moves a thing; the first one stands in, its index is 0 already.
    else if (name === 'skinWeight' && !own) used.forEach((_, i) => { out[i * size] = 1; });
    else {
      // A thing has its colours in its corners, a body in its texture.
      const from = name !== PAINT_ATTRIBUTE ? geometry.getAttribute(name) : own ? undefined : geometry.getAttribute('color');
      if (from) used.forEach((v, i) => { for (let k = 0; k < size; k++) out[i * size + k] = from.getComponent(v, k); });
    }
    arrays.set(name, out);
  }
  return { corners: used.length, index, arrays };
}

function segmentOf(geometry: THREE.BufferGeometry, role: Role, dressed: boolean): Segment {
  let made = segments.get(geometry);
  if (!made) segments.set(geometry, (made = new Map()));
  const key = `${role}|${dressed}`;
  let segment = made.get(key);
  if (!segment) made.set(key, (segment = makeSegment(geometry, role, dressed)));
  return segment;
}

const nameOf = (role: Role, geometry: THREE.BufferGeometry) => `${role}:${geometryName(geometry)}`;

/** `userData.casts`: which stretch of the index casts a shadow, [start, count]. */
function join(parts: readonly { role: Role; segment: Segment }[]): THREE.BufferGeometry {
  const joined = new THREE.BufferGeometry();
  const sum = (of: (s: Segment) => number) => parts.reduce((n, p) => n + of(p.segment), 0);
  const corners = sum(s => s.corners);
  for (const { name, size, array: Kind } of ATTRIBUTES) {
    const out = new Kind(corners * size);
    let at = 0;
    for (const { segment } of parts) {
      const from = segment.arrays.get(name)!;
      out.set(from, at);
      at += from.length;
    }
    joined.setAttribute(name, new THREE.BufferAttribute(out, size));
  }
  const index = new Uint16Array(sum(s => s.index.length));
  let at = 0;
  let first = 0;
  const casts = [0, 0];
  for (const { role, segment } of parts) {
    if (CASTS.has(role)) {
      if (casts[1] === 0) casts[0] = at;
      casts[1] += segment.index.length;
    }
    for (const v of segment.index) index[at++] = first + v;
    first += segment.corners;
  }
  joined.setIndex(new THREE.BufferAttribute(index, 1));
  joined.userData.casts = casts;
  return joined;
}

/** How far a hand, or the place on the desk for what was in it, is from the middle of the body. */
const REACH = { y: 0.35, r: 0.62 };

class PersonMesh extends THREE.SkinnedMesh {
  worn: THREE.Object3D | null = null;
  held: THREE.Object3D | null = null;
  override onBeforeRender = (_gl: unknown, _scene: unknown, camera: THREE.Camera, _geometry: unknown, material: THREE.Material): void => {
    const views = thingViews(material);
    if (views && this.worn) views.uWornView.value.multiplyMatrices(camera.matrixWorldInverse, this.worn.matrixWorld);
    if (views && this.held) views.uHeldView.value.multiplyMatrices(camera.matrixWorldInverse, this.held.matrixWorld);
  };
  override raycast(): void {
    // Picking goes by the hit zone in scene/Person.tsx.
  }
  override onBeforeShadow(): void {
    const [start, count] = this.geometry.userData.casts as [number, number];
    this.geometry.setDrawRange(start, count);
  }
  override onAfterShadow(): void {
    this.geometry.setDrawRange(0, Infinity);
  }
}

/** What `mesh` is drawn as is up to somebody else now; what hangs on it, and where it is, stays as it was. */
const hide = (mesh: THREE.Mesh) => { mesh.layers.mask = 0; };
const show = (mesh: THREE.Mesh) => { mesh.layers.set(0); };

export class OnePerson {
  readonly mesh: PersonMesh;
  private readonly body: THREE.SkinnedMesh;
  private readonly plain: THREE.Material;
  private readonly now: Record<Role, THREE.Mesh | null>;
  private shown = '';
  /** What the present geometry was put together from, by name. */
  private segments = new Map<string, Segment>();
  private key: string | null = null;

  /** null for a model without a body of its own (then its parts are drawn as they are). */
  static of(root: THREE.Object3D): OnePerson | null {
    const find = (name: RegExp) => {
      let found: THREE.SkinnedMesh | null = null;
      root.traverse(o => { if (!found && (o as THREE.SkinnedMesh).isSkinnedMesh && name.test(o.name)) found = o as THREE.SkinnedMesh; });
      return found as THREE.SkinnedMesh | null;
    };
    const body = find(/body/i);
    const head = find(/head/i);
    // One skeleton for both (personMotion.ts shareSkeletons), one place and one material: else they are not one mesh.
    if (!body || Array.isArray(body.material) || (head && (head.skeleton !== body.skeleton || head.parent !== body.parent || head.material !== body.material))) return null;
    return new OnePerson(body, head);
  }

  private constructor(body: THREE.SkinnedMesh, head: THREE.SkinnedMesh | null) {
    this.body = body;
    this.plain = createPersonMaterial(body.material as THREE.Material);
    this.now = { body, head, worn: null, held: null };
    this.mesh = new PersonMesh(new THREE.BufferGeometry(), this.plain);
    this.mesh.name = 'ao-person';
    this.mesh.position.copy(body.position);
    this.mesh.quaternion.copy(body.quaternion);
    this.mesh.scale.copy(body.scale);
    this.mesh.castShadow = body.castShadow;
    this.mesh.receiveShadow = body.receiveShadow;
    this.mesh.bind(body.skeleton, body.bindMatrix);
    this.mesh.boundingSphere = new THREE.Sphere();
  }

  /**
   * Once per frame, after what is held has been put in its place and before the frame is drawn. `owner` is the person's own
   * group: a thing put down on the desk is a child of it. Cheap when nothing changed.
   */
  update(owner: THREE.Object3D): void {
    if (!this.mesh.parent) this.body.parent!.add(this.mesh);
    this.now.worn = this.mesh.worn = this.childOf('ao-wearable');
    this.now.held = this.mesh.held = this.childOf('ao-held') ?? owner.children.find(o => o.name === 'ao-held') as THREE.Mesh | undefined ?? null;
    for (const role of ROLES) if (this.now[role]) hide(this.now[role]);
    const material = this.body.material as THREE.Material;
    const dressed = isOutfit(material);
    this.mesh.material = dressed ? material : this.plain;
    let shown = dressed ? '' : 'plain';
    const order = this.order();
    for (const role of order) if (this.now[role]?.visible) shown += `+${nameOf(role, this.now[role].geometry)}`;
    if (shown === this.shown) return;
    this.shown = shown;
    const old = this.key;
    this.key = 'person:' + shown;
    const segments = new Map<string, Segment>();
    const parts = order.flatMap(role => {
      const mesh = this.now[role];
      if (!mesh?.visible) return [];
      const name = `${dressed}:${nameOf(role, mesh.geometry)}`;
      const segment = this.segments.get(name) ?? segmentOf(mesh.geometry, role, dressed);
      segments.set(name, segment);
      return [{ role, segment }];
    });
    this.segments = segments;
    this.mesh.geometry = acquireGeometry(this.key, () => join(parts));
    if (old) releaseGeometry(old);
    this.measure();
  }

  /**
   * Where two surfaces lie in one another (glasses on a face, headphones in the hair), the one drawn last gets the
   * pixels both have the same depth for. So the parts come in the order three.js draws them in as meshes of their own:
   * the older material first. The clothes are younger than the model they are for. (What is worn between a head and a
   * younger body is drawn after both: the shadow needs those two next to each other.)
   */
  private order(): readonly Role[] {
    const age = (mesh: THREE.Mesh | null) => (mesh?.material as THREE.Material | undefined)?.id ?? Infinity;
    const { body, head, worn, held } = this.now;
    const person: Role[] = age(head) < age(body) ? ['head', 'body'] : ['body', 'head'];
    return Math.min(age(worn), age(held)) < age(head ?? body) ? ['worn', 'held', ...person] : [...person, 'worn', 'held'];
  }

  /** The mesh of that name hanging on one of the person's bones. */
  private childOf(name: string): THREE.Mesh | null {
    for (const bone of this.body.skeleton.bones) {
      const mesh = bone.children.find(o => o.name === name);
      if (mesh) return mesh as THREE.Mesh;
    }
    return null;
  }

  /** A ball round the person in every pose, for the renderer to tell whether they are in the picture. */
  private measure(): void {
    const ball = this.mesh.boundingSphere!.set(new THREE.Vector3(0, 0.42, 0), 0.5);
    const { worn, held } = this.now;
    const around = (mesh: THREE.Mesh) => {
      if (!mesh.geometry.boundingSphere) mesh.geometry.computeBoundingSphere();
      return mesh.geometry.boundingSphere!;
    };
    if (worn) {
      const { center, radius } = around(worn);
      ball.union(new THREE.Sphere(new THREE.Vector3(0, SKULL_Y, 0).add(center), radius));
    }
    if (held) {
      const { center, radius } = around(held);
      ball.union(new THREE.Sphere(new THREE.Vector3(0, REACH.y, 0), REACH.r + center.length() + radius));
    }
  }

  /** Everything back as it was; `update` begins anew. */
  dispose(): void {
    this.mesh.removeFromParent();
    this.mesh.geometry = new THREE.BufferGeometry();
    if (this.key) releaseGeometry(this.key);
    this.key = null;
    this.shown = '';
    this.segments.clear();
    this.plain.dispose();
    for (const mesh of Object.values(this.now)) if (mesh) show(mesh);
  }
}
