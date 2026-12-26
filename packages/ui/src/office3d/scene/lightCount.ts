// The shadow pass comes first in a frame, and three.js counts the lights only after it, with the counts being part of
// what tells two shader programs apart. So the first shadow pass was compiled for no lights at all and the second one
// again for the real ones: the same program twice, the first never used after that frame and never let go.
import * as THREE from 'three';

/** Counts the lights of the scene as a frame would, so the next shadow pass finds them. Compiles and draws nothing. */
export function countLights(gl: Pick<THREE.WebGLRenderer, 'compile'>, scene: THREE.Scene, camera: THREE.Camera): void {
  gl.compile(new THREE.Object3D(), camera, scene);
}
