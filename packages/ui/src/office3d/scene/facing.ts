// Of everything solid in the room about half the triangles look away from the camera: the back of a cupboard, the far side
// of a wall. The graphics card throws them away, but only after they were sent to it and counted. Here they are not sent:
// the triangles of a mesh are put in order by where they look, those that look away from the usual side of the room at
// both ends, and for every picture the list is cut short at either end up to the first triangle that does look at the
// camera. That is worked out from where the camera is in this very picture and from each triangle itself, so whatever the
// camera does nothing is missing (a pixel here and there on an edge comes out a shade different). The shadow map gets the
// whole list; the light sees the other side of things. No draw call, geometry or texture more. test/office3d/facing.test.ts.
import * as THREE from 'three';
import { DEFAULT_DIR } from '../logic/cameraControl.ts';

/** Corners that move while the geometry is drawn (a plant in the air): their triangles are always drawn. */
export interface Living { readonly start: number; readonly count: number }

/** A stretch of the index that is drawn by itself, as corners: from `start`, `count` of them. */
export interface Stretch { readonly start: number; readonly count: number }

/** Room units: a triangle the camera is this little behind of is still drawn, so rounding on the graphics card changes nothing. */
const MARGIN = 1e-4;
const RAD = 180 / Math.PI;
/** How steeply the usual view looks down: what is turned up a little is seen from further around. */
const SLOPE = DEFAULT_DIR.y / Math.hypot(DEFAULT_DIR.x, DEFAULT_DIR.z);
const USUAL = Math.atan2(DEFAULT_DIR.x, DEFAULT_DIR.z) * RAD;
/** Room units: triangles whose planes are no further apart than this lie in one plane; what is reckoned for them differs by rounding only. */
const ONE_PLANE = 1e-4;
/** How things are turned against the usual side is taken in steps of this (degrees), each with an order of its own. */
const STEP = 15;

const [a, b, c] = [new THREE.Vector3(), new THREE.Vector3(), new THREE.Vector3()];
const matrix = new THREE.Matrix4();
const eye = new THREE.Vector3();
/** Where the camera is as each instance sees it, one after the other; grows as needed. */
let eyes = new Float64Array(64 * 3);

/** Asked when the mesh is first put somewhere, so whoever makes glass of it (materials.ts) has done so: whether the triangles of `material` that look away from the camera are never drawn, and their order makes no difference. */
function hidesItsBack(material: THREE.Material | THREE.Material[]): boolean {
  return !Array.isArray(material) && material.side === THREE.FrontSide && !material.transparent;
}

const between = (degrees: number) => ((((degrees + 180) % 360) + 360) % 360) - 180;

/** The stretches of one mesh's index, each in order and cut for every picture. The geometry has to be the mesh's own, with an index. */
export class Facing {
  private readonly mesh: THREE.InstancedMesh;
  private readonly living: readonly Living[];
  /** Per stretch: its corners as they first were, so that an order never depends on the one before; normal and distance from the origin of every triangle's plane, in the order of the index. */
  private readonly planes: ReadonlyArray<{ stretch: Stretch; corners: ArrayLike<number>; of: Float32Array }>;
  /** Around which side (degrees, in the mesh's own frame) the triangles are in order; null: not yet. */
  private around: number | null = null;
  /** `position.version` the planes are of, and the one of the last picture. */
  private known = -1;
  private last = -1;

  constructor(mesh: THREE.InstancedMesh, stretches: readonly Stretch[], living: readonly Living[] = []) {
    this.mesh = mesh;
    this.living = living;
    const { array } = mesh.geometry.index!;
    this.planes = stretches.map(stretch => ({ stretch, corners: array.slice(stretch.start, stretch.start + stretch.count), of: new Float32Array((stretch.count / 3) * 4) }));
  }

  /** Puts the triangles in order for where the instances stand now. Before the picture, and cheap when they have not turned. */
  arrange(): void {
    const { instanceMatrix, count, material } = this.mesh;
    if (count === 0 || !hidesItsBack(material)) return;
    let [x, z] = [0, 0];
    for (let i = 0; i < count; i++) {
      matrix.fromArray(instanceMatrix.array, i * 16);
      const e = matrix.elements;
      x += (e[0] * DEFAULT_DIR.x + e[2] * DEFAULT_DIR.z) / Math.hypot(e[0], e[1], e[2]);
      z += (e[8] * DEFAULT_DIR.x + e[10] * DEFAULT_DIR.z) / Math.hypot(e[8], e[9], e[10]);
    }
    const side = USUAL + Math.round(between(Math.atan2(x, z) * RAD - USUAL) / STEP) * STEP;
    if (side === this.around) return;
    this.around = side;
    const index = this.mesh.geometry.index!;
    for (const { stretch, corners, of } of this.planes) {
      index.array.set(corners, stretch.start);
      this.reckon(stretch, of);
      const n = stretch.count / 3;
      const keys = new Float64Array(n);
      for (let t = 0; t < n; t++) {
        const [nx, ny, nz] = [of[t * 4], of[t * 4 + 1], of[t * 4 + 2]];
        const flat = Math.hypot(nx, nz);
        if (flat < 1e-6) continue;
        const away = between(Math.atan2(nx, nz) * RAD - side);
        const more = Math.asin(Math.max(-1, Math.min(1, (ny / flat) * SLOPE))) * RAD;
        keys[t] = Math.sign(away) * Math.round(Math.max(0, Math.abs(away) - more));
      }
      // Of those that look the same way, the ones the camera has to come round furthest for are further out.
      const order = Array.from({ length: n }, (_, t) => t).sort((s, t) =>
        keys[s] - keys[t] || Math.sign(keys[s]) * (of[s * 4 + 3] - of[t * 4 + 3]) || s - t);
      // In one plane the one drawn first stays on top, so there they keep the order they came in.
      for (let from = 0, i = 1; i <= n; i++) {
        if (i < n && keys[order[i]] === keys[order[i - 1]] && Math.abs(of[order[i] * 4 + 3] - of[order[i - 1] * 4 + 3]) <= ONE_PLANE) continue;
        if (i - from > 1) order.splice(from, i - from, ...order.slice(from, i).sort((s, t) => s - t));
        from = i;
      }
      const planes = of.slice();
      order.forEach((t, i) => {
        for (let k = 0; k < 3; k++) index.array[stretch.start + i * 3 + k] = corners[t * 3 + k];
        of.set(planes.subarray(t * 4, t * 4 + 4), i * 4);
      });
    }
    index.needsUpdate = true;
    this.known = this.version();
  }

