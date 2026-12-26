// The wiring of the small gestures (block SW-F-R): the real hook, mounted by React without a page, is told of real
// changes of the team (members derived from threads, as from the kernel) and what it asks the people of the scene to do
// is written down. The clock and the timers are the test's own. The hook's source is compiled by Vite in this process.
import assert from 'node:assert/strict';
import { after, afterEach, beforeEach, mock, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { join } from 'node:path';
import React from 'react';
import type { AgentInfo, LedgerEntry, ThreadNode } from '@agent-office/shared';
import type { Gestures } from '../../src/office3d/hooks/useGestures.ts';
import type { OfficeMember } from '../../src/office3d/logic/members.ts';
import type { Spot } from '../../src/office3d/logic/layout.ts';
import type { Cue } from '../../src/office3d/scene/gestures.ts';

const root = fileURLToPath(new URL('../../', import.meta.url));
// Enough of a window for React and the hook: events, timers (the mocked ones) and nothing to draw on.
const events = new EventTarget();
Object.assign(globalThis, {
  window: globalThis, IS_REACT_ACT_ENVIRONMENT: true, HTMLIFrameElement: class {},
  addEventListener: events.addEventListener.bind(events), removeEventListener: events.removeEventListener.bind(events),
});
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const { createRoot } = await import('react-dom/client');
const { useGestures } = await vite.ssrLoadModule('/src/office3d/hooks/useGestures.ts') as typeof import('../../src/office3d/hooks/useGestures.ts');
const { onGesture } = await vite.ssrLoadModule('/src/office3d/scene/gestures.ts') as typeof import('../../src/office3d/scene/gestures.ts');
const { deriveMembers } = await vite.ssrLoadModule('/src/office3d/logic/members.ts') as typeof import('../../src/office3d/logic/members.ts');
const { deskSeat } = await vite.ssrLoadModule('/src/office3d/logic/layout.ts') as typeof import('../../src/office3d/logic/layout.ts');
const cueLogic = await vite.ssrLoadModule('/src/office3d/logic/gestureCues.ts') as typeof import('../../src/office3d/logic/gestureCues.ts');
const waitLogic = await vite.ssrLoadModule('/src/office3d/logic/waitingCues.ts') as typeof import('../../src/office3d/logic/waitingCues.ts');
const { deskSignals } = await vite.ssrLoadModule('/src/utils/deskSignals.ts') as typeof import('../../src/utils/deskSignals.ts');
const { useWorldStore } = await vite.ssrLoadModule('/src/world/store.ts') as typeof import('../../src/world/store.ts');
const { routeWorldEvent } = await vite.ssrLoadModule('/src/world/events.ts') as { routeWorldEvent: (e: unknown) => boolean };

const IDS = ['claude', 'codex', 'gemini', 'kimi', 'qwen', 'cursor', 'goose'];
const agents = IDS.map(id => ({ id, name: id, displayName: id, installed: true, status: 'IDLE' }) as unknown as AgentInfo);
type Status = ThreadNode['status'];
/** The team the kernel's threads make, one thread a member; `connected: false`: the line is down. */
function team(threads: Record<string, Status>, connected = true): OfficeMember[] {
  const list = Object.entries(threads).map(([agentId, status]) =>
    ({ id: 't-' + agentId, sessionId: 's', runId: 'r', agentId, agentName: agentId, title: '任务', status, updatedAt: 1, progress: 0, latestLine: '' }) as unknown as ThreadNode);
  return deriveMembers({ agents, threads: list, supervisorAgentId: 'claude', planStatus: 'EXECUTING', signals: deskSignals('s', [], list, [], connected), connected } as Parameters<typeof deriveMembers>[0]);
}
/** The same, but the task of `id` does not go on. */
const halted = (id: string, what: 'PAUSED' | 'PARTLY') => team({ [id]: 'REWORKING' }).map(m => (m.id === id ? { ...m, activity: what === 'PAUSED' ? 'paused' as const : 'partly' as const, phase: undefined } : m));
const desks = IDS.map((_, i) => ({ x: i * 0.8, z: 0 }));
const seatOf = (id: string) => deskSeat(desks[IDS.indexOf(id)], { corridorX: -1 });
const loungeOf = (id: string): Spot => ({ x: -2, z: 3 + IDS.indexOf(id) / 2, kind: 'lounge', rotationY: 0, pose: 'sit', way: [{ x: -1, z: 3 }] });
const clock = { now: () => Date.now() };

let played: Array<{ id: string } & Cue> = [];
let unmount: (() => void) | null = null;
const offs: Array<() => void> = [];

interface Stage { result: () => Gestures; show: (members: OfficeMember[], more?: { enabled?: boolean; visits?: unknown[]; inEpisode?: Set<string> }) => void }

function mountHook(first: OfficeMember[], options: { enabled?: boolean; seatFixed?: string } = {}): Stage {
  let latest: Gestures | null = null;
  let props = { members: first, enabled: options.enabled ?? true, visits: [] as unknown[], inEpisode: new Set<string>() };
  const spots = new Map<string, Spot>();
  const peopleOf = (members: OfficeMember[]) => members.map(m => {
    const spot = m.activity === 'resting' ? loungeOf(m.id) : seatOf(m.id);
    const old = spots.get(m.id);
    if (!old || old.x !== spot.x || old.z !== spot.z) spots.set(m.id, spot);
    return { id: m.id, model: 'x', spot: spots.get(m.id)!, working: m.activity === 'working', ...(m.id === options.seatFixed ? { seatFixed: true } : {}) };
  });
  let people = peopleOf(first);
  const Probe = () => {
    latest = useGestures({ ...props, people, shown: people, clock, desks } as unknown as Parameters<typeof useGestures>[0]);
    return null;
  };
  const listeners = () => {};
  const container = { nodeType: 1, nodeName: 'DIV', tagName: 'DIV', namespaceURI: 'http://www.w3.org/1999/xhtml', ownerDocument: { nodeType: 9, addEventListener: listeners }, addEventListener: listeners, removeEventListener: listeners, textContent: '' };
  const reactRoot = createRoot(container as unknown as Element);
  const render = () => React.act(() => reactRoot.render(React.createElement(Probe)));
  render();
  unmount = () => React.act(() => reactRoot.unmount());
  return {
    result: () => latest!,
    show: (members, more = {}) => {
      if (members !== props.members) people = peopleOf(members);
      props = { ...props, members, ...more };
      render();
    },
  };
}
const tick = (ms: number) => React.act(() => mock.timers.tick(ms));
const userMoves = () => events.dispatchEvent(new Event('pointermove'));
const of = (gesture: string) => played.filter(p => p.gesture === gesture);

beforeEach(() => {
  mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_800_000_000_000 });
  played = [];
  for (const id of IDS) offs.push(onGesture(id, cue => { played.push({ id, ...cue }); return true; }));
});
afterEach(() => {
  unmount?.();
  unmount = null;
  for (const off of offs.splice(0)) off();
  mock.timers.reset();
});

