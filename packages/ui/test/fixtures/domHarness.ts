// Shared Vite SSR loader and miniPage DOM harness for UI tests.
import { join } from 'node:path';
import { after } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { PageElement, openMiniPage, settle } from './miniPage.ts';

export const UI_ROOT = fileURLToPath(new URL('../../', import.meta.url));

class NoopObserver {
  observe() {}
  unobserve() {}
  disconnect() {}
}

export interface StorageStub {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
  clear(): void;
}

export function createMemoryStorage(): StorageStub & { data: Map<string, string> } {
  const data = new Map<string, string>();
  return {
    data,
    getItem(k: string) { return data.has(k) ? data.get(k)! : null; },
    setItem(k: string, v: string) { data.set(k, String(v)); },
    removeItem(k: string) { data.delete(k); },
    clear() { data.clear(); },
  };
}

export function stubLocalStorage(
  storage: StorageStub = { getItem: () => null, setItem() {}, removeItem() {}, clear() {} },
): StorageStub {
  Object.defineProperty(globalThis, 'localStorage', { configurable: true, writable: true, value: storage });
  return storage;
}

export interface UiViteOptions {
  autoClose?: boolean;
  ws?: boolean;
  plugins?: unknown[];
  noTerminal?: boolean;
}

const NO_TERMINAL_PLUGIN = {
  name: 'no-terminal',
  enforce: 'pre',
  resolveId: (id: string) => (id.startsWith('@xterm/') ? '\0no-terminal' : undefined),
  load: (id: string) => (id === '\0no-terminal'
    ? 'const none = () => new Proxy(() => none(), { get: (_, key) => (key === Symbol.toPrimitive ? () => 0 : none()) }); export class Terminal { constructor() { return none(); } } export class FitAddon { constructor() { return none(); } }'
    : undefined),
};

