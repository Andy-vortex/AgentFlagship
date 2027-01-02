// B12b: the 3D card's 「改资料」 follows the same rule as the roster and the rail: only for a member that has a
// profile in a loaded world (useProfileEditor in components/world/memberProfileEntry.ts). The 3D view's
// stand-in team (window.__AO_OFFICE3D_TEAM__) has no profiles, so its cards get no button. The real hook
// runs in this process against the fake world kernel, its store read the way a client render reads it (React's
// hook dispatcher pointed at a recorder, as in world-sync.test.ts); no port is opened.
import assert from 'node:assert/strict';
import { beforeEach, test } from 'node:test';
import React from 'react';
import { createMemoryStorage, createUiVite, stubLocalStorage } from './fixtures/domHarness.ts';

stubLocalStorage(createMemoryStorage());
const { load } = await createUiVite();
const { useProfileEditor } = await load('/src/components/world/memberProfileEntry.ts');
const { useWorldStore } = await load('/src/world/store.ts');
const { createHttpWorldAdapter, setWorldAdapter } = await load('/src/world/api.ts');
const { createFixtureWorld } = await load('/src/world/fixture.ts');

type Fixture = { fetch: never; subscribe: never; setUnavailable(s: 404 | 501 | null): void };
let fx: Fixture;

const internals = (React as unknown as Record<string, { ReactCurrentDispatcher: { current: unknown } }>)
  .__SECRET_INTERNALS_DO_NOT_USE_OR_YOU_WILL_BE_FIRED;

/** Whether the 3D card of `id` would show 「改资料」: the hook called as a client render calls it, store read now. */
function cardHasEdit(id: string | undefined): boolean {
  const previous = internals.ReactCurrentDispatcher.current;
  internals.ReactCurrentDispatcher.current = {
    useSyncExternalStore: (_subscribe: unknown, getSnapshot: () => unknown) => getSnapshot(),
    useDebugValue: () => {},
    useCallback: (fn: unknown) => fn,
    useMemo: (fn: () => unknown) => fn(),
  };
  try {
    return typeof useProfileEditor(id) === 'function';
  } finally {
    internals.ReactCurrentDispatcher.current = previous;
  }
}

beforeEach(() => {
  useWorldStore.getState().reset();
  fx = createFixtureWorld({ seed: false, agents: ['a', 'b'], now: () => 1000 }) as unknown as Fixture;
  setWorldAdapter({ ...createHttpWorldAdapter(fx.fetch), subscribe: fx.subscribe });
});

test('card 改资料: only for a member with a profile in a loaded world', async () => {
  assert.equal(cardHasEdit('a'), false, 'world not loaded yet');
  await useWorldStore.getState().load();
  assert.equal(cardHasEdit('a'), true, 'a real member');
  assert.equal(cardHasEdit('demo-3'), false, 'a stand-in member of the 3D demo team: no profile, no button');
  assert.equal(cardHasEdit(undefined), false, 'no card open');
});

test('card 改资料: never on a kernel without world routes', async () => {
  fx.setUnavailable(404);
  await useWorldStore.getState().load();
  assert.equal(useWorldStore.getState().status, 'unavailable');
  assert.equal(cardHasEdit('a'), false);
});