test('a task turns done: its owner gets up, turns to the user and is glad, the chair rolled back, and only then goes; colleagues look over', () => {
  const s = mountHook(team({ codex: 'RUNNING', gemini: 'RUNNING' }));
  assert.equal(played.length, 0, 'nothing on opening');
  s.show(team({ codex: 'DONE', gemini: 'RUNNING' }));
  const glad = played.filter(p => p.gesture === 'pump' || p.gesture === 'cheer');
  assert.deepEqual(glad.map(p => [p.id, p.at]), [['codex', 'user']]);
  const codex = () => s.result().people.find(p => p.id === 'codex')!;
  const seat = seatOf('codex');
  assert.deepEqual([codex().spot.x, codex().spot.z, codex().spot.pose, codex().working], [seat.x, seat.z, 'stand', false]);
  assert.deepEqual(s.result().chairsBack, ['codex']);
  assert.ok(of('glance').length >= 1 && of('glance').every(p => p.id !== 'codex' && (p.at as { id: string }).id === 'codex'));
  tick(cueLogic.DONE_HOLD_MS - 50);
  assert.equal(codex().spot.pose, 'stand');
  tick(100);
  assert.equal(codex().spot.kind, 'lounge', 'now they go');
  assert.deepEqual(s.result().chairsBack, ['codex'], 'they are still beside the chair');
  tick(cueLogic.CHAIR_AFTER_MS);
  assert.deepEqual(s.result().chairsBack, []);
});

