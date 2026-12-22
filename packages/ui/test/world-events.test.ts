import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import { isWorldServerEvent, routeWorldEvent } from '../src/world/events.ts';
import { useWorldStore } from '../src/world/store.ts';
import { applySnapshot, initialWorldData } from '../src/world/model.ts';

function readyStore() {
  useWorldStore.getState().reset();
  useWorldStore.setState(applySnapshot(initialWorldData(), {
    world: { displayName: '原名', revision: 1, updatedAt: 0, economyStartedAt: 0 },
    members: [], balances: { treasury: 0, members: {} }, inventory: [], catalogVersion: 'v', ledgerHead: 0,
    layout: { level: 0, placements: [], decor: {}, revision: 0 }, quarantined: 0, milestones: [], memberStats: {},
  }));
}

test('events: other event types are not world events and are left to the office store', () => {
  readyStore();
  for (const type of ['SESSION_UPDATED', 'AGENTS_UPDATED', 'ROOM_PLACED', 'MILESTONE_REACHED', '']) {
    assert.equal(routeWorldEvent({ type }), false, type);
  }
  assert.equal(useWorldStore.getState().world?.displayName, '原名');
});

test('events: the three world events are taken and applied', () => {
  readyStore();
  assert.equal(routeWorldEvent({ type: 'WORLD_PROFILE_UPDATED', world: { displayName: '新名', revision: 2, updatedAt: 1, economyStartedAt: 0 } } as never), true);
  assert.equal(useWorldStore.getState().world?.displayName, '新名');
  assert.equal(routeWorldEvent({ type: 'MEMBER_PROFILE_UPDATED', member: {
    agentId: 'a', displayName: '小林', characterKey: null, tonePreset: 'default', toneText: '', catchphrase: '', equipment: {}, revision: 1, updatedAt: 1, known: true,
  } } as never), true);
  assert.equal(useWorldStore.getState().members.a.displayName, '小林');
  assert.equal(routeWorldEvent({ type: 'LEDGER_APPENDED', entries: [], balances: { treasury: 5, members: {} } } as never), true);
});

test('events: a malformed world frame is swallowed without touching the store or throwing', () => {
  readyStore();
  const before = useWorldStore.getState();
  for (const frame of [
    { type: 'WORLD_PROFILE_UPDATED' },
    { type: 'WORLD_PROFILE_UPDATED', world: { displayName: 'x' } },
    { type: 'MEMBER_PROFILE_UPDATED', member: null },
    { type: 'LEDGER_APPENDED', entries: 'no', balances: {} },
    { type: 'LEDGER_APPENDED', entries: [], balances: {}, acquired: 3 },
  ]) {
    assert.equal(routeWorldEvent(frame), true);
    assert.equal(isWorldServerEvent(frame), false, JSON.stringify(frame));
  }
  assert.equal(useWorldStore.getState().world, before.world);
  assert.equal(routeWorldEvent(null as never), false);
});

test('events: the office store hands world events over first and ignores unknown types', () => {
  // useOfficeStore cannot be loaded under node (extensionless imports, browser globals), so this
  // pins the two facts the protocol relies on in its source: the dispatch line comes first, and the
  // event switch has no default branch that could report or throw on an unknown type.
  const source = readFileSync(new URL('../src/store/useOfficeStore.ts', import.meta.url), 'utf8');
  const start = source.indexOf('  handleWsEvent: (event) => {');
  assert.ok(start > 0);
  assert.match(source.slice(start, start + 120), /handleWsEvent: \(event\) => \{\n {4}if \(routeWorldEvent\(event\)\) return;\n/);
  const end = source.indexOf('\n  setViewMode:', start);
  const body = source.slice(start, end);
  assert.equal(/\n {6}default:/.test(body), false, 'no default branch in handleWsEvent');
  assert.match(source, /ws\.onmessage = \(evt\) => \{[\s\S]{0,200}try \{[\s\S]{0,200}handleWsEvent\(parsed\);\s*\} catch \{/);
});
