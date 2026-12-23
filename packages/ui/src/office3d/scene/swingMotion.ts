// The swing of the terrace garden moves with whoever sits on it: its bench (scene/Facilities.tsx) and the people turn
// about the same beam (scene/SwingRide.tsx). No React; test/office3d/swingMotion.test.ts.
import * as THREE from 'three';

/** How far it goes to each side (radians), how long there and back takes, and how long it needs to get going or to stop (seconds). */
export const SWING_ANGLE = 0.17;
export const SWING_PERIOD = 2.6;
export const SWING_EASE = 1.6;

export class SwingMotion {
  private seconds = 0;
  private amount = 0;

  /** One frame on: `on` while somebody sits there and animations run. `still` (reduced motion) hangs straight down at once. */
  step(on: boolean, still: boolean, dt: number): void {
    if (still) this.amount = 0;
    else this.amount = Math.min(1, Math.max(0, this.amount + (on ? dt : -dt) / SWING_EASE));
    // Always from the middle, so it never jumps when it begins.
    this.seconds = this.amount === 0 ? 0 : this.seconds + dt;
  }

  /** Getting going or coming to rest: frames are needed whatever else happens. */
  get easing(): boolean {
    return this.amount > 0 && this.amount < 1;
  }

  get angle(): number {
    const ease = this.amount * this.amount * (3 - 2 * this.amount);
    return SWING_ANGLE * ease * Math.sin((this.seconds * 2 * Math.PI) / SWING_PERIOD) || 0;
  }
}

/** Where the bench is: turned about the beam, which runs along x. */
export function swungBench(beam: { x: number; y: number; z: number }, angle: number): THREE.Matrix4 {
  return new THREE.Matrix4().makeRotationX(angle).setPosition(beam.x, beam.y, beam.z);
}

/** Turns `body` about the beam; its parent stands at `at` and looks to the front (along +z). */
export function swingBody(body: THREE.Object3D, at: { y: number; z: number }, beam: { y: number; z: number }, angle: number): void {
  const [y, z] = [at.y - beam.y, at.z - beam.z];
  body.rotation.x = angle;
  body.position.set(0, y * Math.cos(angle) - z * Math.sin(angle) - y, y * Math.sin(angle) + z * Math.cos(angle) - z);
}
