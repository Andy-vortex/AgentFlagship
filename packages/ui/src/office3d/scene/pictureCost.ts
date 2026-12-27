// What a picture takes: its draw calls, and the time until the graphics side is done with it. The time between two frames
// says nothing about that when pictures come seldom: a renderer in software can keep five cores busy and still be in time.
import type * as THREE from 'three';

export interface ShadowPass { calls: number; triangles: number }
const passes = new WeakMap<THREE.WebGLRenderer, ShadowPass>();

/** What the shadow pass of the last picture drew: three sets its counts back after it. Kept for as long as the renderer is. */
export function shadowPassOf(gl: THREE.WebGLRenderer): ShadowPass {
  const known = passes.get(gl);
  if (known) return known;
  const pass: ShadowPass = { calls: 0, triangles: 0 };
  passes.set(gl, pass);
  const map = gl.shadowMap;
  const original = map.render;
  map.render = function (this: THREE.WebGLShadowMap, ...args: Parameters<THREE.WebGLShadowMap['render']>) {
    const { calls, triangles } = gl.info.render;
    original.apply(this, args);
    pass.calls = gl.info.render.calls - calls;
    pass.triangles = gl.info.render.triangles - triangles;
  };
  return pass;
}

/** Looked at again this soon; the browser makes it a few milliseconds. */
export const LOOK_MS = 1;
/** Not waited for any longer: many times what is too dear (logic/framePace.ts), and a browser may never say that it is done. */
export const MOST_MS = 250;

/**
 * Says when the picture that was just drawn is done, in milliseconds since `start`. It is the last time it was seen not to be
 * done yet, so a late timer never makes a machine look slower than it is. One picture at a time: false, and nothing is
 * said, while the one before is still being drawn or the browser cannot tell.
 */
export class PictureClock {
  private waiting = false;
  private stopped = false;

  time(gl: THREE.WebGLRenderer, start: number, done: (ms: number) => void): boolean {
    const ctx = gl.getContext() as WebGL2RenderingContext;
    if (this.stopped || this.waiting || typeof ctx.fenceSync !== 'function') return false;
    const fence = ctx.fenceSync(ctx.SYNC_GPU_COMMANDS_COMPLETE, 0);
    if (!fence) return false;
    ctx.flush();
    this.waiting = true;
    let busyFor = performance.now() - start;
    const look = () => {
      // Its context is gone, and with it the picture.
      const gone = ctx.isContextLost();
      const drawn = gone || ctx.getSyncParameter(fence, ctx.SYNC_STATUS) === ctx.SIGNALED;
      if (!drawn) busyFor = Math.min(MOST_MS, performance.now() - start);
      if (!this.stopped && !drawn && busyFor < MOST_MS) {
        setTimeout(look, LOOK_MS);
        return;
      }
      this.waiting = false;
      if (gone) return;
      ctx.deleteSync(fence);
      if (!this.stopped) done(busyFor);
    };
    setTimeout(look, LOOK_MS);
    return true;
  }

  /** The view is closed: nobody waits for its last picture. */
  stop(): void {
    this.stopped = true;
  }
}
