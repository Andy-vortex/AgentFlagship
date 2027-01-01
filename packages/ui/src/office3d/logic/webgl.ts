// Whether this computer can draw the 3D office at all.

/**
 * Asks a canvas of its own and gives its context back at once. A page may have 16 of them and this is asked often (React asks
 * again each time a view that is not mounted yet waits for its models), so left to the garbage collector they pile up and the
 * browser takes the oldest one away, whoever it belongs to.
 */
export function webglAvailable(): boolean {
  try {
    const c = document.createElement('canvas');
    const gl = (c.getContext('webgl2') ?? c.getContext('webgl')) as WebGLRenderingContext | null;
    gl?.getExtension('WEBGL_lose_context')?.loseContext();
    return gl !== null;
  } catch {
    return false;
  }
}