test('a seat that stays where it is: its owner is glad in it, and no chair rolls', () => {
  const s = mountHook(team({ codex: 'RUNNING', kimi: 'RUNNING' }), { seatFixed: 'codex' });
  s.show(team({ codex: 'DONE', kimi: 'DONE' }));
  assert.deepEqual(played.filter(p => p.gesture === 'pump' || p.gesture === 'cheer').map(p => p.id).sort(), ['codex', 'kimi']);
  const poseOf = (id: string) => s.result().people.find(p => p.id === id)!.spot.pose;
  assert.deepEqual([poseOf('codex'), poseOf('kimi')], ['sit', 'stand']);
  assert.deepEqual(s.result().chairsBack, ['kimi']);
});

test('back to the same task: head up from the desk, sleeves rolled up for all to see, and down again', () => {
  const s = mountHook(team({ kimi: 'RUNNING' }));
  s.show(team({ kimi: 'REWORKING' }));
  assert.deepEqual(of('sleeves').map(p => [p.id, p.at]), [['kimi', 'user']]);
  const kimi = () => s.result().people.find(p => p.id === 'kimi')!;
  assert.equal(kimi().spot.pose, 'stand');
  assert.deepEqual(s.result().chairsBack, ['kimi']);
  tick(cueLogic.SLEEVES_HOLD_MS + 50);
  assert.equal(kimi().spot.pose, 'sit');
  assert.equal(kimi().working, true);
  assert.deepEqual(s.result().chairsBack, [], 'the chair comes along');
});

test('paused while they show that they start again: back in their seat at once, chair and all; going on after the pause is no new start', () => {
  for (const halt of ['PAUSED', 'PARTLY'] as const) {
    const s = mountHook(team({ kimi: 'RUNNING' }));
    s.show(team({ kimi: 'REWORKING' }));
    const kimi = () => s.result().people.find(p => p.id === 'kimi')!;
    assert.equal(kimi().spot.pose, 'stand');
    const rolled = of('sleeves').length;
    s.show(halted('kimi', halt));
    assert.deepEqual([kimi().spot.pose, kimi().working, s.result().chairsBack.length], ['sit', false, 0], halt);
    s.show(team({ kimi: 'REWORKING' }));
    assert.equal(of('sleeves').length, rolled, `${halt}: the same start as before`);
    assert.equal(kimi().spot.pose, 'sit');
    unmount!();
    unmount = null;
  }
});

test('gone wrong: a worried face and a drop of sweat at once, sorry instead of a wave, and only once news', () => {
  const s = mountHook(team({ codex: 'RUNNING', gemini: 'RUNNING' }));
  s.show(team({ codex: 'FAILED', gemini: 'RUNNING' }));
  const codex = s.result().people.find(p => p.id === 'codex')!;
  assert.deepEqual([codex.sweating, codex.worried], [true, true]);
  assert.ok(s.result().people.filter(p => p.id !== 'codex').every(p => !p.sweating && !p.worried));
  const looks = of('glance').length;
  assert.ok(looks > 0);
  // Later snapshots with the same failure: no news.
  tick(7000);
  s.show(team({ codex: 'FAILED', gemini: 'RUNNING' }));
  assert.equal(of('glance').length, looks);
  tick(waitLogic.CUE_GAP_MS);
  assert.equal(of('wave').length, 0);
  assert.ok(of('sorry').length >= 1 && of('sorry').every(p => p.id === 'codex' && p.at === 'user'));
});

