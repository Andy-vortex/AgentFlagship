// Two of the characters look less friendly than the rest as they come (block SW-C): the corners of the alien's mouth
// point down, and the eyes of male-f are cut off aslant like an angry brow. The files stay as Kenney made them
// (public/models/ASSETS.json has their checksums); the few corners are moved when a model is loaded (scene/modelCache.ts),
// before anything is copied from it. No triangle more or less. test/office3d/friendlyFaces.test.ts.
import * as THREE from 'three';

/** In front of the face, where eyes and mouth are (bind pose, feet at 0). */
const FRONT = 0.12;
/** The alien's mouth: an arch between these heights. */
const ARCH = { half: 0.047, low: 0.4, high: 0.437 };
/** The right eye of male-f, corner by corner around it, and the even hexagon it becomes; the left one mirrored. */
const SLANTED: ReadonlyArray<readonly [number, number]> = [[0.072, 0.452], [0.093, 0.459], [0.1, 0.48], [0.093, 0.501], [0.044, 0.48], [0.051, 0.459]];
const EYE = { x: 0.072, y: 0.479, r: 0.028 };

function headOf(scene: THREE.Object3D): THREE.BufferGeometry | null {
  const mesh = scene.getObjectByName('head-mesh') as THREE.Mesh | undefined;
  return mesh?.isMesh ? mesh.geometry : null;
}

/** Turns the arch upside down; its triangles turn too, so that they still face forward. */
function smile(head: THREE.BufferGeometry): void {
  const at = head.getAttribute('position');
  const index = head.index;
  if (!index) return;
  const mouth = new Set<number>();
  for (let i = 0; i < at.count; i++) {
    const y = at.getY(i);
    if (at.getZ(i) > FRONT && Math.abs(at.getX(i)) < ARCH.half && y > ARCH.low && y < ARCH.high) mouth.add(i);
  }
  for (const i of mouth) at.setY(i, ARCH.low + ARCH.high - at.getY(i));
  for (let t = 0; t < index.count; t += 3) {
    const [b, c] = [index.getX(t + 1), index.getX(t + 2)];
    if (!mouth.has(index.getX(t)) || !mouth.has(b) || !mouth.has(c)) continue;
    index.setX(t + 1, c);
    index.setX(t + 2, b);
  }
}

function openEyes(head: THREE.BufferGeometry): void {
  const at = head.getAttribute('position');
  for (let i = 0; i < at.count; i++) {
    if (at.getZ(i) < FRONT) continue;
    const corner = SLANTED.findIndex(([x, y]) => Math.hypot(Math.abs(at.getX(i)) - x, at.getY(i) - y) < 0.0015);
    if (corner < 0) continue;
    const angle = -Math.PI / 2 + (corner * Math.PI) / 3;
    at.setXY(i, Math.sign(at.getX(i)) * (EYE.x + EYE.r * Math.cos(angle)), EYE.y + EYE.r * Math.sin(angle));
  }
}

/** Once per loaded file; every other model is left alone. */
export function friendlyFace(path: string, scene: THREE.Object3D): void {
  const change = path.endsWith('character-alien.glb') ? smile : path.endsWith('character-male-f.glb') ? openEyes : null;
  const head = change && headOf(scene);
  if (change && head) change(head);
}
