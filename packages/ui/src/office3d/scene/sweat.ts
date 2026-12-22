// The drop of sweat of somebody whose work went wrong (block SW-F, design 3.1 P3): a small light blue drop at the
// temple that faces the camera, a child of the head bone so it follows every turn of the head. The same kind of
// material as everything worn (scene/dress.ts), so it brings no shader program of its own, and no shadow.
import * as THREE from 'three';

/** One run down the temple, then a short pause before the next drop. */
export const SWEAT_SECONDS = 2.6;
const RUN = 1.7;
/** Top of the run, relative to the head bone; beside the head, clear of hair and headphones. */
const AT = { x: 0.25, y: 0.2, z: 0.1 };
const FALL = 0.13;

let shape: { geometry: THREE.BufferGeometry; material: THREE.MeshStandardMaterial; users: number } | null = null;

function dropGeometry(): THREE.BufferGeometry {
  // A pointed top on a round belly.
  const outline = [[0, 0.075], [0.012, 0.045], [0.027, 0.012], [0.033, -0.012], [0.024, -0.035], [0, -0.045]].map(([x, y]) => new THREE.Vector2(x, y));
  const g = new THREE.LatheGeometry(outline.reverse(), 8);
  const at = g.getAttribute('position');
  const colors = new Float32Array(at.count * 3);
  const c = new THREE.Color();
  for (let i = 0; i < at.count; i++) {
    c.set('#38a8f0').lerp(new THREE.Color('#e3f6ff'), Math.min(1, Math.max(0, (at.getY(i) + 0.03) / 0.09))).toArray(colors, i * 3);
  }
  g.setAttribute('color', new THREE.BufferAttribute(colors, 3));
  return g;
}

/** Where the drop is `seconds` into its run: how far down, and how big (0: none now). */
export function sweatAt(seconds: number): { fall: number; size: number } {
  const t = ((seconds % SWEAT_SECONDS) + SWEAT_SECONDS) % SWEAT_SECONDS;
  if (t >= RUN) return { fall: 1, size: 0 };
  const k = t / RUN;
  return { fall: k * k, size: Math.min(1, k / 0.25, (1 - k) / 0.15) };
}

/** With reduced motion, or while the animations rest: a drop that stays where one sees it. */
export const STILL_SWEAT = { fall: 0.25, size: 1 } as const;

export interface SweatDrop {
  /** `seconds` null: still. `cameraX`: the camera's place in the person's own frame; the drop is on that side. */
  move(seconds: number | null, cameraX: number): void;
  remove(): void;
}

export function hangSweat(head: THREE.Object3D): SweatDrop {
  shape ??= { geometry: dropGeometry(), material: new THREE.MeshStandardMaterial({ vertexColors: true, flatShading: true, roughness: 0.62, metalness: 0 }), users: 0 };
  shape.users += 1;
  const mesh = new THREE.Mesh(shape.geometry, shape.material);
  mesh.name = 'ao-sweat';
  mesh.castShadow = false;
  mesh.receiveShadow = false;
  head.add(mesh);
  let side = 1;
  const move = (seconds: number | null, cameraX: number) => {
    const { fall, size } = seconds === null ? STILL_SWEAT : sweatAt(seconds);
    // Changes sides only when the camera has clearly gone round, so it never flickers from ear to ear.
    if (Math.abs(cameraX) > 0.6) side = Math.sign(cameraX);
    mesh.visible = size > 0;
    mesh.position.set(side * AT.x, AT.y - FALL * fall, AT.z);
    mesh.scale.setScalar(Math.max(size, 0.001));
  };
  move(null, 0);
  return {
    move,
    remove: () => {
      mesh.removeFromParent();
      if (!shape) return;
      shape.users -= 1;
      if (shape.users > 0) return;
      shape.geometry.dispose();
      shape.material.dispose();
      shape = null;
    },
  };
}
