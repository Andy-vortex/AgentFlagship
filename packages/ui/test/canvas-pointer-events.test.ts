// WERR: R3F v8 <Canvas> passes divRef.current to state.events.connect(...) inside Provider's async
// layout effect. If <Canvas> unmounts before that commit finishes, divRef.current is null and R3F's
// default createPointerEvents(store).connect(null) throws:
//   TypeError: Cannot read properties of null (reading 'addEventListener')
// OfficeCanvas must supply a lifecycle-safe pointer events factory and guard its own onCreated hook.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { createPointerEvents } from '@react-three/fiber';
import { create } from 'zustand';
import { createSafePointerEvents, setupOfficeCanvas, type OfficeCanvasElement, type OfficeCanvasRenderer } from '../src/office3d/scene/safeEvents.ts';

type PointerEventsStore = Parameters<typeof createPointerEvents>[0];

function makeMinimalStore(): PointerEventsStore {
  const raw = create(() => ({
    events: {
      connected: undefined,
      handlers: undefined,
      connect: undefined,
      disconnect: undefined,
    },
    internal: {
      interaction: [],
      hovered: new Map(),
      initialClick: [0, 0],
      initialHits: [],
      capturedMap: new Map(),
      lastEvent: { current: null },
    },
    size: { width: 800, height: 600, top: 0, left: 0 },
    pointer: { set() {} },
    raycaster: { setFromCamera() {} },
    camera: {},
    set: (fn: unknown) => raw.setState(fn as never),
    get: () => raw.getState(),
  }));
  return raw as unknown as PointerEventsStore;
}

class FakeElement {
  isConnected: boolean;
  added: string[] = [];
  removed: string[] = [];
  constructor(isConnected: boolean) {
    this.isConnected = isConnected;
  }
  addEventListener(type: string) {
    this.added.push(type);
  }
  removeEventListener(type: string) {
    this.removed.push(type);
  }
}

test('R3F default createPointerEvents throws on null target, while createSafePointerEvents guards null and detached targets', () => {
  // Confirm upstream R3F default reproduces the exact TypeError on null target (unmounted divRef.current).
  const rawStore = makeMinimalStore();
  const rawEvents = createPointerEvents(rawStore);
  rawStore.setState({ events: rawEvents });
  assert.throws(
    () => rawEvents.connect?.(null as unknown as HTMLElement),
    /Cannot read properties of null \(reading 'addEventListener'\)/,
  );

  // Guarded factory: null, undefined, and detached targets must not throw and must not attach listeners.
  const store = makeMinimalStore();
  const safe = createSafePointerEvents(store);
  store.setState({ events: safe });

  assert.doesNotThrow(() => safe.connect?.(null as unknown as HTMLElement));
  assert.doesNotThrow(() => safe.connect?.(undefined as unknown as HTMLElement));
  assert.equal(store.getState().events.connected, undefined);

  const detached = new FakeElement(false);
  assert.doesNotThrow(() => safe.connect?.(detached as unknown as HTMLElement));
  assert.deepEqual(detached.added, []);
  assert.equal(store.getState().events.connected, undefined);

  // Connected target: attaches all R3F DOM listeners; a subsequent connect(null) disconnects cleanly.
  const prevHtmlElement = globalThis.HTMLElement;
  (globalThis as unknown as { HTMLElement: typeof FakeElement }).HTMLElement = FakeElement;
  try {
    const live = new FakeElement(true);
    safe.connect?.(live as unknown as HTMLElement);
    assert.equal(store.getState().events.connected, live);
    assert.ok(live.added.includes('pointerdown'));
    assert.ok(live.added.includes('pointermove'));
    assert.ok(live.added.includes('wheel'));
    assert.ok(live.added.includes('click'));
    const count = live.added.length;

    safe.connect?.(null as unknown as HTMLElement);
    assert.equal(store.getState().events.connected, undefined);
    assert.equal(live.removed.length, count);
  } finally {
    (globalThis as unknown as { HTMLElement: typeof prevHtmlElement }).HTMLElement = prevHtmlElement;
  }
});