export async function createUiVite(options: UiViteOptions = {}) {
  const { createServer } = await import(pathToFileURL(join(UI_ROOT, 'node_modules/vite/dist/node/index.js')).href);
  const plugins = [
    ...(options.noTerminal ? [NO_TERMINAL_PLUGIN] : []),
    ...(options.plugins ?? []),
  ];
  const vite = await createServer({
    root: UI_ROOT,
    configFile: false,
    logLevel: 'error',
    esbuild: { jsx: 'automatic' },
    server: {
      middlewareMode: true,
      hmr: false,
      watch: null,
      ...(options.ws === undefined ? {} : { ws: options.ws }),
    },
    optimizeDeps: { noDiscovery: true, include: [] },
    ...(options.noTerminal ? { ssr: { noExternal: [/^@xterm\//] } } : {}),
    ...(plugins.length > 0 ? { plugins } : {}),
  });
  if (options.autoClose !== false) after(() => vite.close());
  const load = <T = Record<string, any>>(specifier: string) => vite.ssrLoadModule(specifier) as Promise<T>;
  return { vite, root: UI_ROOT, load };
}

export interface DomGlobalsOptions {
  mutationObserver?: boolean;
  resizeObserver?: boolean;
  parentElement?: boolean;
  cssEscape?: boolean;
}

export function installDomGlobals(options: DomGlobalsOptions = {}) {
  if (options.mutationObserver !== false) Object.assign(globalThis, { MutationObserver: NoopObserver });
  if (options.resizeObserver) Object.assign(globalThis, { ResizeObserver: NoopObserver });
  if (options.parentElement !== false) {
    Object.defineProperty(Element.prototype, 'parentElement', {
      configurable: true,
      get(this: Element) { return this.parentNode instanceof Element ? this.parentNode : null; },
    });
  }
  if (options.cssEscape) Object.assign(globalThis, { CSS: { escape: (s: string) => s } });
}

export interface DomHarnessOptions extends UiViteOptions, DomGlobalsOptions {
  localStorage?: boolean;
  withStore?: boolean;
  autoCleanup?: boolean;
  settleFn?: () => Promise<void>;
  mountRoot?: boolean;
}

/**
 * Full Vite + miniPage + React root harness.
 * Loads `useOfficeStore` before `openMiniPage()` when `withStore` is true so theme side effects see no document yet.
 */
export async function createDomHarness(options: DomHarnessOptions = {}) {
  if (options.localStorage !== false) stubLocalStorage();
  const { vite, root, load } = await createUiVite({ autoClose: false, ws: options.ws, plugins: options.plugins });
  const storeMod = options.withStore ? await load('/src/store/useOfficeStore.ts') : null;
  const { window, document } = openMiniPage();
  installDomGlobals(options);
  let container: PageElement | null = null;
  let app: { render(node: unknown): void; unmount(): void } | null = null;
  if (options.mountRoot !== false) {
    const { createRoot } = await import('react-dom/client');
    container = document.createElement('div');
    document.body.appendChild(container);
    app = createRoot(container as unknown as Element);
  }
  if (options.autoCleanup !== false) {
    after(async () => {
      if (app) {
        app.unmount();
        await (options.settleFn ?? settle)();
      }
      await vite.close();
    });
  }
  return {
    vite,
    root,
    load,
    window,
    document,
    container: container!,
    app: app!,
    useOfficeStore: storeMod?.useOfficeStore,
  };
}

export interface PressGuardOptions {
  selector?: string;
  initialClock?: number;
  width?: number;
  height?: number;
  stepY?: number;
}

/** Virtual rAF clock + hit-testing for `data-agrees-to` buttons (`local-folder-panel`, `failure-notices`, etc.). */
export function installPressGuard(
  document: ReturnType<typeof openMiniPage>['document'],
  options: PressGuardOptions = {},
) {
  const selector = options.selector ?? 'button[data-agrees-to]';
  const width = options.width ?? 100;
  const height = options.height ?? 24;
  const stepY = options.stepY ?? 30;
  let pressClock = options.initialClock ?? 1000;
  const rafs: (() => void)[] = [];
  performance.now = () => pressClock;
  Object.assign(globalThis, { requestAnimationFrame: (run: () => void) => rafs.push(run), cancelAnimationFrame() {} });
  PageElement.prototype.getBoundingClientRect = function (this: PageElement) {
    const agreed = document.documentElement.querySelectorAll(selector);
    const idx = agreed.indexOf(this);
    const top = idx >= 0 ? idx * stepY : 0;
    return { x: 0, y: top, top, left: 0, right: width, bottom: top + height, width, height };
  };
  Object.assign(document, {
    elementFromPoint: (x: number, y: number) => {
      const agreed = document.documentElement.querySelectorAll(selector);
      for (const el of agreed) {
        if (el.hasAttribute('disabled')) continue;
        const b = el.getBoundingClientRect();
        if (x >= b.left && x <= b.right && y >= b.top && y <= b.bottom) return el;
      }
      return document.body;
    },
    hasFocus: () => true,
    visibilityState: 'visible',
  });
  async function advanceGuard(ms = 600) {
    pressClock += 16; for (const run of rafs.splice(0)) run();
    pressClock += 16; for (const run of rafs.splice(0)) run();
    pressClock += ms; for (const run of rafs.splice(0)) run();
    await settle();
  }
  return {
    advanceGuard,
    getClock: () => pressClock,
    setClock: (ms: number) => { pressClock = ms; },
    rafs,
  };
}

export interface Office3dPageEnvOptions {
  getWidth?: () => number;
  onScrollIntoView?: (el: PageElement) => void;
  toggleAttribute?: boolean;
  extraWindow?: Record<string, unknown>;
}

/** Shared miniPage + DOM extensions used by Office3DView tests (`arrangePanel`, `placePreview`, `viewWiring`, `cameraRoom`). */
export function installOffice3dPageEnv(options: Office3dPageEnvOptions = {}) {
  const { window, document } = openMiniPage();
  const getWidth = options.getWidth ?? (() => 1440);
  const dashed = (name: string | symbol) => 'data-' + String(name).replace(/[A-Z]/g, c => '-' + c.toLowerCase());
  Object.defineProperties(PageElement.prototype, {
    clientWidth: { configurable: true, get: () => getWidth() },
    options: { configurable: true, get(this: PageElement) { return this.querySelectorAll('option'); } },
    classList: { configurable: true, value: { add() {}, remove() {}, toggle() {} } },
    dataset: {
      configurable: true,
      get(this: PageElement) {
        return new Proxy({}, {
          get: (_, name) => this.getAttribute(dashed(name)) ?? undefined,
          set: (_, name, value) => { this.setAttribute(dashed(name), value); return true; },
        });
      },
    },
  });
  Object.assign(document, {
    hasFocus: () => true,
    querySelectorAll: (s: string) => document.documentElement.querySelectorAll(s),
  });
  const protoPatch: Record<string, unknown> = {
    scrollIntoView(this: PageElement) { options.onScrollIntoView?.(this); },
    scrollBy() {},
    getContext: (kind: string) => (kind === '2d' ? null : { getExtension: () => null }),
  };
  if (options.toggleAttribute) {
    protoPatch.toggleAttribute = function (this: PageElement, name: string, on: boolean) {
      if (on) this.setAttribute(name, '');
      else this.removeAttribute(name);
    };
  }
  Object.assign(PageElement.prototype, protoPatch);
  const observers = { ResizeObserver: NoopObserver, MutationObserver: NoopObserver };
  Object.assign(window, observers, {
    location: { origin: 'http://localhost', search: '' },
    navigator,
    setTimeout,
    clearTimeout,
    setInterval,
    clearInterval,
    __AO_OFFICE3D_TEAM__: 8,
    ...(options.extraWindow ?? {}),
  });
  Object.assign(globalThis, observers);
  return { window, document };
}
