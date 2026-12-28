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

/** Looked at again and again for so long: up to here it matters how long it took exactly (logic/framePace.ts). */
const CLOSELY_MS = 20;
/** Then only this often; the browser makes it a few milliseconds. */
export const LOOK_MS = 1;
/** Not waited for any longer: many times what is too dear, and a browser may never say that it is done. */
export const MOST_MS = 250;

/**
 * Says how long the picture that was just drawn took, in milliseconds from `start` until it was seen to be done. That is
 * never too little. Without a graphics card the browser may put the page together first and let nobody look before the
 * picture is done: then all of it was the price, not only the script. A browser that cannot tell gets the dearest there
 * is. It looks by messages, not timers, which come late on a battery. One picture at a time: false, and nothing is said,
 * while the one before is still being drawn.
 */
export class PictureClock {
  private waiting = false;
  private stopped = false;

  time(gl: THREE.WebGLRenderer, start: number, done: (ms: number) => void): boolean {
    if (this.stopped || this.waiting) return false;
    const ctx = gl.getContext() as WebGL2RenderingContext;
    const fence = typeof ctx.fenceSync === 'function' ? ctx.fenceSync(ctx.SYNC_GPU_COMMANDS_COMPLETE, 0) : null;
    if (!fence) {
      // A lost context has no picture to judge.
      if (!ctx.isContextLost()) done(MOST_MS);
      return true;
    }
    ctx.flush();
    this.waiting = true;
    const { port1, port2 } = new MessageChannel();
    const look = () => {
      const gone = ctx.isContextLost();
      const drawn = gone || ctx.getSyncParameter(fence, ctx.SYNC_STATUS) === ctx.SIGNALED;
      const ms = Math.min(MOST_MS, performance.now() - start);
      if (!this.stopped && !drawn && ms < MOST_MS) {
        if (ms < CLOSELY_MS) port2.postMessage(null);
        else setTimeout(look, LOOK_MS);
        return;
      }
      this.waiting = false;
      port1.close();
      if (gone) return;
      ctx.deleteSync(fence);
      if (!this.stopped) done(ms);
    };
    port1.onmessage = look;
    port2.postMessage(null);
    return true;
  }

  /** The view is closed: nobody waits for its last picture. */
  stop(): void {
    this.stopped = true;
  }
}
