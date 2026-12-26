// B12b: the 3D office's looks follow the world. connectWorldLooks (office3d/hooks/useWorldLooks.ts, what
// Office3DView mounts) passes the world's member profiles and catalog to the look registry; the look the 3D
// office draws for a member (currentLookOf) changes with characterKey and equipment, from this client's own
// writes and from MEMBER_PROFILE_UPDATED, and is the default whenever the world is not there. The real
// modules run under Vite in this process, against the fake world kernel; no port is opened.
import assert from 'node:assert/strict';
import { after, beforeEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { join } from 'node:path';
import type { WorldMemberProfile } from '@agent-office/shared';

const root = fileURLToPath(new URL('../../', import.meta.url));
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
const { connectWorldLooks } = await vite.ssrLoadModule('/src/office3d/hooks/useWorldLooks.ts');
const { currentLookOf } = await vite.ssrLoadModule('/src/office3d/hooks/useMemberProfile.ts');
const { defaultAppearance } = await vite.ssrLoadModule('/src/office3d/logic/appearance.ts');
const { useWorldStore } = await vite.ssrLoadModule('/src/world/store.ts');
const { createHttpWorldAdapter, setWorldAdapter } = await vite.ssrLoadModule('/src/world/api.ts');
const { createFixtureWorld } = await vite.ssrLoadModule('/src/world/fixture.ts');

interface Look { character: string; top: string; bottom: string; head: string | null; face: string | null; desk: string | null }
type Fixture = {
  fetch: (path: string, init?: RequestInit) => Promise<Response>;
  subscribe: never;
  paySalaries(run: string, s: unknown[]): unknown;
  setUnavailable(s: 404 | 501 | null): void;
};

const look = (id: string): Look => currentLookOf(id);
const store = () => useWorldStore.getState();
let fx: Fixture;
let disconnect: (() => void) | null = null;

beforeEach(() => {
  disconnect?.();
  disconnect = null;
  store().reset();
  fx = createFixtureWorld({ seed: false, agents: ['a', 'b'], now: () => 1000 });
  setWorldAdapter({ ...createHttpWorldAdapter(fx.fetch), subscribe: fx.subscribe });
});
after(() => disconnect?.());

/** What the world sync does at start: the snapshot, then the catalog. */
async function loadWorld() {
  await store().load();
  await store().loadCatalog();
}

test('looks: the default look until the world is loaded, then the profile characterKey and equipment', async () => {
  disconnect = connectWorldLooks();
  assert.deepEqual(look('a'), defaultAppearance('a'), 'nothing loaded yet: default');
  await loadWorld();
  assert.deepEqual(look('a'), defaultAppearance('a'), 'loaded, nothing chosen: still default');
  assert.equal(defaultAppearance('a').character, 'character.male-c.default', 'the picks below all differ from the default');

  // This client picks a character (a catalog item id; its assetKey is the registry key).
  const saved = await store().updateMemberProfile('a', { characterKey: 'character.male-b' });
  assert.equal(saved.ok, true);
  assert.equal(look('a').character, 'character.male-b.default');
  assert.equal(look('b').character, defaultAppearance('b').character, 'the other member is untouched');

  // Equipment: buy a cap and put it on.
  fx.paySalaries('run-1', [{ taskId: 't', agentId: 'a', baseTier: 3 }]);
  await store().load();
  const bought = await store().purchase('apparel.head.cap-blue', { kind: 'member', agentId: 'a' });
  assert.equal(bought.ok, true);
  const ownedId = bought.ok ? bought.response.owned.id : '';
  assert.equal((await store().equip('a', 'head', ownedId)).ok, true);
  assert.equal(look('a').head, 'head.cap.blue');
  assert.equal((await store().unequip('a', 'head')).ok, true);
  assert.equal(look('a').head, null);

  // Back to the default character.
  assert.equal((await store().updateMemberProfile('a', { characterKey: null })).ok, true);
  assert.deepEqual(look('a'), defaultAppearance('a'));
});

test('looks: a change made elsewhere arrives as MEMBER_PROFILE_UPDATED and the 3D look follows', async () => {
  disconnect = connectWorldLooks();
  await loadWorld();
  // Another client (or the kernel itself) changes b; the fake kernel sends the event to this store.
  const res = await fx.fetch('/api/world/members/b', {
    method: 'PATCH', body: JSON.stringify({ characterKey: 'character.male-a', revision: 0 }),
  });
  assert.equal(res.status, 200);
  assert.equal((store().members.b as WorldMemberProfile).characterKey, 'character.male-a', 'the event reached the store');
  assert.notEqual(defaultAppearance('b').character, 'character.male-a.default');
  assert.equal(look('b').character, 'character.male-a.default');
});

test('looks: a kernel without world routes leaves the default look, quietly', async (t) => {
  const logged: unknown[] = [];
  for (const level of ['error', 'warn'] as const) t.mock.method(console, level, (...args: unknown[]) => { logged.push([level, ...args]); });
  fx.setUnavailable(404);
  disconnect = connectWorldLooks();
  await loadWorld();
  assert.equal(store().status, 'unavailable');
  assert.deepEqual(look('a'), defaultAppearance('a'));
  assert.deepEqual(logged, []);
});

test('looks: the world going away (a reconnect to a kernel without it) drops the looks back to default', async () => {
  disconnect = connectWorldLooks();
  await loadWorld();
  await store().updateMemberProfile('a', { characterKey: 'character.male-d' });
  assert.equal(look('a').character, 'character.male-d.default');
  fx.setUnavailable(404);
  await store().load();
  assert.equal(store().status, 'unavailable');
  assert.deepEqual(look('a'), defaultAppearance('a'));
});

test('looks: the last view to close unsubscribes and drops the world looks; a second view shares the first', async () => {
  const first = connectWorldLooks();
  const second = connectWorldLooks();
  await loadWorld();
  await store().updateMemberProfile('a', { characterKey: 'character.female-a' });
  first();
  first(); // twice is once
  assert.equal(look('a').character, 'character.female-a.default', 'one view still open');
  second();
  assert.deepEqual(look('a'), defaultAppearance('a'), 'closed: default again');
  await store().updateMemberProfile('a', { characterKey: 'character.male-a' });
  assert.deepEqual(look('a'), defaultAppearance('a'), 'no longer listening');
  // Opening the view again picks up the world as it is now.
  disconnect = connectWorldLooks();
  assert.equal(look('a').character, 'character.male-a.default');
});

test('looks: trying on (B15 wardrobe) changes only the picture, and goes when the world goes', async () => {
  const { setLookPreview } = await vite.ssrLoadModule('/src/office3d/hooks/useMemberProfile.ts');
  disconnect = connectWorldLooks();
  await loadWorld();
  setLookPreview({ agentId: 'a', place: 'head', assetKey: 'head.party-hat.yellow' });
  assert.equal(look('a').head, 'head.party-hat.yellow');
  assert.equal(look('b').head, null, 'only the member trying it on');
  assert.deepEqual((store().members.a as WorldMemberProfile | undefined)?.equipment ?? {}, {}, 'nothing written to the world');
  setLookPreview({ agentId: 'a', place: 'character', assetKey: 'character.female-c.default' });
  assert.equal(look('a').character, 'character.female-c.default');
  assert.equal(look('a').head, null, 'one try-on at a time');
  // A whole outfit is one try-on (U15): every piece shows at once, the rest of the look stays.
  setLookPreview([{ agentId: 'a', place: 'top', assetKey: 'top.stripe.navy' }, { agentId: 'a', place: 'head', assetKey: 'head.party-hat.yellow' }, { agentId: 'a', place: 'face', assetKey: 'face.glasses.round' }]);
  assert.deepEqual([look('a').top, look('a').head, look('a').face, look('a').character], ['top.stripe.navy', 'head.party-hat.yellow', 'face.glasses.round', defaultAppearance('a').character]);
  setLookPreview(null);
  assert.deepEqual(look('a'), defaultAppearance('a'));
  // A try-on is dropped with the world looks (world unavailable, or the last 3D view closed).
  setLookPreview({ agentId: 'a', place: 'face', assetKey: 'face.glasses.round' });
  fx.setUnavailable(404);
  await store().load();
  assert.deepEqual(look('a'), defaultAppearance('a'));
});
