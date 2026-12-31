// Runs React components of the 3D view in Node as the page does, effects, hooks and frames included, without a browser:
// React Three Fiber draws into nothing. Components (.tsx) and sources that name their neighbours without an ending load
// through the hooks below, which last until the test process ends.
import { readFileSync, realpathSync } from 'node:fs';
import { registerHooks } from 'node:module';
import { fileURLToPath, pathToFileURL } from 'node:url';
import type { ReactNode } from 'react';
import * as THREE from 'three';
import ts from 'typescript';

/** The build for bundlers: the other one brings a second copy of three. */
const FIBER = pathToFileURL(realpathSync(new URL('../../node_modules/@react-three/fiber/dist/react-three-fiber.esm.js', import.meta.url))).href;

registerHooks({
  resolve(specifier, context, next) {
    if (specifier === '@react-three/fiber') return { url: FIBER, format: 'module', shortCircuit: true };
    try {
      return next(specifier, context);
    } catch (first) {
      // packages/shared names its neighbours by what they are built to; a folder is its index.
      for (const other of [specifier + '.ts', specifier + '.tsx', specifier + '.js', specifier.replace(/\.js$/, '.ts'), specifier + '/index.ts']) {
        try {
          return next(other, context);
        } catch { /* the next name */ }
      }
      throw first;
    }
  },
  load(url, context, next) {
    if (!url.endsWith('.tsx')) return next(url, context);
    const file = fileURLToPath(url);
    const { outputText } = ts.transpileModule(readFileSync(file, 'utf8'), { fileName: file, compilerOptions: { jsx: ts.JsxEmit.ReactJSX, module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 } });
    return { format: 'module', source: outputText, shortCircuit: true };
  },
});

const fiber = await import('@react-three/fiber');
fiber.extend(THREE as unknown as Parameters<typeof fiber.extend>[0]);
Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

export interface MountedScene {
  render: (element: ReactNode) => Promise<void>;
  /** The frames of `seconds`, `dt` apart. */
  play: (seconds: number, dt?: number) => Promise<void>;
  /** Draws a frame of `dt` if somebody has asked for one (`invalidate`) since the last, as the page does while nothing moves. */
  drawIfAsked: (dt?: number) => Promise<boolean>;
  /** What the hand does on the picture: a `wheel`, `pointerdown`, `pointermove` or `pointerup` with these fields. */
  send: (type: string, event: object) => Promise<void>;
  /** The picture gets another size. */
  resize: (width: number, height: number) => Promise<void>;
  unmount: () => Promise<void>;
  scene: THREE.Scene;
}

export async function mountScene(element: ReactNode, view: { width: number; height: number; camera?: THREE.Camera; /** Draws with this instead of into nothing. */ gl?: (canvas: HTMLCanvasElement) => THREE.WebGLRenderer; /** Things in the scene hear the hand (onClick and the like), as on the page. */ hears?: boolean; /** As in the page: pictures only when the scene asks for one, on the frames of `requestAnimationFrame`, which is the test's to give. */ onDemand?: boolean } = { width: 800, height: 600 }): Promise<MountedScene> {
  const nothing = () => {};
  const page = { addEventListener: nothing, removeEventListener: nothing };
  const heard = new Map<string, Set<(event: object) => void>>();
  const canvas = { style: {}, addEventListener: (type: string, f: (event: object) => void) => { heard.set(type, (heard.get(type) ?? new Set()).add(f)); }, removeEventListener: (type: string, f: (event: object) => void) => { heard.get(type)?.delete(f); }, setPointerCapture: nothing, releasePointerCapture: nothing, getRootNode: () => page, ownerDocument: page, width: view.width, height: view.height, clientWidth: view.width, clientHeight: view.height };
  const gl = { domElement: canvas, render: nothing, setSize: nothing, setPixelRatio: nothing, dispose: nothing, forceContextLoss: nothing, renderLists: { dispose: nothing }, shadowMap: {}, xr: { addEventListener: nothing, removeEventListener: nothing }, info: { memory: {}, render: {} } };
  const root = fiber.createRoot(canvas as unknown as HTMLCanvasElement);
  root.configure({ gl: view.gl ? view.gl(canvas as unknown as HTMLCanvasElement) : gl as unknown as THREE.WebGLRenderer, frameloop: view.onDemand ? 'demand' : 'never', dpr: 1, shadows: view.gl ? 'soft' : false, size: { width: view.width, height: view.height, top: 0, left: 0 }, ...(view.hears ? { events: fiber.events } : {}), ...(view.camera ? { camera: view.camera as THREE.PerspectiveCamera } : {}) });
  let at = 0;
  let store!: ReturnType<typeof root.render>;
  const render = (e: ReactNode) => fiber.act(async () => { store = root.render(e); });
  // Asked for before the scene is there, as `invalidate` is read by whoever is in it.
  let asked = false;
  await render(null);
  if (!view.onDemand) store.setState({ invalidate: () => { asked = true; } });
  await render(element);
  if (view.hears) store.getState().events.connect?.(canvas as unknown as HTMLElement);
  return {
    render,
    drawIfAsked: async (dt = 0.05) => {
      if (!asked) return false;
      asked = false;
      await fiber.act(async () => { fiber.advance((at += dt), true); });
      return true;
    },
    play: async (seconds, dt = 0.05) => fiber.act(async () => {
      for (let t = 0; t < seconds - 1e-9; t += dt) fiber.advance((at += dt), true);
    }),
    send: (type, event) => fiber.act(async () => { for (const f of [...heard.get(type) ?? []]) f({ type, pointerId: 1, pointerType: 'mouse', button: 0, preventDefault: nothing, ...event }); }),
    resize: (width, height) => fiber.act(async () => { store.getState().setSize(width, height, undefined, 0, 0); }),
    unmount: () => fiber.act(async () => { root.unmount(); }),
    scene: store.getState().scene,
  };
}