class FakeCanvas implements OfficeCanvasElement {
  isConnected: boolean;
  attrs = new Map<string, string>();
  listeners = new Map<string, Set<(e: Event) => void>>();
  constructor(isConnected: boolean) {
    this.isConnected = isConnected;
  }
  setAttribute(name: string, value: string) {
    this.attrs.set(name, value);
  }
  addEventListener(type: string, listener: (e: Event) => void) {
    let set = this.listeners.get(type);
    if (!set) {
      set = new Set();
      this.listeners.set(type, set);
    }
    set.add(listener);
  }
  removeEventListener(type: string, listener: (e: Event) => void) {
    this.listeners.get(type)?.delete(listener);
  }
  dispatch(type: string, event: Event) {
    for (const fn of [...(this.listeners.get(type) ?? [])]) fn(event);
  }
}

function makeFakeGl(domElement: OfficeCanvasElement | null) {
  const clearCalls: Array<[number, number | undefined]> = [];
  const gl: OfficeCanvasRenderer & { clearCalls: typeof clearCalls } = {
    domElement,
    clearCalls,
    toneMapping: 0,
    toneMappingExposure: 0,
    setClearColor(color: number, alpha?: number) {
      clearCalls.push([color, alpha]);
    },
  };
  return gl;
}

test('setupOfficeCanvas disconnects and skips setup when canvas is detached or missing', () => {
  for (const domElement of [null, new FakeCanvas(false)]) {
    const gl = makeFakeGl(domElement);
    let disconnected = 0;
    let contextLost = 0;
    const rendererCalls: Array<{ software: boolean }> = [];

    const cleanup = setupOfficeCanvas({
      gl,
      events: { disconnect: () => { disconnected += 1; } },
      toneMapping: 7,
      exposure: 1.2,
      isSoftwareRenderer: () => true,
      onContextLost: () => { contextLost += 1; },
      onRenderer: (info) => { rendererCalls.push(info); },
    });

    assert.equal(disconnected, 1);
    assert.deepEqual(rendererCalls, []);
    assert.deepEqual(gl.clearCalls, []);
    assert.equal(contextLost, 0);
    if (domElement) {
      assert.equal(domElement.listeners.get('webglcontextlost')?.size ?? 0, 0);
    }
    assert.doesNotThrow(() => cleanup());
  }
});

test('setupOfficeCanvas attaches webglcontextlost, notifies onRenderer, handles context loss, and removes listener on cleanup', () => {
  const canvas = new FakeCanvas(true);
  const gl = makeFakeGl(canvas);
  let disconnected = 0;
  let contextLost = 0;
  const rendererCalls: Array<{ software: boolean }> = [];

  const cleanup = setupOfficeCanvas({
    gl,
    events: { disconnect: () => { disconnected += 1; } },
    toneMapping: 7,
    exposure: 1.15,
    isSoftwareRenderer: () => true,
    onContextLost: () => { contextLost += 1; },
    onRenderer: (info) => { rendererCalls.push(info); },
  });

  assert.equal(disconnected, 0);
  assert.deepEqual(gl.clearCalls, [[0x000000, 0]]);
  assert.equal(gl.toneMapping, 7);
  assert.equal(gl.toneMappingExposure, 1.15);
  assert.equal(canvas.attrs.get('role'), 'presentation');
  assert.equal(canvas.attrs.get('aria-hidden'), 'true');
  assert.deepEqual(rendererCalls, [{ software: true }]);
  assert.equal(canvas.listeners.get('webglcontextlost')?.size, 1);

  let prevented = 0;
  canvas.dispatch('webglcontextlost', { preventDefault: () => { prevented += 1; } } as Event);
  assert.equal(prevented, 1);
  assert.equal(contextLost, 1);

  cleanup();
  assert.equal(canvas.listeners.get('webglcontextlost')?.size, 0);

  canvas.dispatch('webglcontextlost', { preventDefault: () => { prevented += 1; } } as Event);
  assert.equal(prevented, 1);
  assert.equal(contextLost, 1);
});

test('OfficeCanvas passes events={createSafePointerEvents} to <Canvas>', () => {
  const src = readFileSync(new URL('../src/office3d/scene/OfficeCanvas.tsx', import.meta.url), 'utf8');
  assert.match(src, /events=\{createSafePointerEvents\}/);
});