  private version(): number {
    return (this.mesh.geometry.getAttribute('position') as THREE.BufferAttribute).version;
  }

  private reckon({ start, count }: Stretch, of: Float32Array): void {
    const { index } = this.mesh.geometry;
    const position = this.mesh.geometry.getAttribute('position');
    for (let t = 0; t < count / 3; t++) {
      const [i, j, k] = [index!.getX(start + t * 3), index!.getX(start + t * 3 + 1), index!.getX(start + t * 3 + 2)];
      // Always looks at the camera: no direction, and the camera on the near side of it.
      let away = -1;
      b.set(0, 0, 0);
      if (!this.living.some(l => [i, j, k].some(v => v >= l.start && v < l.start + l.count))) {
        a.fromBufferAttribute(position, i);
        b.fromBufferAttribute(position, j).sub(a).cross(c.fromBufferAttribute(position, k).sub(a));
        // One without an area is never in the picture.
        away = b.lengthSq() > 0 ? b.normalize().dot(a) : 1;
      }
      b.toArray(of, t * 4);
      of[t * 4 + 3] = away;
    }
  }

  /** What of stretch `which` this camera can see, as the geometry's draw range. */
  cut(which: number, camera: THREE.Camera): void {
    const { stretch, of } = this.planes[which];
    const { geometry, count } = this.mesh;
    let first = 0;
    let end = stretch.count / 3;
    if (this.around !== null && (camera as THREE.PerspectiveCamera).isPerspectiveCamera && this.isStill() && this.look(camera)) {
      const away = (t: number) => {
        const [x, y, z, d] = [of[t * 4], of[t * 4 + 1], of[t * 4 + 2], of[t * 4 + 3]];
        for (let i = 0; i < count * 3; i += 3) if (x * eyes[i] + y * eyes[i + 1] + z * eyes[i + 2] - d > -MARGIN) return false;
        return true;
      };
      while (first < end && away(first)) first++;
      while (end > first && away(end - 1)) end--;
    }
    geometry.setDrawRange(stretch.start + first * 3, (end - first) * 3);
  }

  /** False while the corners are written anew for every picture (a chair rolls): then all of it is drawn, until they rest. */
  private isStill(): boolean {
    const now = this.version();
    if (now === this.known || this.living.length > 0) return true;
    const rested = now === this.last;
    this.last = now;
    if (!rested) return false;
    for (const { stretch, of } of this.planes) this.reckon(stretch, of);
    this.known = now;
    return true;
  }

  /** Notes the camera in the frame of every instance; false when one is turned inside out. */
  private look(camera: THREE.Camera): boolean {
    const { instanceMatrix, matrixWorld, count } = this.mesh;
    if (eyes.length < count * 3) eyes = new Float64Array(count * 3);
    for (let i = 0; i < count; i++) {
      matrix.fromArray(instanceMatrix.array, i * 16).premultiply(matrixWorld);
      if (!(matrix.determinant() > 0)) return false;
      eye.setFromMatrixPosition(camera.matrixWorld).applyMatrix4(matrix.invert()).toArray(eyes, i * 3);
    }
    return true;
  }
}

const facings = new WeakMap<THREE.InstancedMesh, Facing>();

/** Has every picture of `mesh` cut by `facing` from now on (scene/farFurniture.ts chooses the stretch itself). */
export function faceBy(mesh: THREE.InstancedMesh, facing: Facing): void {
  facings.set(mesh, facing);
  facing.arrange();
}

/** After the instances of `mesh` were put somewhere: their triangles in order for how they are turned now. */
export function arrangeFacing(mesh: THREE.InstancedMesh): void {
  facings.get(mesh)?.arrange();
}

/** Lets `mesh`, whose geometry is its own, draw only what looks at the camera and throw the shadow of all of it; nothing changes where that would show. */
export function drawFacing(mesh: THREE.InstancedMesh): void {
  const { geometry } = mesh;
  if (geometry.groups.length > 0) return;
  if (!geometry.index) geometry.setIndex(Array.from({ length: geometry.getAttribute('position').count }, (_, i) => i));
  const seen = Math.min(geometry.index!.count, geometry.drawRange.count);
  const facing = new Facing(mesh, [{ start: 0, count: seen }]);
  mesh.onBeforeRender = (_renderer, _scene, camera) => facing.cut(0, camera);
  mesh.onBeforeShadow = () => geometry.setDrawRange(0, Infinity);
  mesh.onAfterShadow = () => geometry.setDrawRange(0, seen);
  faceBy(mesh, facing);
}
