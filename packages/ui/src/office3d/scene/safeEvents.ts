import { createPointerEvents, type EventManager } from '@react-three/fiber';

type PointerEventsStore = Parameters<typeof createPointerEvents>[0];

type ConnectableTarget = {
  isConnected?: boolean;
  addEventListener: HTMLElement['addEventListener'];
  removeEventListener: HTMLElement['removeEventListener'];
};

/**
 * Wraps an R3F EventManager so that a late `connect(target)` after `<Canvas>` has already unmounted
 * (when R3F's `CanvasImpl` passes `divRef.current === null`, or `Provider` falls back to a detached
 * `canvas` element, inside its async concurrent commit) disconnects instead of throwing
 * `TypeError: Cannot read properties of null (reading 'addEventListener')` or leaking listeners on a
 * detached node.
 */
export function guardPointerEvents<T extends ConnectableTarget>(
  manager: EventManager<T>,
): EventManager<T> {
  const rawConnect = manager.connect;
  return {
    ...manager,
    connect: (target: T) => {
      const candidate = target as T | null | undefined;
      if (!candidate || candidate.isConnected === false) {
        manager.disconnect?.();
        return;
      }
      rawConnect?.(candidate);
    },
  };
}

/** Drop-in `events` factory for `<Canvas events={createSafePointerEvents} />`. */
export function createSafePointerEvents(store: PointerEventsStore): EventManager<HTMLElement> {
  return guardPointerEvents(createPointerEvents(store));
}

export interface OfficeCanvasElement {
  isConnected?: boolean;
  setAttribute(name: string, value: string): void;
  addEventListener(type: string, listener: (e: Event) => void): void;
  removeEventListener(type: string, listener: (e: Event) => void): void;
}

export interface OfficeCanvasRenderer {
  domElement?: OfficeCanvasElement | null;
  setClearColor(color: number, alpha?: number): void;
  toneMapping: number;
  toneMappingExposure: number;
}

export interface OfficeCanvasCreatedOptions<G extends OfficeCanvasRenderer = OfficeCanvasRenderer> {
  gl: G;
  events: { disconnect?: () => void };
  toneMapping: number;
  exposure: number;
  isSoftwareRenderer: (gl: G) => boolean;
  onContextLost: () => void;
  onRenderer: (info: { software: boolean }) => void;
}

/**
 * Configures the WebGL renderer and canvas inside `<Canvas onCreated>`.
 * If the canvas is already detached when the async commit runs, disconnects R3F events and skips
 * attaching `webglcontextlost` or notifying `onRenderer`. Returns a cleanup function that removes
 * the `webglcontextlost` listener on unmount.
 */
export function setupOfficeCanvas<G extends OfficeCanvasRenderer>(
  options: OfficeCanvasCreatedOptions<G>,
): () => void {
  const { gl, events, toneMapping, exposure, isSoftwareRenderer, onContextLost, onRenderer } = options;
  const canvas = gl.domElement;
  if (!canvas?.isConnected) {
    events.disconnect?.();
    return () => {};
  }
  gl.setClearColor(0x000000, 0);
  gl.toneMapping = toneMapping;
  gl.toneMappingExposure = exposure;
  canvas.setAttribute('role', 'presentation');
  canvas.setAttribute('aria-hidden', 'true');
  const handleContextLost = (e: Event) => {
    e.preventDefault();
    onContextLost();
  };
  canvas.addEventListener('webglcontextlost', handleContextLost);
  onRenderer({ software: isSoftwareRenderer(gl) });
  return () => {
    canvas.removeEventListener('webglcontextlost', handleContextLost);
  };
}
