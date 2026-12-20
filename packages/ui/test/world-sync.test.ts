// B13: useWorldSync as App mounts it (world/hooks.ts, block B11), against the fake kernel. The real
// hook runs here: React's hook dispatcher is pointed at a recorder for the call, so its effect can be
// run and cleaned up like a mount and an unmount (StrictMode does both, back to back). The office
// store and the world store are compiled by Vite in this process; no port is opened.
import assert from 'node:assert/strict';
import { after, beforeEach, mock, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { join } from 'node:path';
import React from 'react';

const root = fileURLToPath(new URL('../', import.meta.url));
const memory = new Map<string, string>();
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true, writable: true,
  value: { getItem: (k: string) => memory.get(k) ?? null, setItem: (k: string, v: string) => { memory.set(k, String(v)); }, removeItem: (k: string) => { memory.delete(k); }, clear: () => memory.clear() },
});

const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null },
  optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const { useWorldSync } = await vite.ssrLoadModule('/src/world/hooks.ts');
const { useWorldStore } = await vite.ssrLoadModule('/src/world/store.ts');
const { createHttpWorldAdapter, setWorldAdapter } = await vite.ssrLoadModule('/src/world/api.ts');
const { createFixtureWorld } = await vite.ssrLoadModule('/src/world/fixture.ts');
const { useOfficeStore } = await vite.ssrLoadModule('/src/store/useOfficeStore.ts');

type Fixture = { requests: Array<{ method: string; path: string }>; setUnavailable(s: 404 | 501 | null): void; paySalaries(run: string, s: unknown[]): unknown };

type Effect = () => void | (() => void);
const internals = (React as unknown as Record<string, { ReactCurrentDispatcher: { current: unknown } }>)
  .__SECRET_INTERNALS_DO_NOT_USE_OR_YOU_WILL_BE_FIRED;

/** Calls the hook the way a component render would, then runs its effect: a mount. Returns the unmount. */
function mount(): () => void {
  const effects: Effect[] = [];
  const previous = internals.ReactCurrentDispatcher.current;
  internals.ReactCurrentDispatcher.current = { useEffect: (effect: Effect) => { effects.push(effect); } };
  try {
    useWorldSync();
  } finally {
    internals.ReactCurrentDispatcher.current = previous;
  }
  assert.equal(effects.length, 1, 'one effect');
  const cleanups = effects.map((effect) => effect());
  return () => { for (const cleanup of cleanups) if (typeof cleanup === 'function') cleanup(); };
}

let fx: Fixture;
const settle = async () => { for (let i = 0; i < 10; i++) await new Promise((r) => setImmediate(r)); };
const worldGets = () => fx.requests.filter((r) => r.method === 'GET' && r.path === '/api/world').length;
const ws = (wsStatus: 'connecting' | 'connected' | 'disconnected') => useOfficeStore.setState({ wsStatus });

beforeEach(() => {
  useWorldStore.getState().reset();
  useOfficeStore.setState({ wsStatus: 'disconnected' });
  fx = createFixtureWorld({ seed: false, agents: ['a'], now: () => 1000 });
  setWorldAdapter({ ...createHttpWorldAdapter((fx as unknown as { fetch: never }).fetch), subscribe: (fx as unknown as { subscribe: never }).subscribe });
});

test('sync: the mount loads the snapshot, then the catalog, once each', async () => {
  const unmount = mount();
  assert.equal(useWorldStore.getState().status, 'loading');
  await settle();
  assert.equal(useWorldStore.getState().status, 'ready');
  assert.equal(useWorldStore.getState().world.displayName, '我的办公室');
  assert.deepEqual(fx.requests.map((r) => r.method + ' ' + r.path), ['GET /api/world', 'GET /api/world/catalog']);
  unmount();
});

test('sync: StrictMode mounts twice back to back; still one snapshot request', async () => {
  const first = mount();
  first();
  const second = mount();
  await settle();
  assert.equal(worldGets(), 1);
  assert.equal(useWorldStore.getState().status, 'ready');
  second();
});

test('sync: a kernel without world routes stays quiet — no catalog, no retries, nothing logged', async (t) => {
  fx.setUnavailable(404);
  const logged: unknown[] = [];
  for (const level of ['error', 'warn', 'log', 'info'] as const) {
    t.mock.method(console, level, (...args: unknown[]) => { logged.push([level, ...args]); });
  }
  const unmount = mount();
  await settle();
  assert.equal(useWorldStore.getState().status, 'unavailable');
  assert.deepEqual(fx.requests.map((r) => r.method + ' ' + r.path), ['GET /api/world']);
  // Connecting for the first time is not a reconnect: nothing is asked.
  ws('connecting'); ws('connected');
  await settle();
  assert.equal(fx.requests.length, 1);
  // A reconnect asks once more (the kernel may have been swapped for one with world routes), and only that.
  ws('disconnected'); ws('connecting'); ws('connected');
  await settle();
  assert.deepEqual(fx.requests.map((r) => r.method + ' ' + r.path), ['GET /api/world', 'GET /api/world']);
  assert.equal(useWorldStore.getState().status, 'unavailable');
  assert.equal(useWorldStore.getState().error.kind, 'unavailable');
  // Nothing goes to the office's error bar either.
  assert.equal(useOfficeStore.getState().errorBanner, null);
  assert.deepEqual(logged, []);
  unmount();
  mock.restoreAll();
});

test('sync: a reconnect refetches the snapshot through the store, once; after unmount nothing is asked', async () => {
  const unmount = mount();
  ws('connecting'); ws('connected');
  await settle();
  const base = fx.requests.length;
  assert.equal(worldGets(), 1);
  ws('disconnected'); ws('connecting'); ws('connected');
  await settle();
  assert.deepEqual(fx.requests.slice(base).map((r) => r.method + ' ' + r.path), ['GET /api/world'], 'the snapshot only; the catalog is kept');
  // A status that did not change (a heartbeat re-setting 'connected') asks nothing.
  ws('connected');
  await settle();
  assert.equal(fx.requests.length, base + 1);
  unmount();
  ws('disconnected'); ws('connected');
  await settle();
  assert.equal(fx.requests.length, base + 1, 'unmounted: the subscription is gone');
});

test('sync: a failed first load shows the fallback; the next reconnect loads the world', async () => {
  // The first answer is lost; the store keeps 'error' and the top bar shows "AgentFlagship".
  setWorldAdapter({ ...createHttpWorldAdapter(async () => { throw new TypeError('Failed to fetch'); }) });
  const unmount = mount();
  await settle();
  assert.equal(useWorldStore.getState().status, 'error');
  assert.equal(useWorldStore.getState().error.kind, 'network');
  setWorldAdapter({ ...createHttpWorldAdapter((fx as unknown as { fetch: never }).fetch) });
  ws('connecting'); ws('connected'); ws('disconnected'); ws('connected');
  await settle();
  assert.equal(useWorldStore.getState().status, 'ready');
  assert.equal(useWorldStore.getState().world.displayName, '我的办公室');
  unmount();
});
