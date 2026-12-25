// A WebGL context without a graphics card, for tests that let the real three.js renderer draw. The same one stands in
// lightCount.test.ts, which another branch brings word for word; it can use this one once both are in.

/** Answers what the renderer asks and keeps the sources of every program that is made. */
export function notingContext() {
  const programs: string[][] = [];
  const answers: Record<string, (...a: never[]) => unknown> = {
    getContextAttributes: () => ({ alpha: true, antialias: true, depth: true, stencil: false }),
    getExtension: () => ({}),
    getSupportedExtensions: () => [],
    getShaderPrecisionFormat: () => ({ precision: 23, rangeMin: 127, rangeMax: 127 }),
    getParameter: (name: unknown) => name === 'VERSION' ? 'WebGL 2.0' : name === 'SHADING_LANGUAGE_VERSION' ? 'WebGL GLSL ES 3.00'
      : name === 'SCISSOR_BOX' || name === 'VIEWPORT' ? [0, 0, 64, 64] : 4096,
    createShader: () => ({ source: '' }),
    shaderSource: (shader: { source: string }, source: string) => { shader.source = source; },
    createProgram: () => { const p: string[] = []; programs.push(p); return p; },
    attachShader: (p: string[], shader: { source: string }) => { p.push(shader.source); },
    getProgramParameter: (_: unknown, name: unknown) => name === 'ACTIVE_UNIFORMS' || name === 'ACTIVE_ATTRIBUTES' ? 0 : true,
    getProgramInfoLog: () => '',
    getShaderInfoLog: () => '',
    checkFramebufferStatus: () => 'FRAMEBUFFER_COMPLETE',
    isContextLost: () => false,
    getError: () => 0,
  };
  const context = new Proxy({}, {
    get: (_, key) => typeof key !== 'string' ? undefined : answers[key] ?? (/^[A-Z0-9_]+$/.test(key) ? key : () => ({})),
    has: () => true,
  });
  return { context: context as WebGL2RenderingContext, programs };
}