test('people look over at one piece of news at a time', () => {
  const s = mountHook(team({ codex: 'RUNNING', gemini: 'RUNNING', kimi: 'RUNNING' }));
  s.show(team({ codex: 'DONE', gemini: 'RUNNING', kimi: 'RUNNING' }));
  const first = of('glance').length;
  assert.ok(first > 0);
  tick(cueLogic.AUDIENCE_GAP_MS - 1000);
  s.show(team({ codex: 'DONE', gemini: 'DONE', kimi: 'RUNNING' }));
  assert.equal(of('glance').length, first, 'too soon after the last');
  tick(2000);
  s.show(team({ codex: 'DONE', gemini: 'DONE', kimi: 'DONE' }));
  assert.ok(of('glance').length > first);
});

test('payday: at most three hop', () => {
  useWorldStore.setState({ status: 'ready' });
  mountHook(team({}));
  const pay = (agentId: string, id: number) => ({ id, kind: 'salary', createdAt: 1, agentId, gross: 300, memberDelta: 240, treasuryDelta: 60, salary: { runId: 'r', taskId: 't' + id, sessionId: 's', taskTitle: 'x', baseTier: 3, reworkCount: 0, finalTier: 3 } }) as LedgerEntry;
  routeWorldEvent({ type: 'LEDGER_APPENDED', entries: IDS.map(pay), balances: { treasury: 1, members: {} } });
  assert.deepEqual(of('hop').map(p => p.id), IDS.slice(0, 3));
});

test('waiting: a wave now and then; three times rarer while nobody touches mouse or keyboard; none while the view is off', () => {
  const s = mountHook(team({ codex: 'WAITING_USER' as Status, gemini: 'RUNNING' }).map(m => (m.id === 'codex' ? { ...m, activity: 'waitingUser' as const, phase: undefined } : m)));
  const waves = (minutes: number, here: boolean) => {
    const before = of('wave').length;
    for (let i = 0; i < minutes * 6; i++) {
      if (here) userMoves();
      tick(10_000);
    }
    return of('wave').length - before;
  };
  const present = waves(24, true);
  assert.ok(present >= 23 && present <= 24, String(present));
  waves(3, false);
  const away = waves(24, false);
  assert.ok(away > 0 && away * 3 <= present, `${away} of ${present}`);
  const members = [...s.result().people];
  assert.equal(members.length, IDS.length);
  s.show(team({ codex: 'RUNNING' }).map(m => (m.id === 'codex' ? { ...m, activity: 'waitingUser' as const } : m)), { enabled: false });
  assert.equal(waves(30, true), 0, 'reduced motion or a hidden view');
});

test('with motion off nobody is kept in their place, no chair rolls and nothing plays; the drop of sweat is there', () => {
  const s = mountHook(team({ codex: 'RUNNING', kimi: 'RUNNING' }), { enabled: false });
  s.show(team({ codex: 'DONE', kimi: 'FAILED' }));
  assert.equal(s.result().people.find(p => p.id === 'codex')!.spot.kind, 'lounge');
  assert.equal(s.result().people.find(p => p.id === 'kimi')!.sweating, true);
  assert.deepEqual(s.result().chairsBack, []);
  tick(300_000);
  assert.deepEqual(played, []);
});

test('around a dropped line nothing is news', () => {
  const s = mountHook(team({ codex: 'RUNNING', kimi: 'RUNNING' }));
  s.show(team({ codex: 'RUNNING', kimi: 'RUNNING' }, false));
  s.show(team({ codex: 'DONE', kimi: 'REWORKING' }));
  assert.deepEqual(played, []);
});

test('a visitor: the host looks round when they have arrived', () => {
  const members = team({ codex: 'RUNNING' });
  const s = mountHook(members);
  s.show(members, { visits: [{ id: 'gemini', visiting: 'codex', arrive: Date.now() + 3000 }] });
  tick(2900);
  assert.equal(played.length, 0);
  tick(200);
  assert.deepEqual(played.map(p => [p.id, p.gesture]), [['codex', 'glance']]);
});
