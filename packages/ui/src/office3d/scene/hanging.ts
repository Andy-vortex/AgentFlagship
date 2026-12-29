// Small things that hang on people's bones and look alike (block SW-F: drops of sweat, folders): however many there are
// in a scene, they are one draw call. A thing on a bone would be a draw call each; here every one is an instance whose
// matrix is worked out from its bone just before the picture is drawn, so it follows the bone exactly as a child would.
// Of the furniture's kind of material and drawn as instances like it (scene/materials.ts), so no shader program is added;
// that one is not flat shaded, so the corners are pulled apart and every triangle has its own normal: the same look.
// Covered by test/office3d/hanging.test.ts and, on real people, test/office3d/sceneWiring.test.ts.
import * as THREE from 'three';
import { litMaterial } from './materials.ts';

export interface HangingKind {
  name: string;
  /** At most this many are drawn at once in a scene. */
  capacity: number;
  /** Position and vertex colours; a new one each time, freed here. */
  geometry(): THREE.BufferGeometry;
}

/** One thing on one bone. */
export interface Hanging {
  /** Its place in the bone's own frame. */
  readonly matrix: THREE.Matrix4;
  /** False: not drawn now. */
  shown: boolean;
  remove(): void;
}

/** Leaves out triangles without area: a turned shape has a ring of them at each of its two ends, and they show nothing. */
function withArea(source: THREE.BufferGeometry): THREE.BufferGeometry {
  const at = source.getAttribute('position');
  const all = source.index ? Array.from(source.index.array) : Array.from({ length: at.count }, (_, i) => i);
  const [a, b, c] = [new THREE.Vector3(), new THREE.Vector3(), new THREE.Vector3()];
  const kept: number[] = [];
  for (let i = 0; i < all.length; i += 3) {
    [a, b, c].forEach((v, k) => v.fromBufferAttribute(at, all[i + k]));
    if (b.sub(a).cross(c.sub(a)).lengthSq() > 1e-16) kept.push(all[i], all[i + 1], all[i + 2]);
  }
  return source.setIndex(kept);
}

/** Every corner its own, each triangle with the normal of its face: looks as `flatShading` does. */
function faceted(source: THREE.BufferGeometry): THREE.BufferGeometry {
  const g = withArea(source).toNonIndexed();
  source.dispose();
  g.deleteAttribute('uv');
  g.computeVertexNormals();
  return g;
}

class HangingBatch extends THREE.InstancedMesh<THREE.BufferGeometry, THREE.MeshStandardMaterial> {
  readonly items: Array<Hanging & { bone: THREE.Object3D }> = [];
  /** How many of them the last picture really had: none when all of them were out of view. */
  drawn = 0;
  private readonly at = new THREE.Matrix4();

  constructor(kind: HangingKind) {
    super(faceted(kind.geometry()), litMaterial({ roughness: 0.62 }), kind.capacity);
    this.name = kind.name;
    this.castShadow = false;
    this.receiveShadow = false;
    this.matrixAutoUpdate = false;
    this.count = 0;
    this.visible = false;
    this.onBeforeRender = () => { this.drawn = this.count; };
  }

  /** The renderer calls this once before every picture, after everybody has moved. */
  override updateMatrixWorld(force?: boolean): void {
    super.updateMatrixWorld(force);
    this.drawn = 0;
    const capacity = this.instanceMatrix.count;
    let n = 0;
    for (const item of this.items) {
      if (!item.shown || n === capacity) continue;
      item.bone.updateWorldMatrix(true, false);
      this.setMatrixAt(n++, this.at.multiplyMatrices(item.bone.matrixWorld, item.matrix));
    }
    this.count = n;
    this.visible = n > 0;
    if (n === 0) return;
    this.instanceMatrix.needsUpdate = true;
    this.computeBoundingSphere();
  }
}

const batches = new WeakMap<THREE.Object3D, Map<string, HangingBatch>>();

/** How many things of a kind hang in `scene`, and how many of them the last picture had (benchmark mode, scene/OfficeCanvas.tsx). */
export function hangingIn(scene: THREE.Object3D, name: string): { count: number; drawn: number } {
  const batch = batches.get(scene)?.get(name);
  return { count: batch?.count ?? 0, drawn: batch?.drawn ?? 0 };
}

/** Hangs one more of `kind` on `bone`, somewhere in `scene`. The first one makes the batch, the last one frees it. */
export function hang(scene: THREE.Object3D, kind: HangingKind, bone: THREE.Object3D): Hanging {
  const kinds = batches.get(scene) ?? new Map<string, HangingBatch>();
  batches.set(scene, kinds);
  let batch = kinds.get(kind.name);
  if (!batch) {
    batch = new HangingBatch(kind);
    kinds.set(kind.name, batch);
    scene.add(batch);
  }
  const own = batch;
  const item = {
    bone,
    matrix: new THREE.Matrix4(),
    shown: true,
    remove: () => {
      const i = own.items.indexOf(item);
      if (i < 0) return;
      own.items.splice(i, 1);
      if (own.items.length > 0) return;
      kinds.delete(kind.name);
      own.removeFromParent();
      own.geometry.dispose();
      own.material.dispose();
      own.dispose();
    },
  };
  own.items.push(item);
  return item;
}
